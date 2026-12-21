//! Where the playing track comes from: its context or the queue.

use super::menu::is_addable;
use super::nav::{Row, track_row};
use super::setfilter::addable_uris;
use super::{Cmds, Model, Msg, run};
use crate::api::{self, ApiError};

impl Model {
    pub(super) fn fetch_queue(&self) -> Cmds {
        if self.queue_unavailable {
            return vec![];
        }
        let c = self.client.clone();
        run(move || Msg::Queue(c.queue()))
    }

    pub(super) fn apply_queue(&mut self, res: Result<Option<api::Queue>, ApiError>) -> Cmds {
        match res {
            Err(ApiError::QueueUnavailable) => {
                self.queue_unavailable = true;
                self.queue = None;
            }
            Ok(q) => self.queue = q,
            Err(_) => {}
        }
        if !self.shows_order() {
            return vec![];
        }
        self.clamp_cursor();
        self.follow_cursor(false);
        self.fetch_liked()
    }

    /// Reports whether the top page lists the daemon's play order: Now
    /// playing does while nothing plays from a context, as a list of tracks
    /// started elsewhere, which only the daemon knows.
    pub(super) fn shows_order(&self) -> bool {
        self.page().now_playing() && self.context_uri().is_empty()
    }

    /// Lists the play order as the daemon last gave it: the tracks played,
    /// the playing one and those to come.
    pub(super) fn order_rows(&self) -> Vec<Row> {
        let Some(q) = &self.queue else {
            return Vec::new();
        };
        q.prev
            .iter()
            .chain(&q.current)
            .chain(&q.next)
            .enumerate()
            .map(|(i, e)| track_row(&e.uri, e.track.as_ref(), i))
            .collect()
    }

    /// Where the playing track sits in the play order.
    pub(super) fn order_position(&self) -> usize {
        self.queue.as_ref().map_or(0, |q| q.prev.len())
    }

    /// Plays the play order again from r on. The daemon takes no jump
    /// within what it plays, so it is given the listed tracks as a list of
    /// their own.
    pub(super) fn play_order_row(&mut self, r: &Row) -> Cmds {
        let uris = addable_uris(&self.rows_of(self.page()));
        if !is_addable(&r.uri) || uris.is_empty() {
            self.set_err("this entry cannot be played from here");
            return vec![];
        }
        self.follow_uri = r.uri.clone();
        self.navigated = false;
        let skip_to = r.uri.clone();
        self.action(move |c| {
            c.play_list(&uris, &skip_to).map_err(|e| match e {
                ApiError::PlayListUnavailable => {
                    ApiError::Other("the daemon cannot play from a track of the play order".into())
                }
                e => e,
            })
        })
    }

    /// Asks for the play order again when the playing track is not the one
    /// it names: the daemon raises the queue event for that too, but an
    /// older one without it still shows a queued track this way.
    pub(super) fn sync_queue(&self) -> Cmds {
        let cur = self.current_uri();
        let named = self
            .queue
            .as_ref()
            .and_then(|q| q.current.as_ref())
            .map(|e| e.uri.as_str());
        if cur.is_empty() || named == Some(cur) {
            return vec![];
        }
        self.fetch_queue()
    }

    /// Reports whether the playing track is an entry of the user's queue
    /// rather than of the context, which plays on after it.
    pub(super) fn plays_from_queue(&self) -> bool {
        self.queue
            .as_ref()
            .and_then(|q| q.current.as_ref())
            .is_some_and(|e| e.provider == "queue" && e.uri == self.current_uri())
    }

    /// Names where respot queued the playing track from, or "".
    fn queued_from(&self) -> &str {
        self.queue_origins
            .get(self.current_uri())
            .map_or("", String::as_str)
    }

    /// Remembers where tracks were queued from, to say so while they play.
    pub(super) fn note_queued(&mut self, from: &str, uris: &[String]) {
        if from.is_empty() {
            return;
        }
        for uri in uris {
            self.queue_origins.insert(uri.clone(), from.to_string());
        }
    }

    /// Names the top page as the place a track was queued from.
    pub(super) fn page_name(&self) -> String {
        let p = self.page();
        if p.now_playing() {
            if self.plays_from_queue() {
                return String::new();
            }
            return self.context_name();
        }
        if !p.sets.is_empty() {
            return self.list_name(p);
        }
        p.title.clone()
    }

    /// Says where the playing track comes from: its context, or the queue
    /// and the context that plays on after it.
    pub(super) fn playing_from(&self) -> String {
        let name = self.context_name();
        if !self.plays_from_queue() {
            if name.is_empty() {
                return String::new();
            }
            return format!("from {name}");
        }
        let mut s = String::from("from the queue");
        let from = self.queued_from();
        if !from.is_empty() {
            s += &format!(" ({from})");
        }
        if !name.is_empty() {
            s += &format!(", then {name}");
        }
        s
    }

    /// The Now playing title with where the track comes from.
    pub(super) fn now_playing_label(&self) -> String {
        let name = self.context_name();
        match (self.plays_from_queue(), name.is_empty()) {
            (true, false) => format!("Now playing · queue, then {name}"),
            (true, true) => "Now playing · queue".into(),
            (false, false) => format!("Now playing · {name}"),
            (false, true) => "Now playing".into(),
        }
    }
}

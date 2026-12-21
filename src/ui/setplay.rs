//! Playing what a filtered page shows as a list of its own.

use super::menu::is_addable;
use super::nav::{Page, Row, or_uri};
use super::setfilter::addable_uris;
use super::{Cmds, Model, Msg, run};
use crate::api::{self, ApiError};

/// A filtered page whose tracks play as a list of their own. The daemon
/// plays such a list without a context, so it stands in for the playing
/// context: Now playing lists the page again, and the playing marker and the
/// cursor follow on it.
#[derive(Debug, Clone)]
pub(super) struct PlayedList {
    pub page: Page,
    /// Set until the daemon reports the list playing, while it may still
    /// report the context that played before.
    pub pending: bool,
    /// The tracks the daemon was last given, to send the list again only
    /// when the listings it is made of change what it holds.
    pub uris: Vec<String>,
}

impl PlayedList {
    /// The listings the list is made of: the one it lists, then those it
    /// compares with.
    fn lists(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.page.uri.as_str())
            .chain(self.page.sets.iter().map(|op| op.uri.as_str()))
    }
}

/// Keeps at most `api::MAX_PLAY_URIS` of uris, the ones from `from` on.
fn cap_uris(mut uris: Vec<String>, from: &str) -> Vec<String> {
    if uris.len() <= api::MAX_PLAY_URIS {
        return uris;
    }
    let at = uris.iter().position(|u| u == from).unwrap_or(0);
    uris.drain(..at);
    uris.truncate(api::MAX_PLAY_URIS);
    uris
}

impl Model {
    /// Plays the tracks the filtered top page shows, in its order and with
    /// the daemon's shuffle, starting at r.
    pub(super) fn play_set_row(&mut self, r: &Row) -> Cmds {
        let p = self.page();
        let uris = cap_uris(addable_uris(&self.rows_of(p)), &r.uri);
        let mut played = Page {
            cursor: 0,
            offset: 0,
            filter: String::new(),
            ..p.clone()
        };
        if p.now_playing() {
            played.uri = self.context_uri();
        }
        self.played = Some(PlayedList {
            page: played,
            pending: true,
            uris: uris.clone(),
        });
        self.follow_uri = r.uri.clone();
        self.navigated = false;

        let (c, skip_to) = (self.client.clone(), r.uri.clone());
        run(move || Msg::PlayList(c.play_list(&uris, &skip_to)))
    }

    pub(super) fn apply_play_list(&mut self, res: Result<(), ApiError>) -> Cmds {
        if let Err(e) = res {
            self.played = None;
            match e {
                ApiError::PlayListUnavailable => {
                    self.set_err("the daemon cannot play only the filtered tracks")
                }
                e => self.set_err(e.to_string()),
            }
        }
        self.fetch_status()
    }

    /// Drops the played list once the daemon plays a context again.
    pub(super) fn sync_played(&mut self) {
        if self.status.is_none() {
            return;
        }
        let no_context = self.status_context_uri().is_empty();
        let Some(pl) = self.played.as_mut() else {
            return;
        };
        if no_context {
            pl.pending = false;
        } else if !pl.pending {
            self.played = None;
        }
    }

    /// The filtered page that plays as a list, if one does.
    pub(super) fn playing_list(&self) -> Option<&Page> {
        let pl = self.played.as_ref()?;
        (!pl.pending && self.status_context_uri().is_empty()).then_some(&pl.page)
    }

    /// Names a filtered page by its listing and its filters:
    /// "Liked Songs − Cool".
    pub(super) fn list_name(&self, p: &Page) -> String {
        let mut parts = vec![or_uri(self.name_of(&p.uri), &p.uri).to_string()];
        parts.extend(p.sets.iter().map(|op| op.title()));
        parts.join(" ")
    }

    /// The listings kept loaded and fresh: those the top page shows or
    /// compares with, and those the filtered list playing is made of.
    pub(super) fn watched_lists(&self) -> Vec<String> {
        let mut out = self.page_lists();
        if let Some(pl) = &self.played {
            for uri in pl.lists() {
                if !out.iter().any(|u| u == uri) {
                    out.push(uri.to_string());
                }
            }
        }
        out
    }

    /// Sends the filtered list playing to the daemon again once the
    /// listings it is made of are loaded and change what it holds: a track
    /// added to Cool leaves Liked Songs − Cool while it plays. The playing
    /// track plays on even when it left the list.
    pub(super) fn sync_playing_list(&mut self) -> Cmds {
        let Some(pl) = self.played.as_ref().filter(|pl| !pl.pending) else {
            return vec![];
        };
        if !pl.lists().all(|uri| self.list_usable(uri)) {
            return vec![];
        }
        let Some(rows) = self.apply_sets(&pl.page, self.track_rows_of(&pl.page.uri)) else {
            return vec![];
        };
        let cur = self.current_uri();
        let mut uris = cap_uris(addable_uris(&rows), cur);
        if uris.is_empty() && is_addable(cur) {
            uris = vec![cur.to_string()]; // nothing is left: end after the playing track
        }
        if uris.is_empty() || uris == pl.uris {
            return vec![];
        }
        if let Some(pl) = self.played.as_mut() {
            pl.uris = uris.clone();
        }

        let c = self.client.clone();
        run(move || Msg::ListUpdated(c.update_list(&uris)))
    }

    pub(super) fn apply_list_updated(&mut self, res: Result<(), ApiError>) -> Cmds {
        match res {
            Ok(()) => {}
            Err(ApiError::NotPlayingList) => self.played = None, // something else plays by now
            Err(ApiError::PlayListUnavailable) => {
                self.set_err("the daemon cannot update the playing list")
            }
            Err(e) => self.set_err(e.to_string()),
        }
        vec![]
    }
}

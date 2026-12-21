//! Which tracks are in Liked Songs.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use super::library::{LIKED_SONGS_NAME, liked_songs_uri};
use super::menu::{LibraryWriteMsg, TrackRef};
use super::nav::PageKind;
use super::{Cmds, Model, Msg, run};
use crate::api::{self, ApiError};

/// How long known liked states are trusted before they are asked for again,
/// so changes made on other devices show up.
const LIKED_TTL: Duration = Duration::from_secs(2 * 60);

pub(super) fn is_track_uri(uri: &str) -> bool {
    uri.starts_with("spotify:track:")
}

impl Model {
    /// Returns whether uri is liked, or None while that is not known.
    pub(super) fn liked_state(&self, uri: &str) -> Option<bool> {
        self.liked.as_ref()?.get(uri).copied()
    }

    pub(super) fn is_liked(&self, uri: &str) -> bool {
        self.liked_state(uri).unwrap_or(false)
    }

    /// Asks for the liked state of the playing track and the visible track
    /// rows that are neither known nor already asked for.
    pub(super) fn fetch_liked(&mut self) -> Cmds {
        if self.liked_unavailable || self.status.is_none() {
            return vec![];
        }
        let expired = self.liked_at.elapsed().is_ok_and(|age| age > LIKED_TTL);
        if self.liked.is_none() || expired {
            self.liked = Some(HashMap::new());
            self.liked_pending.clear();
            self.liked_at = SystemTime::now();
        }

        let mut candidates = vec![self.current_uri().to_string()];
        let p = self.page();
        if matches!(p.kind, PageKind::Tracks | PageKind::Search) {
            let (offset, height) = (p.offset, self.list_height());
            candidates.extend(
                self.rows()
                    .into_iter()
                    .skip(offset)
                    .take(height)
                    .map(|r| r.uri),
            );
        }

        let mut uris: Vec<String> = Vec::new();
        for uri in candidates {
            if uris.len() >= api::MAX_LIKED_QUERY
                || !is_track_uri(&uri)
                || self.liked_pending.contains(&uri)
            {
                continue;
            }
            if self.liked_state(&uri).is_some() {
                continue;
            }
            self.liked_pending.insert(uri.clone());
            uris.push(uri);
        }
        if uris.is_empty() {
            return vec![];
        }

        let c = self.client.clone();
        run(move || {
            let res = c.liked(&uris);
            Msg::Liked { uris, res }
        })
    }

    pub(super) fn apply_liked(
        &mut self,
        uris: Vec<String>,
        res: Result<HashMap<String, bool>, ApiError>,
    ) {
        for uri in &uris {
            self.liked_pending.remove(uri);
        }
        match res {
            Err(ApiError::LikedUnavailable) => self.liked_unavailable = true,
            Err(_) => {} // shown as unknown; asked again on the next change
            Ok(states) => self.liked.get_or_insert_with(HashMap::new).extend(states),
        }
    }

    /// Adds the target track to Liked Songs, or removes it when it is known
    /// to be liked already.
    pub(super) fn toggle_liked(&mut self) -> Cmds {
        let Some(t) = self.add_target().filter(|t| is_track_uri(&t.uri)) else {
            self.set_err(format!("no track to add to {LIKED_SONGS_NAME}"));
            return vec![];
        };
        let liked = self.is_liked(&t.uri);
        self.set_liked_cmd(&t, !liked)
    }

    pub(super) fn set_liked_cmd(&self, t: &TrackRef, want: bool) -> Cmds {
        let (c, liked_uri) = (self.client.clone(), liked_songs_uri(self.username()));
        let (uri, title) = (t.uri.clone(), t.title.clone());
        run(move || {
            let err = c
                .set_liked(std::slice::from_ref(&uri), want)
                .err()
                .map(|e| match e {
                    ApiError::LibraryWriteUnavailable => {
                        "the daemon cannot change Liked Songs; it needs the library write endpoints"
                            .to_string()
                    }
                    e => e.to_string(),
                });
            let note = if want {
                format!("♥ Added {title} to {LIKED_SONGS_NAME}")
            } else {
                format!("Removed {title} from {LIKED_SONGS_NAME}")
            };
            Msg::LibraryWrite(LibraryWriteMsg {
                note,
                err,
                liked_uri: uri,
                liked: want,
                changed: liked_uri,
                ..LibraryWriteMsg::default()
            })
        })
    }
}

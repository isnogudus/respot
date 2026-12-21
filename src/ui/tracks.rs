//! Loading context track listings and following playback on them.

use std::time::SystemTime;

use super::nav::{PageKind, center_on};
use super::{Cmds, LIST_MAX_STALLS, LIST_POLL_INTERVAL, ListState, Model, Msg, after, run};
use crate::api::{self, ApiError};

impl Model {
    /// The context the top page lists, or "" when it is no track page.
    pub(super) fn list_uri(&self) -> String {
        let p = self.page();
        if p.kind != PageKind::Tracks {
            return String::new();
        }
        if p.now_playing() {
            return self.context_uri();
        }
        p.uri.clone()
    }

    pub(super) fn fetch_list(&self, uri: &str) -> Cmds {
        let (c, uri) = (self.client.clone(), uri.to_string());
        run(move || {
            let res = c.context_tracks(&uri);
            Msg::List { uri, res }
        })
    }

    /// Loads the listings the top page shows or compares with, unless they
    /// are cached with what the page needs and unchanged.
    pub(super) fn sync_list(&mut self) -> Cmds {
        let mut cmds = vec![];
        for uri in self.watched_lists() {
            if self.list_usable(&uri) {
                continue;
            }
            let ls = self.lists.entry(uri.clone()).or_default();
            if ls.ct.is_some() {
                // Shown until the new listing is ready.
                ls.stale = true;
                ls.stalls = 0;
            }
            cmds.extend(self.fetch_list(&uri));
        }
        cmds
    }

    pub(super) fn apply_list(
        &mut self,
        uri: String,
        res: Result<api::ContextTracks, ApiError>,
    ) -> Cmds {
        let (ct, err) = match res {
            Ok(ct) => (Some(ct), None),
            Err(e) => (None, Some(e)),
        };
        let got_listing = ct.is_some();
        let ready = ct.as_ref().is_some_and(|ct| ct.ready);

        let ls: &mut ListState = self.lists.entry(uri.clone()).or_default();
        let had_ready = ls.ct.as_ref().filter(|old| old.ready);
        match (&ct, had_ready) {
            (Some(new), Some(old)) if new.ready && new.cached <= old.cached => ls.stalls += 1,
            _ => ls.stalls = 0,
        }
        if ls.stale && got_listing && !ready && ls.ct.is_some() {
            // The daemon is enumerating the changed context again: keep
            // showing the old listing rather than an empty page until the
            // new one is ready.
        } else {
            ls.ct = ct;
            ls.err = err;
            if ready {
                ls.stale = false;
                ls.at = Some(SystemTime::now());
            }
        }
        let stalls = ls.stalls;
        if !self.watched_lists().contains(&uri) {
            return vec![];
        }

        self.follow_cursor(false);
        let mut cmds = self.fetch_liked();
        cmds.extend(self.sync_playing_list());
        if got_listing && !self.list_usable(&uri) && stalls < LIST_MAX_STALLS {
            cmds.extend(after(LIST_POLL_INTERVAL, Msg::ListPoll(uri)));
        }
        cmds
    }

    /// Keeps the cursor on the playing track while the top page lists the
    /// playing context. It stops following once the user moves the cursor
    /// away and resumes when force is set or the cursor is back on the
    /// followed track.
    pub(super) fn follow_cursor(&mut self, force: bool) {
        let p = self.page();
        let list_uri = self.list_uri();
        let shows_order = self.shows_order();
        if p.kind != PageKind::Tracks
            || !p.filter.is_empty()
            || (list_uri.is_empty() && !shows_order)
            || list_uri != self.context_uri()
        {
            return;
        }
        // A held track is the one on its way out while the next loads:
        // following it would pull the cursor back from a track the user just
        // started.
        if self.track_held && !force {
            return;
        }
        let rows = self.rows();
        let following = !self.follow_uri.is_empty();
        let mut on_followed =
            following && rows.get(p.cursor).is_some_and(|r| r.uri == self.follow_uri);
        // The followed track can leave the list, as one added to the playlist
        // a filtered list leaves out does. The cursor was not moved off it
        // then: it lost its row, and following carries on.
        if following && !self.navigated && !rows.iter().any(|r| r.uri == self.follow_uri) {
            on_followed = true;
        }
        if !force && !on_followed && (following || self.navigated) {
            return;
        }
        let cur = self.current_uri().to_string();
        // The play order can hold a track twice: there the playing one is
        // the entry after those played.
        let in_order = Some(self.order_position())
            .filter(|&i| shows_order && rows.get(i).is_some_and(|r| r.uri == cur));
        if let Some(i) = in_order.or_else(|| rows.iter().position(|r| r.uri == cur)) {
            let height = self.list_height();
            let p = self.page_mut();
            p.cursor = i;
            center_on(i, &mut p.offset, height);
            self.follow_uri = cur;
        }
    }

    /// Marks the listing of uri as changed by a write: it is loaded again
    /// now if a page shows it, else the next time one does.
    pub(super) fn list_changed(&mut self, uri: &str) -> Cmds {
        let Some(ls) = self.lists.get_mut(uri) else {
            return vec![]; // never loaded, nothing to refresh
        };
        ls.stale = true;
        ls.stalls = 0;
        if !self.watched_lists().iter().any(|u| u == uri) {
            return vec![];
        }
        self.fetch_list(uri)
    }
}

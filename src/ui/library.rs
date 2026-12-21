//! The user's playlists, saved albums and followed artists.

use super::{Cmds, Model, Msg, run};
use crate::api::{self, ApiError};

pub(super) const LIKED_SONGS_NAME: &str = "Liked Songs";

/// Tracks one of the library listings.
#[derive(Debug, Clone, Default)]
pub(super) struct LoadState {
    pub loaded: bool,
    pub loading: bool,
    pub err: Option<ApiError>,
}

impl LoadState {
    fn of<T>(res: &Result<T, ApiError>) -> Self {
        Self {
            loaded: res.is_ok(),
            loading: false,
            err: res.as_ref().err().cloned(),
        }
    }
}

/// Holds the user's playlists, saved albums and followed artists.
#[derive(Debug, Clone, Default)]
pub(super) struct LibraryData {
    pub playlists: Vec<api::LibraryPlaylist>,
    pub albums: Vec<api::LibraryAlbum>,
    pub artists: Vec<api::LibraryArtist>,
    pub playlists_state: LoadState,
    pub albums_state: LoadState,
    pub artists_state: LoadState,
}

impl LibraryData {
    pub fn apply_playlists(&mut self, res: Result<Vec<api::LibraryPlaylist>, ApiError>) {
        self.playlists_state = LoadState::of(&res);
        if let Ok(items) = res {
            self.playlists = items;
        }
    }

    pub fn apply_albums(&mut self, res: Result<Vec<api::LibraryAlbum>, ApiError>) {
        self.albums_state = LoadState::of(&res);
        if let Ok(items) = res {
            self.albums = items;
        }
    }

    pub fn apply_artists(&mut self, res: Result<Vec<api::LibraryArtist>, ApiError>) {
        self.artists_state = LoadState::of(&res);
        if let Ok(items) = res {
            self.artists = items;
        }
    }
}

/// The context URI of the user's Liked Songs.
pub(super) fn liked_songs_uri(username: &str) -> String {
    format!("spotify:user:{username}:collection")
}

impl Model {
    pub(super) fn fetch_playlists(&mut self) -> Cmds {
        self.library.playlists_state.loading = true;
        let c = self.client.clone();
        run(move || Msg::Playlists(c.library_playlists()))
    }

    pub(super) fn fetch_albums(&mut self) -> Cmds {
        self.library.albums_state.loading = true;
        let c = self.client.clone();
        run(move || Msg::Albums(c.library_albums()))
    }

    pub(super) fn fetch_artists(&mut self) -> Cmds {
        self.library.artists_state.loading = true;
        let c = self.client.clone();
        run(move || Msg::Artists(c.library_artists()))
    }

    /// Loads again the listings that failed, as they do while the daemon has
    /// no session yet.
    pub(super) fn retry_failed_library(&mut self) -> Cmds {
        let mut cmds = vec![];
        if self.library.playlists_state.err.is_some() {
            cmds.extend(self.fetch_playlists());
        }
        if self.library.albums_state.err.is_some() {
            cmds.extend(self.fetch_albums());
        }
        if self.library.artists_state.err.is_some() {
            cmds.extend(self.fetch_artists());
        }
        cmds
    }

    pub(super) fn reload_library(&mut self) -> Cmds {
        self.set_note("Reloading library …");
        // Track listings load again too: the open ones now, the others when
        // a page shows them next.
        for ls in self.lists.values_mut() {
            ls.stale = true;
            ls.stalls = 0;
        }
        let mut cmds = self.fetch_playlists();
        cmds.extend(self.fetch_albums());
        cmds.extend(self.fetch_artists());
        cmds.extend(self.sync_list());
        cmds
    }

    /// Names the playing context: the daemon's name for it, else the name it
    /// has in the library. The daemon gives none for Liked Songs.
    pub(super) fn context_name(&self) -> String {
        if let Some(p) = self.playing_list() {
            return self.list_name(p);
        }
        if let Some(name) = self
            .status
            .as_ref()
            .and_then(|st| st.context_name.as_deref())
            && !name.is_empty()
        {
            return name.to_string();
        }
        self.name_of(&self.context_uri()).to_string()
    }

    /// Names a context URI from the library, or "".
    pub(super) fn name_of(&self, uri: &str) -> &str {
        if uri.is_empty() {
            return "";
        }
        if uri == liked_songs_uri(self.username()) {
            return LIKED_SONGS_NAME;
        }
        let lib = &self.library;
        None.or_else(|| {
            lib.playlists
                .iter()
                .find(|p| p.uri == uri)
                .map(|p| p.name.as_str())
        })
        .or_else(|| {
            lib.albums
                .iter()
                .find(|a| a.uri == uri)
                .map(|a| a.name.as_str())
        })
        .or_else(|| {
            lib.artists
                .iter()
                .find(|a| a.uri == uri)
                .map(|a| a.name.as_str())
        })
        .unwrap_or("")
    }
}

/// Explains a failed library listing.
pub(super) fn library_err_text(err: &ApiError) -> String {
    match err {
        ApiError::LibraryUnavailable => {
            "The daemon does not provide this listing; it needs a go-librespot build with the library endpoints.".into()
        }
        ApiError::NoSession => "Waiting for the daemon to log in to Spotify …".into(),
        _ => format!("{err} — press ctrl+r to retry."),
    }
}

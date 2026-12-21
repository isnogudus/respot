//! Changing playlists: adding and removing tracks, creating and deleting.

use super::menu::{LibraryWriteMsg, Menu, MenuItem, TrackRef, add_to_playlist, is_addable};
use super::nav::{PageKind, RowKind, center_on};
use super::{Cmds, Model, Msg, run};
use crate::api::ApiError;

/// Asks a yes/no question; only yes acts.
pub(super) fn confirm_menu(
    title: impl Into<String>,
    subtitle: impl Into<String>,
    yes: MenuItem,
) -> Menu {
    Menu {
        title: title.into(),
        subtitle: subtitle.into(),
        items: vec![yes, MenuItem::new("←", "Cancel", |_| vec![])],
        ..Menu::default()
    }
}

impl Model {
    /// Adds t to a playlist unless the playlist already holds it, in which
    /// case it asks first. Daemons that cannot tell just add.
    pub(super) fn check_and_add_cmd(&self, t: &TrackRef, playlist_uri: &str, name: &str) -> Cmds {
        let c = self.client.clone();
        let (t, playlist_uri, name) = (t.clone(), playlist_uri.to_string(), name.to_string());
        run(
            move || match c.playlist_contains(&playlist_uri, std::slice::from_ref(&t.uri)) {
                Ok(held) if held.get(&t.uri).copied().unwrap_or(false) => Msg::Duplicate {
                    t,
                    playlist_uri,
                    name,
                },
                Ok(_) | Err(ApiError::ContainsUnavailable) => {
                    Msg::LibraryWrite(add_to_playlist(&c, &t.uri, &t.title, playlist_uri, &name))
                }
                Err(e) => Msg::LibraryWrite(LibraryWriteMsg::failed(e.to_string())),
            },
        )
    }

    pub(super) fn ask_add_again(&mut self, t: TrackRef, playlist_uri: String, name: String) {
        let subtitle = format!("{} is already in {name}. Add it again?", t.title);
        let title = format!("Already in {name}");
        self.menu = Some(confirm_menu(
            title,
            subtitle,
            MenuItem::new("+", "Add it again", move |m| {
                m.add_to_playlist_cmd(&t, &playlist_uri, &name)
            }),
        ));
    }

    /// Names the playlist uri when the user may edit it.
    fn editable_playlist(&self, uri: &str) -> Option<&str> {
        self.library
            .playlists
            .iter()
            .find(|p| p.uri == uri && p.can_edit)
            .map(|p| p.name.as_str())
    }

    /// Names the playlist t is listed in when t can be removed from it.
    pub(super) fn removable(&self, t: &TrackRef) -> Option<&str> {
        if t.position.is_none() || !is_addable(&t.uri) {
            return None;
        }
        self.editable_playlist(&t.context_uri)
    }

    /// Asks before removing t from the playlist it is listed in.
    pub(super) fn ask_remove(&mut self, t: &TrackRef) {
        let Some(name) = self.removable(t).map(str::to_string) else {
            self.set_err("select a track of one of your own playlists to remove it");
            return;
        };
        let (title, subtitle, t) = (format!("Remove from {name}?"), t.title.clone(), t.clone());
        self.menu = Some(confirm_menu(
            title,
            subtitle,
            MenuItem::new("✕", "Remove", move |m| m.remove_cmd(&t, &name)),
        ));
    }

    pub(super) fn remove_selected(&mut self) -> Cmds {
        match self.selected_row() {
            Some(r) if r.kind == RowKind::Track => {
                let t = self.row_ref(&r);
                self.ask_remove(&t);
            }
            Some(r)
                if self.page().kind == PageKind::Playlists
                    && r.uri.starts_with("spotify:playlist:") =>
            {
                self.ask_remove_playlist(&r.uri);
            }
            _ => self.set_err("select a track or a playlist to remove"),
        }
        vec![]
    }

    /// Asks before taking a playlist out of the library. For Spotify that
    /// deletes a playlist the user owns and unfollows anyone else's.
    fn ask_remove_playlist(&mut self, uri: &str) {
        let pl = self
            .library
            .playlists
            .iter()
            .rfind(|p| p.uri == uri)
            .cloned()
            .unwrap_or_default();
        let name = pl.name;
        let own = !pl.owner_username.is_empty() && pl.owner_username == self.username();
        let (title, subtitle, label, done) = if own {
            (
                format!("Delete {name}?"),
                "Its followers keep it, and Spotify can restore it.",
                "Delete",
                format!("Deleted {name}"),
            )
        } else {
            (
                format!("Remove {name} from your library?"),
                "Unfollows it; you can follow it again in Spotify.",
                "Remove",
                format!("Removed {name} from your library"),
            )
        };
        let uri = uri.to_string();
        self.menu = Some(confirm_menu(
            title,
            subtitle,
            MenuItem::new("✕", label, move |m| {
                m.remove_playlist_cmd(&uri, &name, &done)
            }),
        ));
    }

    fn remove_playlist_cmd(&self, uri: &str, name: &str, done: &str) -> Cmds {
        let c = self.client.clone();
        let (uri, name, done) = (uri.to_string(), name.to_string(), done.to_string());
        run(move || {
            let changed = |err: String| LibraryWriteMsg {
                playlists_changed: true,
                ..LibraryWriteMsg::failed(err)
            };
            Msg::LibraryWrite(match c.remove_playlist(&uri) {
                Err(ApiError::PlaylistChanged) => {
                    changed("your library changed meanwhile; reloaded, try again".into())
                }
                Err(ApiError::NotInLibrary) => changed(format!(
                    "{name} is not in your library any more, or the daemon cannot delete playlists"
                )),
                Err(e) => LibraryWriteMsg::failed(e.to_string()),
                Ok(()) => LibraryWriteMsg {
                    note: done,
                    playlists_changed: true,
                    ..LibraryWriteMsg::default()
                },
            })
        })
    }

    fn remove_cmd(&self, t: &TrackRef, name: &str) -> Cmds {
        let c = self.client.clone();
        let (t, name) = (t.clone(), name.to_string());
        run(move || {
            let playlist_uri = t.context_uri;
            Msg::LibraryWrite(
                match c.remove_from_playlist(&playlist_uri, &t.uri, t.position.unwrap_or(0)) {
                    // The listing is out of date: say so and list the playlist
                    // again.
                    Err(ApiError::PlaylistChanged | ApiError::NotInPlaylist) => LibraryWriteMsg {
                        changed: playlist_uri,
                        ..LibraryWriteMsg::failed(format!(
                            "{name} changed meanwhile; reloaded, try again"
                        ))
                    },
                    Err(e) => LibraryWriteMsg::failed(e.to_string()),
                    Ok(()) => LibraryWriteMsg {
                        note: format!("Removed {} from {name}", t.title),
                        changed: playlist_uri,
                        playlists_changed: true,
                        ..LibraryWriteMsg::default()
                    },
                },
            )
        })
    }

    /// Creates an empty playlist at the top of the library.
    pub(super) fn create_playlist(&mut self, name: &str) -> Cmds {
        let name = name.trim().to_string();
        if name.is_empty() {
            self.set_err("a playlist needs a name");
            return vec![];
        }
        let c = self.client.clone();
        run(move || {
            Msg::LibraryWrite(match c.create_playlist(&name) {
                Err(ApiError::LibraryWriteUnavailable) => {
                    LibraryWriteMsg::failed("the daemon cannot create playlists")
                }
                Err(ApiError::PlaylistChanged) => LibraryWriteMsg {
                    playlists_changed: true,
                    ..LibraryWriteMsg::failed(format!(
                        "created {name}, but your library kept changing; add it in Spotify"
                    ))
                },
                Err(e) => LibraryWriteMsg::failed(e.to_string()),
                Ok(uri) => LibraryWriteMsg {
                    note: format!("Created {name}"),
                    playlists_changed: true,
                    created: uri,
                    ..LibraryWriteMsg::default()
                },
            })
        })
    }

    /// Puts the cursor on a playlist when the playlists page it sits on
    /// lists it.
    pub(super) fn cursor_to_playlist(&mut self, uri: &str) {
        if self.page().kind != PageKind::Playlists {
            return;
        }
        if let Some(i) = self.rows().iter().position(|r| r.uri == uri) {
            let height = self.list_height();
            let p = self.page_mut();
            p.cursor = i;
            center_on(i, &mut p.offset, height);
        }
    }
}

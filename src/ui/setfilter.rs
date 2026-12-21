//! Narrowing a track page by other listings.

use std::collections::HashSet;

use super::library::{LIKED_SONGS_NAME, liked_songs_uri};
use super::menu::{LibraryWriteMsg, Menu, MenuItem, is_addable, playlist_label};
use super::nav::{Page, PageKind, Row, RowKind, plural};
use super::playlist_edit::confirm_menu;
use super::{Cmds, LIST_TTL, Model, Msg, run};

/// Narrows a track page to the tracks that are, or are not, in another
/// listing: "Liked Songs − Cool" keeps the liked tracks Cool lacks. Tracks
/// are compared by uri, so the same recording on another album counts as
/// another track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SetOp {
    pub uri: String,
    pub name: String,
    /// Keep the tracks in uri; else those not in it.
    pub only: bool,
}

impl SetOp {
    pub fn title(&self) -> String {
        format!("{} {}", if self.only { "∩" } else { "−" }, self.name)
    }
}

/// How many tracks one request adds to a playlist.
const ADD_ALL_BATCH: usize = 100;

pub(super) fn addable_uris(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter(|r| r.kind == RowKind::Track && is_addable(&r.uri))
        .map(|r| r.uri.clone())
        .collect()
}

impl Model {
    /// Lists the track uris of a listing, or None until the daemon has
    /// enumerated it. Only the uris are needed, not the tracks' metadata.
    pub(super) fn members(&self, uri: &str) -> Option<HashSet<&str>> {
        let ct = self.lists.get(uri)?.ct.as_ref().filter(|ct| ct.ready)?;
        Some(ct.tracks.iter().map(|it| it.uri.as_str()).collect())
    }

    /// Narrows rows by the page's set operations; None while a listing they
    /// compare with is not loaded yet.
    pub(super) fn apply_sets(&self, p: &Page, mut rows: Vec<Row>) -> Option<Vec<Row>> {
        for op in &p.sets {
            let set = self.members(&op.uri)?;
            rows.retain(|r| set.contains(r.uri.as_str()) == op.only);
        }
        Some(rows)
    }

    /// Names the first listing the page compares with that is not loaded
    /// yet.
    pub(super) fn pending_set<'a>(&self, p: &'a Page) -> Option<&'a SetOp> {
        p.sets.iter().find(|op| self.members(&op.uri).is_none())
    }

    /// The listings the top page shows or compares with.
    pub(super) fn page_lists(&self) -> Vec<String> {
        let uri = self.list_uri();
        if uri.is_empty() {
            return vec![];
        }
        let mut out = vec![uri];
        for op in &self.page().sets {
            if !out.contains(&op.uri) {
                out.push(op.uri.clone());
            }
        }
        out
    }

    /// Reports whether the top page, or the filtered list playing, has what
    /// it needs of uri: the listed context needs its tracks' metadata, a
    /// compared one just its uris.
    pub(super) fn list_usable(&self, uri: &str) -> bool {
        let Some(ls) = self.lists.get(uri) else {
            return false;
        };
        let Some(ct) = &ls.ct else { return false };
        let fresh = ls
            .at
            .is_some_and(|at| at.elapsed().is_ok_and(|age| age <= LIST_TTL));
        if ls.stale || !fresh {
            return false;
        }
        if uri == self.list_uri() || self.played.as_ref().is_some_and(|pl| pl.page.uri == uri) {
            return ct.complete();
        }
        ct.ready
    }

    /// Opens F: narrow the track page by a playlist, and act on what a
    /// narrowed page shows.
    pub(super) fn open_set_menu(&mut self) -> Cmds {
        let p = self.page().clone();
        let uri = self.list_uri();
        if p.kind != PageKind::Tracks || uri.is_empty() {
            self.set_err("open a track list to filter it by a playlist");
            return vec![];
        }

        let mut items = Vec::new();
        if !p.sets.is_empty()
            && let Some(rows) = self.apply_sets(&p, self.track_rows_all())
        {
            let uris = addable_uris(&rows);
            let count = plural(uris.len(), "tracks");
            let all = uris.clone();
            items.push(MenuItem::sub(
                "+",
                format!("Add all {count} to a playlist"),
                move |m| {
                    m.menu = Some(m.add_all_menu(&all));
                    vec![]
                },
            ));
            items.push(MenuItem::new(
                "»",
                format!("Queue all {count}"),
                move |m| {
                    let from = m.page_name();
                    m.note_queued(&from, &uris);
                    m.queue_all_cmd(&uris)
                },
            ));
        }

        let mut used: HashSet<&str> = HashSet::from([uri.as_str()]);
        used.extend(p.sets.iter().map(|op| op.uri.as_str()));

        // Each source is its uri, its label in the menu and its short name.
        let mut sources: Vec<(String, String, String)> = Vec::new();
        let user = self.username();
        if !user.is_empty() {
            sources.push((
                liked_songs_uri(user),
                LIKED_SONGS_NAME.into(),
                LIKED_SONGS_NAME.into(),
            ));
        }
        for pl in &self.library.playlists {
            sources.push((pl.uri.clone(), playlist_label(pl), pl.name.clone()));
        }
        for (source_uri, label, short) in sources {
            if used.contains(source_uri.as_str()) {
                continue;
            }
            let page_title = p.title.clone();
            items.push(MenuItem::sub("≡", label, move |m| {
                let pick = |only: bool| {
                    let op = SetOp {
                        uri: source_uri.clone(),
                        name: short.clone(),
                        only,
                    };
                    let label = if only {
                        format!("Only the tracks also in {short}")
                    } else {
                        format!("Without the tracks in {short}")
                    };
                    MenuItem::new(if only { "∩" } else { "−" }, label, move |m| {
                        m.push_set(op.clone())
                    })
                };
                m.menu = Some(Menu {
                    title: format!("{page_title} and {short}"),
                    items: vec![pick(false), pick(true)],
                    ..Menu::default()
                });
                vec![]
            }));
        }
        self.menu = Some(Menu {
            title: format!("Filter {} by a playlist", p.title),
            items,
            ..Menu::default()
        });
        vec![]
    }

    /// Opens the top page again, narrowed by op.
    fn push_set(&mut self, op: SetOp) -> Cmds {
        let p = self.page();
        let mut next = Page::tracks(&op.title(), &p.uri);
        next.sets = p.sets.clone();
        next.sets.push(op);
        if p.now_playing() {
            next.uri = self.context_uri(); // keep listing it when something else plays
        }
        self.push(next)
    }

    /// Lists the playlists the shown tracks can be added to.
    fn add_all_menu(&self, uris: &[String]) -> Menu {
        let items = self
            .library
            .playlists
            .iter()
            .filter(|pl| pl.can_edit)
            .map(|pl| {
                let (uris, playlist_uri, name) = (uris.to_vec(), pl.uri.clone(), pl.name.clone());
                MenuItem::sub("≡", playlist_label(pl), move |m| {
                    // Skip what the playlist already holds when its listing
                    // is known.
                    let add: Vec<String> = match m.members(&playlist_uri) {
                        Some(held) => uris
                            .iter()
                            .filter(|u| !held.contains(u.as_str()))
                            .cloned()
                            .collect(),
                        None => uris.clone(),
                    };
                    if add.is_empty() {
                        m.set_note(format!("{name} already holds all of them"));
                        return vec![];
                    }
                    let skipped = uris.len() - add.len();
                    let subtitle = if skipped > 0 {
                        format!(
                            "{} it already holds are left out.",
                            plural(skipped, "tracks")
                        )
                    } else {
                        String::new()
                    };
                    let title = format!("Add {} to {name}?", plural(add.len(), "tracks"));
                    let (playlist_uri, name) = (playlist_uri.clone(), name.clone());
                    m.menu = Some(confirm_menu(
                        title,
                        subtitle,
                        MenuItem::new("+", "Add", move |m| {
                            m.add_all_cmd(&add, &playlist_uri, &name)
                        }),
                    ));
                    vec![]
                })
            })
            .collect();
        Menu {
            title: format!("Add {} to …", plural(uris.len(), "tracks")),
            items,
            ..Menu::default()
        }
    }

    fn add_all_cmd(&self, uris: &[String], playlist_uri: &str, name: &str) -> Cmds {
        let c = self.client.clone();
        let (uris, playlist_uri, name) =
            (uris.to_vec(), playlist_uri.to_string(), name.to_string());
        run(move || {
            let mut added = 0;
            for chunk in uris.chunks(ADD_ALL_BATCH) {
                if let Err(e) = c.add_to_playlist(&playlist_uri, chunk) {
                    let err = if added > 0 {
                        format!("added {added} of {} tracks to {name}: {e}", uris.len())
                    } else {
                        e.to_string()
                    };
                    return Msg::LibraryWrite(LibraryWriteMsg {
                        changed: playlist_uri,
                        playlists_changed: added > 0,
                        ..LibraryWriteMsg::failed(err)
                    });
                }
                added += chunk.len();
            }
            Msg::LibraryWrite(LibraryWriteMsg {
                note: format!("Added {} to {name}", plural(added, "tracks")),
                changed: playlist_uri,
                playlists_changed: true,
                ..LibraryWriteMsg::default()
            })
        })
    }

    fn queue_all_cmd(&self, uris: &[String]) -> Cmds {
        let (c, uris) = (self.client.clone(), uris.to_vec());
        run(move || {
            for (i, uri) in uris.iter().enumerate() {
                if let Err(e) = c.add_to_queue(uri) {
                    let err = if i > 0 {
                        format!("queued {i} of {} tracks: {e}", uris.len())
                    } else {
                        e.to_string()
                    };
                    return Msg::LibraryWrite(LibraryWriteMsg::failed(err));
                }
            }
            Msg::LibraryWrite(LibraryWriteMsg {
                note: format!("Queued {}", plural(uris.len(), "tracks")),
                ..LibraryWriteMsg::default()
            })
        })
    }
}

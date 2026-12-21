//! Popup menus of actions.

use std::rc::Rc;

use super::library::LIKED_SONGS_NAME;
use super::liked::is_track_uri;
use super::nav::{Page, Row, RowKind, navigate, scroll_to, track_title};
use super::view::{ACCENT, GREEN, MUTED, SUBTLE, TITLE, boxed, highlight};
use super::{Cmd, Cmds, Model, Msg, run};
use crate::ansi;
use crate::api::{self, ApiError};

const MENU_MAX_WIDTH: usize = 64;
const MENU_MAX_ROWS: usize = 12;

/// Performs a menu item and returns the commands that follow; it may set the
/// model's menu to open a submenu or leave it unset to close.
pub(super) type Run = Rc<dyn Fn(&mut Model) -> Cmds>;

/// A popup list of actions. → or Enter runs an item, ← returns to the parent
/// menu, esc closes.
#[derive(Clone, Default)]
pub(super) struct Menu {
    pub title: String,
    pub subtitle: String,
    pub items: Vec<MenuItem>,
    pub cursor: usize,
    pub offset: usize,
    pub parent: Option<Box<Menu>>,
}

#[derive(Clone)]
pub(super) struct MenuItem {
    pub icon: &'static str,
    pub label: String,
    /// Opens a submenu or a page, shown with →.
    pub sub: bool,
    pub run: Run,
}

impl MenuItem {
    pub fn new(
        icon: &'static str,
        label: impl Into<String>,
        run: impl Fn(&mut Model) -> Cmds + 'static,
    ) -> Self {
        Self {
            icon,
            label: label.into(),
            sub: false,
            run: Rc::new(run),
        }
    }

    pub fn sub(
        icon: &'static str,
        label: impl Into<String>,
        run: impl Fn(&mut Model) -> Cmds + 'static,
    ) -> Self {
        Self {
            sub: true,
            ..Self::new(icon, label, run)
        }
    }
}

/// Reports the outcome of adding a track somewhere.
#[derive(Debug, Clone, Default)]
pub struct LibraryWriteMsg {
    pub(super) note: String,
    pub(super) err: Option<String>,

    /// Set when the write changed a track's liked state.
    pub(super) liked_uri: String,
    pub(super) liked: bool,

    /// The context whose track listing the write changed.
    pub(super) changed: String,
    /// Set when playlist lengths in the library changed.
    pub(super) playlists_changed: bool,
    /// A playlist the write created, for the cursor to land on.
    pub(super) created: String,
}

impl LibraryWriteMsg {
    pub(super) fn failed(err: impl Into<String>) -> Self {
        Self {
            err: Some(err.into()),
            ..Self::default()
        }
    }
}

/// A track an action menu acts on.
#[derive(Debug, Clone, Default)]
pub struct TrackRef {
    pub(super) uri: String,
    pub(super) title: String,
    /// The context to play it in, "" for none.
    pub(super) context_uri: String,
    pub(super) album_uri: String,
    pub(super) album_name: String,
    pub(super) artist_uris: Vec<String>,
    pub(super) artists: Vec<String>,
    /// The entry's index in context_uri's listing, None when the track does
    /// not come from a listed row.
    pub(super) position: Option<usize>,
}

fn ref_from_track(t: Option<&api::Track>, uri: &str, context_uri: String) -> TrackRef {
    let mut r = TrackRef {
        uri: uri.into(),
        title: track_title(uri, t),
        context_uri,
        ..TrackRef::default()
    };
    if let Some(t) = t {
        r.album_uri = t.album_uri.clone();
        r.album_name = t.album_name.clone();
        r.artist_uris = t.artist_uris.clone();
        r.artists = t.artist_names.clone();
    }
    r
}

pub(super) fn is_addable(uri: &str) -> bool {
    uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:")
}

/// The label of a playlist with the folders it sits in.
pub(super) fn playlist_label(p: &api::LibraryPlaylist) -> String {
    if p.folder.is_empty() {
        return p.name.clone();
    }
    format!("{} › {}", p.folder.join(" › "), p.name)
}

impl Model {
    /// The track an action acts on: the selected row on a track page,
    /// otherwise the playing track. None when there is none to add.
    pub(super) fn add_target(&self) -> Option<TrackRef> {
        if let Some(r) = self.selected_row().filter(|r| r.kind == RowKind::Track) {
            return is_addable(&r.uri).then(|| self.row_ref(&r));
        }
        let t = self.current_track()?;
        is_addable(&t.uri).then(|| ref_from_track(Some(t), &t.uri, self.context_uri()))
    }

    pub(super) fn open_track_menu(&mut self, r: &Row) -> Cmds {
        self.menu = Some(self.track_menu(self.row_ref(r)));
        vec![]
    }

    /// Describes the track of a row, with its position in the listing.
    pub(super) fn row_ref(&self, r: &Row) -> TrackRef {
        let mut t = ref_from_track(r.track.as_deref(), &r.uri, self.list_uri());
        t.position = Some(r.index);
        t
    }

    fn track_menu(&self, t: TrackRef) -> Menu {
        let mut items = Vec::new();

        let tr = t.clone();
        items.push(MenuItem::new("▶", "Play", move |m| {
            m.follow_uri = tr.uri.clone();
            m.navigated = false;
            let (uri, ctx) = (tr.uri.clone(), tr.context_uri.clone());
            if ctx.is_empty() {
                return m.action(move |c| c.play(&uri, ""));
            }
            m.action(move |c| c.play(&ctx, &uri))
        }));

        let tr = t.clone();
        items.push(MenuItem::new("+", "Add to queue", move |m| {
            m.set_note(format!("Queued: {}", tr.title));
            let from = m.page_name();
            m.note_queued(&from, std::slice::from_ref(&tr.uri));
            let uri = tr.uri.clone();
            m.action(move |c| c.add_to_queue(&uri))
        }));

        if is_track_uri(&t.uri) {
            let label = if self.is_liked(&t.uri) {
                format!("Remove from {LIKED_SONGS_NAME}")
            } else {
                format!("Add to {LIKED_SONGS_NAME}")
            };
            let tr = t.clone();
            items.push(MenuItem::new("♥", label, move |m| {
                let liked = m.is_liked(&tr.uri);
                m.set_liked_cmd(&tr, !liked)
            }));
        }

        if let Some(name) = self.removable(&t) {
            let tr = t.clone();
            items.push(MenuItem::sub(
                "✕",
                format!("Remove from {name}"),
                move |m| {
                    m.ask_remove(&tr);
                    vec![]
                },
            ));
        }

        let tr = t.clone();
        items.push(MenuItem::sub("≡", "Add to playlist", move |m| {
            m.menu = Some(m.playlist_menu(&tr));
            vec![]
        }));

        if !t.album_uri.is_empty() {
            let (uri, name) = (t.album_uri.clone(), t.album_name.clone());
            items.push(MenuItem::sub(
                "◎",
                format!("Go to album · {name}"),
                move |m| m.push(Page::tracks(&name, &uri)),
            ));
        }
        for (uri, name) in t.artist_uris.iter().zip(&t.artists) {
            if uri.is_empty() {
                continue;
            }
            let (uri, name) = (uri.clone(), name.clone());
            items.push(MenuItem::sub(
                "☺",
                format!("Go to artist · {name}"),
                move |m| m.push(Page::tracks(&name, &uri)),
            ));
        }

        Menu {
            title: t.title,
            items,
            ..Menu::default()
        }
    }

    /// Lists the playlists a track can be added to.
    pub(super) fn playlist_menu(&self, t: &TrackRef) -> Menu {
        let items = self
            .library
            .playlists
            .iter()
            .filter(|p| p.can_edit)
            .map(|p| {
                let (t, uri, name) = (t.clone(), p.uri.clone(), p.name.clone());
                MenuItem::new("≡", playlist_label(p), move |m| {
                    m.check_and_add_cmd(&t, &uri, &name)
                })
            })
            .collect();
        Menu {
            title: "Add to playlist".into(),
            subtitle: t.title.clone(),
            items,
            ..Menu::default()
        }
    }

    /// Opens "Add to …" for the target track: Liked Songs and the playlists
    /// the user may edit.
    pub(super) fn open_add_menu(&mut self) -> Cmds {
        let Some(t) = self.add_target() else {
            self.set_err("no track to add");
            return vec![];
        };
        let mut mn = self.playlist_menu(&t);
        mn.title = "Add to …".into();
        if is_track_uri(&t.uri) {
            let mut label = LIKED_SONGS_NAME.to_string();
            if self.is_liked(&t.uri) {
                label += "  (already liked)";
            }
            mn.items.insert(
                0,
                MenuItem::new("♥", label, move |m| m.set_liked_cmd(&t, true)),
            );
        }
        self.menu = Some(mn);
        vec![]
    }

    pub(super) fn add_to_playlist_cmd(&self, t: &TrackRef, playlist_uri: &str, name: &str) -> Cmds {
        let c = self.client.clone();
        let (uri, title, playlist_uri, name) = (
            t.uri.clone(),
            t.title.clone(),
            playlist_uri.to_string(),
            name.to_string(),
        );
        run(move || Msg::LibraryWrite(add_to_playlist(&c, &uri, &title, playlist_uri, &name)))
    }

    pub(super) fn handle_menu_key(&mut self, key: &str) -> Cmds {
        let Some(mut mn) = self.menu.clone() else {
            return vec![];
        };
        match key {
            "ctrl+c" => return vec![Cmd::Quit],
            "esc" | "q" => self.menu = None,
            "left" | "h" | "backspace" => self.menu = mn.parent.map(|parent| *parent),
            "right" | "l" | "enter" => {
                let Some(item) = mn.items.get(mn.cursor).cloned() else {
                    return vec![];
                };
                self.menu = None;
                let cmds = (item.run)(self);
                if let (true, Some(opened)) = (item.sub, self.menu.as_mut()) {
                    opened.parent = Some(Box::new(mn)); // ← returns to this menu as it is now
                }
                return cmds;
            }
            _ => {
                let n = mn.items.len();
                if navigate(key, &mut mn.cursor, &mut mn.offset, n, MENU_MAX_ROWS) {
                    self.menu = Some(mn);
                }
            }
        }
        vec![]
    }

    pub(super) fn render_menu(&self) -> String {
        let Some(mn) = &self.menu else {
            return String::new();
        };
        let w = MENU_MAX_WIDTH.min(self.content_width().saturating_sub(4));
        let inner = w.saturating_sub(4);

        let mut lines = vec![TITLE.render(&ansi::truncate(&mn.title, inner, "…"))];
        if !mn.subtitle.is_empty() {
            lines.push(MUTED.render(&ansi::truncate(&mn.subtitle, inner, "…")));
        }
        lines.push(String::new());
        if mn.items.is_empty() {
            lines.push(SUBTLE.render("Nothing to choose from."));
        }
        let mut offset = mn.offset;
        scroll_to(mn.cursor, &mut offset, MENU_MAX_ROWS);
        for (i, it) in mn.items.iter().enumerate().skip(offset).take(MENU_MAX_ROWS) {
            let arrow = if it.sub { " →" } else { "" };
            let label = ansi::truncate(&it.label, inner.saturating_sub(6), "…");
            let pad = inner
                .saturating_sub(3 + ansi::width(&label) + ansi::width(arrow))
                .max(1);
            let mut line = format!(
                " {} {label}{}{}",
                ACCENT.render(it.icon),
                " ".repeat(pad),
                SUBTLE.render(arrow)
            );
            if i == mn.cursor {
                line = highlight(&line, inner);
            }
            lines.push(line);
        }
        let hint = if mn.parent.is_some() {
            "→ choose · ← back · esc close"
        } else {
            "→ choose · esc close"
        };
        lines.push(String::new());
        lines.push(SUBTLE.render(hint));

        boxed(&lines, inner, GREEN)
    }
}

/// Appends a track to a playlist and says how that went.
pub(super) fn add_to_playlist(
    c: &api::Client,
    uri: &str,
    title: &str,
    playlist_uri: String,
    name: &str,
) -> LibraryWriteMsg {
    let err = c
        .add_to_playlist(&playlist_uri, &[uri.to_string()])
        .err()
        .map(|e| match e {
            ApiError::LibraryWriteUnavailable => {
                "the daemon cannot add to playlists; it needs the library write endpoints"
                    .to_string()
            }
            e => e.to_string(),
        });
    LibraryWriteMsg {
        note: format!("Added {title} to {name}"),
        err,
        changed: playlist_uri,
        playlists_changed: true,
        ..LibraryWriteMsg::default()
    }
}

/// Draws fg over the lines of bg with its top left corner at x, y.
pub(super) fn overlay(mut bg: Vec<String>, fg: &str, x: usize, y: usize) -> Vec<String> {
    for (i, line) in fg.split('\n').enumerate() {
        let Some(under) = bg.get_mut(y + i) else {
            continue;
        };
        let mut left = ansi::truncate(under, x, "");
        left.push_str(&" ".repeat(x.saturating_sub(ansi::width(&left))));
        let right = ansi::truncate_left(under, x + ansi::width(line));
        *under = format!("{left}{}{line}{}{right}", ansi::RESET, ansi::RESET);
    }
    bg
}

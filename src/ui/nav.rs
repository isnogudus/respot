//! Pages, their rows and moving between them.

use std::collections::HashMap;
use std::sync::Arc;

use super::library::{LIKED_SONGS_NAME, LoadState, liked_songs_uri};
use super::search::SearchKind;
use super::setfilter::SetOp;
use super::{Cmds, Model};
use crate::api::{self, ApiError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PageKind {
    #[default]
    Home,
    Playlists,
    Albums,
    Artists,
    Tracks,
    Search,
}

/// One level of the browsing stack.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Page {
    pub kind: PageKind,
    /// The breadcrumb label.
    pub title: String,

    /// The context a track page lists; empty lists whatever plays now.
    pub uri: String,
    /// The folder path a playlists page shows.
    pub folder: Vec<String>,

    pub cursor: usize,
    pub offset: usize,
    pub filter: String,
    /// Narrow a track page by other listings, applied in order.
    pub sets: Vec<SetOp>,

    /// What a search page searched for, and what of it the page lists.
    pub query: String,
    pub search: SearchKind,
}

impl Page {
    pub fn tracks(title: &str, uri: &str) -> Self {
        Self {
            kind: PageKind::Tracks,
            title: title.into(),
            uri: uri.into(),
            ..Self::default()
        }
    }

    /// Reports whether the page lists whatever plays now.
    pub fn now_playing(&self) -> bool {
        self.kind == PageKind::Tracks && self.uri.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum RowKind {
    /// Opens a page.
    #[default]
    Link,
    /// A track of the page's context.
    Track,
}

/// One line of a page.
#[derive(Debug, Clone, Default)]
pub(super) struct Row {
    pub kind: RowKind,
    /// One glyph.
    pub icon: &'static str,
    pub label: String,
    /// Shown right aligned.
    pub info: String,
    /// What Enter plays: a context for links, the track for tracks.
    pub uri: String,
    /// The page → opens; None for rows that open a menu instead.
    pub open: Option<Box<Page>>,

    /// The track of a track row, when the daemon has resolved it.
    pub track: Option<Arc<api::Track>>,
    /// A track row's position in the context.
    pub index: usize,
    /// For folder rows, the playlists inside.
    pub count: usize,
}

impl Row {
    fn link(icon: &'static str, label: &str, info: String, uri: &str, open: Page) -> Self {
        Self {
            icon,
            label: label.into(),
            info,
            uri: uri.into(),
            open: Some(Box::new(open)),
            ..Self::default()
        }
    }
}

fn count_info(s: &LoadState, n: usize, what: &str) -> String {
    match &s.err {
        Some(ApiError::NoSession) => "…".into(), // loads again once the daemon has logged in
        Some(_) => "unavailable".into(),
        None if !s.loaded => "…".into(),
        None => plural(n, what),
    }
}

/// Formats a count with its noun, singular for one: "1 track".
pub(super) fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        return format!("1 {}", noun.strip_suffix('s').unwrap_or(noun));
    }
    format!("{n} {noun}")
}

pub(super) fn album_row(a: &api::LibraryAlbum) -> Row {
    let name = or_uri(&a.name, &a.uri);
    let mut label = name.to_string();
    if !a.artist_names.is_empty() {
        label = format!("{label} — {}", a.artist_names.join(", "));
    }
    let info = if a.year > 0 {
        a.year.to_string()
    } else {
        String::new()
    };
    Row::link("◎", &label, info, &a.uri, Page::tracks(name, &a.uri))
}

pub(super) fn artist_row(a: &api::LibraryArtist) -> Row {
    let name = or_uri(&a.name, &a.uri);
    Row::link("☺", name, String::new(), &a.uri, Page::tracks(name, &a.uri))
}

pub(super) fn or_uri<'a>(name: &'a str, uri: &'a str) -> &'a str {
    if name.is_empty() { uri } else { name }
}

pub(super) fn track_title(uri: &str, track: Option<&api::Track>) -> String {
    match track {
        Some(t) => format!("{} — {}", t.name, t.artist_names.join(", ")),
        None => uri.to_string(),
    }
}

/// A track row for it at position index of its listing.
pub(super) fn track_row(uri: &str, track: Option<&Arc<api::Track>>, index: usize) -> Row {
    Row {
        kind: RowKind::Track,
        label: track_title(uri, track.map(|t| t.as_ref())),
        uri: uri.to_string(),
        track: track.cloned(),
        index,
        ..Row::default()
    }
}

impl Model {
    pub(super) fn page(&self) -> &Page {
        self.stack
            .last()
            .expect("the stack always holds the start page")
    }

    pub(super) fn page_mut(&mut self) -> &mut Page {
        self.stack
            .last_mut()
            .expect("the stack always holds the start page")
    }

    /// Lists the page's rows, narrowed by its filter.
    pub(super) fn rows(&self) -> Vec<Row> {
        let p = self.page();
        let mut all = self.rows_of(p);
        if p.filter.is_empty() {
            return all;
        }
        let filter = p.filter.to_lowercase();
        let words: Vec<&str> = filter.split_whitespace().collect();
        all.retain(|r| {
            let hay = r.label.to_lowercase();
            words.iter().all(|w| hay.contains(w))
        });
        all
    }

    pub(super) fn rows_of(&self, p: &Page) -> Vec<Row> {
        match p.kind {
            PageKind::Home => self.home_rows(),
            PageKind::Playlists => self.playlist_rows(&p.folder),
            PageKind::Albums => self.library.albums.iter().map(album_row).collect(),
            PageKind::Artists => self.library.artists.iter().map(artist_row).collect(),
            PageKind::Tracks if p.now_playing() && self.context_uri().is_empty() => {
                self.order_rows()
            }
            PageKind::Tracks => self
                .apply_sets(p, self.track_rows_all())
                .unwrap_or_default(),
            PageKind::Search => self.search_rows(p),
        }
    }

    pub(super) fn home_rows(&self) -> Vec<Row> {
        let lib = &self.library;
        let mut rows = Vec::new();
        let uri = self.context_uri();
        if !uri.is_empty() || !self.current_uri().is_empty() {
            let mut open = Page {
                kind: PageKind::Tracks,
                title: "Now playing".into(),
                ..Page::default()
            };
            if let Some(p) = self.playing_list() {
                open.sets = p.sets.clone();
            }
            rows.push(Row::link(
                "♪",
                &self.now_playing_label(),
                String::new(),
                &uri,
                open,
            ));
        }
        let user = self.username();
        if !user.is_empty() {
            let uri = liked_songs_uri(user);
            rows.push(Row::link(
                "♥",
                LIKED_SONGS_NAME,
                String::new(),
                &uri,
                Page::tracks(LIKED_SONGS_NAME, &uri),
            ));
        }
        let section = |kind, title: &str| Page {
            kind,
            title: title.into(),
            ..Page::default()
        };
        rows.push(Row::link(
            "≡",
            "Playlists",
            count_info(&lib.playlists_state, lib.playlists.len(), "playlists"),
            "",
            section(PageKind::Playlists, "Playlists"),
        ));
        rows.push(Row::link(
            "◎",
            "Albums",
            count_info(&lib.albums_state, lib.albums.len(), "albums"),
            "",
            section(PageKind::Albums, "Albums"),
        ));
        rows.push(Row::link(
            "☺",
            "Artists",
            count_info(&lib.artists_state, lib.artists.len(), "artists"),
            "",
            section(PageKind::Artists, "Artists"),
        ));
        rows
    }

    /// Lists the folders and playlists directly inside folder, in library
    /// order; a folder appears where its first playlist is.
    fn playlist_rows(&self, folder: &[String]) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for p in &self.library.playlists {
            if !p.folder.starts_with(folder) {
                continue;
            }
            if p.folder.len() == folder.len() {
                rows.push(Row::link(
                    "≡",
                    &p.name,
                    plural(p.length, "tracks"),
                    &p.uri,
                    Page::tracks(&p.name, &p.uri),
                ));
                continue;
            }
            let name = p.folder[folder.len()].as_str();
            let i = *seen.entry(name).or_insert_with(|| {
                let mut path = folder.to_vec();
                path.push(name.to_string());
                let open = Page {
                    kind: PageKind::Playlists,
                    title: name.into(),
                    folder: path,
                    ..Page::default()
                };
                rows.push(Row::link("▸", name, String::new(), "", open));
                rows.len() - 1
            });
            rows[i].count += 1;
            rows[i].info = plural(rows[i].count, "playlists");
        }
        rows
    }

    /// Lists all tracks of the top page's context, before its set operations
    /// narrow them.
    pub(super) fn track_rows_all(&self) -> Vec<Row> {
        self.track_rows_of(&self.list_uri())
    }

    /// Lists all tracks of a loaded context.
    pub(super) fn track_rows_of(&self, uri: &str) -> Vec<Row> {
        let Some(ct) = self.lists.get(uri).and_then(|ls| ls.ct.as_ref()) else {
            return Vec::new();
        };
        ct.tracks
            .iter()
            .enumerate()
            .map(|(i, it)| track_row(&it.uri, it.track.as_ref(), i))
            .collect()
    }

    /// Returns the row under the cursor.
    pub(super) fn selected_row(&self) -> Option<Row> {
        let cursor = self.page().cursor;
        self.rows().into_iter().nth(cursor)
    }

    /// Keeps the cursor visible after the page got shorter.
    pub(super) fn clamp_offset(&mut self) {
        let height = self.list_height();
        let p = self.page_mut();
        scroll_to(p.cursor, &mut p.offset, height);
    }

    pub(super) fn clamp_cursor(&mut self) {
        let n = self.rows().len();
        let p = self.page_mut();
        p.cursor = p.cursor.min(n.saturating_sub(1));
    }

    /// Opens a page on top of the stack.
    pub(super) fn push(&mut self, p: Page) -> Cmds {
        self.stack.push(p);
        self.navigated = false;
        self.follow_uri.clear();
        let mut cmds = self.sync_list();
        self.follow_cursor(true);
        cmds.extend(self.fetch_liked());
        cmds
    }

    /// Returns to the page below.
    fn back(&mut self) -> Cmds {
        if self.stack.len() == 1 {
            return vec![];
        }
        self.stack.pop();
        self.navigated = true;
        self.follow_uri.clear();
        let mut cmds = self.sync_list();
        cmds.extend(self.fetch_liked());
        cmds
    }

    pub(super) fn go_home(&mut self) -> Cmds {
        self.stack.truncate(1);
        vec![]
    }

    /// Shows what plays now, with the cursor on the playing track.
    pub(super) fn go_now_playing(&mut self) -> Cmds {
        if self.page().now_playing() {
            self.navigated = false;
            self.follow_cursor(true);
            return self.fetch_liked();
        }
        self.push(Page {
            kind: PageKind::Tracks,
            title: "Now playing".into(),
            ..Page::default()
        })
    }

    pub(super) fn handle_page_key(&mut self, key: &str) -> Cmds {
        let n = self.rows().len();
        let height = self.list_height();
        let p = self.page_mut();
        if navigate(key, &mut p.cursor, &mut p.offset, n, height) {
            if p.kind == PageKind::Tracks {
                self.navigated = true;
            }
            let mut cmds = self.fetch_liked();
            cmds.extend(self.search_more());
            return cmds;
        }

        match key {
            "right" | "l" => match self.selected_row() {
                Some(Row {
                    open: Some(open), ..
                }) => self.push(*open),
                Some(r) if r.kind == RowKind::Track => self.open_track_menu(&r),
                _ => vec![],
            },
            "left" | "h" | "backspace" => self.back(),
            "enter" => match self.selected_row() {
                Some(r) => self.play_row(r),
                None => vec![],
            },
            _ => vec![],
        }
    }

    /// Plays a row: a context from its start, or a track within the page's
    /// context.
    fn play_row(&mut self, r: Row) -> Cmds {
        let is_track = r.kind == RowKind::Track;
        if is_track && self.page().kind == PageKind::Search {
            let uri = r.uri;
            self.follow_uri = uri.clone();
            self.navigated = false;
            self.set_note(format!("Playing {}", r.label));
            return self.action(move |c| c.play(&uri, ""));
        }
        if is_track && !self.page().sets.is_empty() {
            return self.play_set_row(&r);
        }
        if is_track && self.shows_order() {
            return self.play_order_row(&r);
        }
        if is_track {
            let (ctx_uri, track_uri) = (self.list_uri(), r.uri);
            // Follow the track we start.
            self.follow_uri = track_uri.clone();
            self.navigated = false;
            return self.action(move |c| c.play(&ctx_uri, &track_uri));
        }
        match r.open {
            Some(open)
                if !r.uri.is_empty() && open.kind == PageKind::Tracks && !open.uri.is_empty() =>
            {
                let uri = r.uri;
                self.set_note(format!("Playing {}", r.label));
                self.action(move |c| c.play(&uri, ""))
            }
            Some(open) => self.push(*open),
            None => vec![],
        }
    }

    /// Adds the selected track to the queue.
    pub(super) fn enqueue_selected(&mut self) -> Cmds {
        let Some(r) = self.selected_row().filter(|r| r.kind == RowKind::Track) else {
            self.set_err("select a track to queue");
            return vec![];
        };
        let uri = r.uri;
        self.set_note(format!("Queued: {}", r.label));
        let from = self.page_name();
        self.note_queued(&from, std::slice::from_ref(&uri));
        self.action(move |c| c.add_to_queue(&uri))
    }
}

/// Moves a list cursor for the common movement keys and reports whether the
/// key was one of them.
pub(super) fn navigate(
    key: &str,
    cursor: &mut usize,
    offset: &mut usize,
    n: usize,
    rows: usize,
) -> bool {
    let page = rows.saturating_sub(1).max(1);
    let last = n.saturating_sub(1);
    *cursor = match key {
        "up" | "k" => cursor.saturating_sub(1),
        "down" | "j" => *cursor + 1,
        "pgup" | "ctrl+u" => cursor.saturating_sub(page),
        "pgdown" | "ctrl+d" => *cursor + page,
        "home" | "g" => 0,
        "end" | "G" => last,
        _ => return false,
    }
    .min(last);
    scroll_to(*cursor, offset, rows);
    true
}

/// Moves offset the least needed to keep cursor within rows.
pub(super) fn scroll_to(cursor: usize, offset: &mut usize, rows: usize) {
    if cursor < *offset {
        *offset = cursor;
    }
    if cursor >= *offset + rows {
        *offset = cursor + 1 - rows;
    }
}

/// Puts cursor in the middle of the view unless it is already visible.
pub(super) fn center_on(cursor: usize, offset: &mut usize, rows: usize) {
    if cursor < *offset || cursor >= *offset + rows {
        *offset = cursor.saturating_sub(rows / 2);
    }
}

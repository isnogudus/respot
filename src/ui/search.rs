//! Searching Spotify.

use std::collections::{HashMap, HashSet};

use super::nav::{Page, PageKind, Row, album_row, artist_row, or_uri, track_row};
use super::{Cmds, Model, Msg, run};
use crate::api::{self, ApiError};

/// What a search page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(super) enum SearchKind {
    /// The best results of every kind.
    #[default]
    Top,
    Tracks,
    Artists,
    Albums,
    Playlists,
}

/// The order the kinds show in on the overview.
const SEARCH_KINDS: [SearchKind; 4] = [
    SearchKind::Tracks,
    SearchKind::Artists,
    SearchKind::Albums,
    SearchKind::Playlists,
];

impl SearchKind {
    fn noun(self) -> &'static str {
        match self {
            Self::Tracks => "tracks",
            Self::Artists => "artists",
            Self::Albums => "albums",
            Self::Playlists => "playlists",
            Self::Top => "results",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Tracks => "Tracks",
            Self::Artists => "Artists",
            Self::Albums => "Albums",
            Self::Playlists => "Playlists",
            Self::Top => "Results",
        }
    }

    /// How many results of the kind the overview shows.
    fn top_n(self) -> usize {
        if self == Self::Tracks { 5 } else { 3 }
    }
}

/// How many results of each kind a search loads first.
const SEARCH_FIRST: usize = 20;
/// Loads the next results once the cursor is this close to the end of what
/// is loaded.
const SEARCH_MORE_AHEAD: usize = 10;
/// As far as Spotify pages through results.
const SEARCH_MAX_RESULTS: usize = 1000;

/// What a search found of one kind so far.
#[derive(Debug, Clone, Default)]
pub(super) struct SearchList {
    pub rows: Vec<Row>,
    seen: HashSet<String>,
    /// The offset of the next page.
    next: usize,
    total: usize,
    loading: bool,
    done: bool,
    err: Option<ApiError>,
}

/// Holds the results of one query.
#[derive(Debug, Clone, Default)]
pub(super) struct SearchState {
    lists: HashMap<SearchKind, SearchList>,
}

/// A page of results of one kind.
pub struct SearchMsg {
    query: String,
    kind: SearchKind,
    offset: usize,
    /// The rows of the page and Spotify's estimate of how many there are.
    res: Result<(Vec<Row>, usize), ApiError>,
}

fn search_playlist_row(p: &api::SearchPlaylist) -> Row {
    let info = match p.owner_username.as_str() {
        "" => String::new(),
        "spotify" => "by Spotify".into(),
        owner => format!("by {owner}"),
    };
    let name = or_uri(&p.name, &p.uri);
    Row {
        icon: "≡",
        label: name.into(),
        info,
        uri: p.uri.clone(),
        open: Some(Box::new(Page::tracks(name, &p.uri))),
        ..Row::default()
    }
}

/// Explains why a search failed.
fn search_err_text(err: &ApiError) -> String {
    match err {
        ApiError::SearchDisabled => {
            "The daemon does not search: set search.enabled: true in its config and restart it."
                .into()
        }
        ApiError::NoSession => "The daemon has no Spotify session yet.".into(),
        ApiError::SearchRateLimited(_) => format!("{err}."),
        _ => format!("Search failed: {err}"),
    }
}

/// How many results Spotify reckons there are.
pub(super) fn search_count(l: &SearchList) -> String {
    if l.done {
        return l.rows.len().to_string();
    }
    format!("about {}", l.total)
}

impl Model {
    /// Searches Spotify for q and opens its overview.
    pub(super) fn start_search(&mut self, q: &str) -> Cmds {
        let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
        if q.is_empty() {
            return vec![];
        }
        let mut st = SearchState::default();
        let mut cmds = vec![];
        for k in SEARCH_KINDS {
            st.lists.insert(
                k,
                SearchList {
                    loading: true,
                    ..SearchList::default()
                },
            );
            cmds.extend(self.fetch_search(&q, k, 0, SEARCH_FIRST));
        }
        self.searches.insert(q.clone(), st);
        cmds.extend(self.push(Page {
            kind: PageKind::Search,
            title: format!("Search “{q}”"),
            query: q,
            search: SearchKind::Top,
            ..Page::default()
        }));
        cmds
    }

    fn fetch_search(&self, q: &str, kind: SearchKind, offset: usize, limit: usize) -> Cmds {
        let (c, q) = (self.client.clone(), q.to_string());
        run(move || {
            let res = match kind {
                SearchKind::Tracks => c.search_tracks(&q, offset, limit).map(|p| {
                    let rows = p.items.into_iter().map(|t| {
                        let t = std::sync::Arc::new(t);
                        track_row(&t.uri, Some(&t), 0)
                    });
                    (rows.collect(), p.total)
                }),
                SearchKind::Artists => c
                    .search_artists(&q, offset, limit)
                    .map(|p| (p.items.iter().map(artist_row).collect(), p.total)),
                SearchKind::Albums => c
                    .search_albums(&q, offset, limit)
                    .map(|p| (p.items.iter().map(album_row).collect(), p.total)),
                SearchKind::Playlists => c
                    .search_playlists(&q, offset, limit)
                    .map(|p| (p.items.iter().map(search_playlist_row).collect(), p.total)),
                SearchKind::Top => Ok((Vec::new(), 0)),
            };
            Msg::Search(SearchMsg {
                query: q,
                kind,
                offset,
                res,
            })
        })
    }

    pub(super) fn apply_search(&mut self, msg: SearchMsg) -> Cmds {
        let on_this_kind = self.page().kind == PageKind::Search && self.page().search == msg.kind;
        let Some(l) = self
            .searches
            .get_mut(&msg.query)
            .and_then(|st| st.lists.get_mut(&msg.kind))
        else {
            return vec![];
        };
        l.loading = false;
        let (rows, total) = match msg.res {
            Ok(page) => page,
            Err(e) => {
                let more_failed = !l.rows.is_empty() && on_this_kind;
                let text = search_err_text(&e);
                l.err = Some(e);
                if more_failed {
                    self.set_err(text); // more results could not load
                }
                return vec![];
            }
        };
        l.err = None;
        let n = rows.len();
        // Pages may repeat a result: each shows once.
        for mut r in rows {
            if !l.seen.insert(r.uri.clone()) {
                continue;
            }
            r.index = l.rows.len();
            l.rows.push(r);
        }
        l.next = msg.offset + n;
        l.total = total;
        l.done = n == 0 || l.next >= total || l.next >= SEARCH_MAX_RESULTS;
        self.clamp_cursor();
        let mut cmds = self.fetch_liked();
        cmds.extend(self.search_more());
        cmds
    }

    /// Loads the next results of the search page on top once the cursor
    /// nears the end of what is loaded.
    pub(super) fn search_more(&mut self) -> Cmds {
        let p = self.page();
        if p.kind != PageKind::Search || p.search == SearchKind::Top {
            return vec![];
        }
        let (query, kind, cursor) = (p.query.clone(), p.search, p.cursor);
        let Some(l) = self
            .searches
            .get_mut(&query)
            .and_then(|st| st.lists.get_mut(&kind))
        else {
            return vec![];
        };
        if l.loading || l.done || l.err.is_some() || cursor + SEARCH_MORE_AHEAD < l.rows.len() {
            return vec![];
        }
        l.loading = true;
        let next = l.next;
        self.fetch_search(&query, kind, next, api::MAX_SEARCH_LIMIT)
    }

    pub(super) fn search_list(&self, p: &Page) -> Option<&SearchList> {
        self.searches.get(&p.query)?.lists.get(&p.search)
    }

    /// Lists a search page: on the overview the best results of each kind,
    /// each followed by a row opening all of them.
    pub(super) fn search_rows(&self, p: &Page) -> Vec<Row> {
        let Some(st) = self.searches.get(&p.query) else {
            return vec![];
        };
        if p.search != SearchKind::Top {
            return st
                .lists
                .get(&p.search)
                .map(|l| l.rows.clone())
                .unwrap_or_default();
        }
        let mut rows = Vec::new();
        for k in SEARCH_KINDS {
            let Some(l) = st.lists.get(&k) else { continue };
            let n = l.rows.len().min(k.top_n());
            rows.extend_from_slice(&l.rows[..n]);
            if l.rows.len() > n {
                rows.push(Row {
                    icon: "…",
                    label: format!("All {}", k.noun()),
                    info: search_count(l),
                    open: Some(Box::new(Page {
                        kind: PageKind::Search,
                        title: k.title().into(),
                        query: p.query.clone(),
                        search: k,
                        ..Page::default()
                    })),
                    ..Row::default()
                });
            }
        }
        rows
    }

    /// Explains a search page without rows.
    pub(super) fn search_empty_text(&self, p: &Page) -> String {
        let Some(st) = self.searches.get(&p.query) else {
            return "Search with S.".into();
        };
        let one = [p.search];
        let kinds: &[SearchKind] = if p.search == SearchKind::Top {
            &SEARCH_KINDS
        } else {
            &one
        };
        let mut err = None;
        for l in kinds.iter().filter_map(|k| st.lists.get(k)) {
            if l.loading {
                return format!("Searching for “{}” …", p.query);
            }
            err = err.or(l.err.as_ref());
        }
        match err {
            Some(e) => search_err_text(e),
            None => format!("Nothing found for “{}”.", p.query),
        }
    }
}

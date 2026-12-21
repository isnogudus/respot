//! The terminal UI.
//!
//! The UI is a stack of pages browsed like lynx: ↑/↓ move, → opens the row
//! under the cursor, ← goes back, Enter plays. The player sits on top.
//!
//! It follows the Elm architecture: [`Model::update`] takes a [`Msg`] and
//! returns the commands to run, each of which answers with another message;
//! [`Model::view`] draws the model as lines of text.

mod cover;
mod library;
mod liked;
mod login;
mod menu;
mod nav;
mod playlist_edit;
mod queue;
mod search;
mod setfilter;
mod setplay;
mod throttle;
mod tracks;
mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::api::{self, ApiError, Client};
use crate::input::TextInput;

pub use cover::CoverMode;
use cover::{CoverImage, Covers};
use library::LibraryData;
use menu::{Menu, TrackRef};
use nav::{Page, PageKind};
use search::SearchState;
use setplay::PlayedList;
use throttle::ShownError;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const TICK_INTERVAL: Duration = Duration::from_millis(250);
const LIST_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How many polls in a row may bring no newly resolved tracks before a list
/// stops polling; a daemon whose cache cannot hold the whole list would
/// otherwise be asked forever.
const LIST_MAX_STALLS: usize = 15;
const SEEK_STEP_MS: i64 = 10_000;
const ERROR_TTL: Duration = Duration::from_secs(6);
/// How long a loaded listing is shown without asking the daemon again, as
/// long as the daemon reuses one: a playlist changed elsewhere, or renewed
/// like Discover Weekly, shows once a page opens it after that.
const LIST_TTL: Duration = Duration::from_secs(5 * 60);

/// Something that happened: a key, an answer of the daemon, a timer.
pub enum Msg {
    /// A key, named as in the help: "a", "enter", "shift+left", "ctrl+r".
    Key(String),
    /// Text pasted into the terminal.
    Paste(String),
    /// The window's size in cells, and a cell's height over its width in
    /// pixels, 0 when the terminal does not report its pixel size.
    Resize {
        width: usize,
        height: usize,
        cell_aspect: f64,
    },
    /// A daemon event from the WebSocket.
    Event(api::Event),
    /// Whether the event WebSocket is connected.
    WsState(bool),

    Status(Result<Option<api::Status>, ApiError>),
    Action(Result<(), String>),
    Tick,
    Poll,
    ListPoll(String),
    List {
        uri: String,
        res: Result<api::ContextTracks, ApiError>,
    },
    Queue(Result<Option<api::Queue>, ApiError>),
    PlayList(Result<(), ApiError>),
    ListUpdated(Result<(), ApiError>),
    Search(search::SearchMsg),
    Login(Result<(bool, Option<api::DeviceAuth>), ApiError>),
    Cover {
        url: String,
        res: Result<CoverImage, String>,
    },
    Playlists(Result<Vec<api::LibraryPlaylist>, ApiError>),
    Albums(Result<Vec<api::LibraryAlbum>, ApiError>),
    Artists(Result<Vec<api::LibraryArtist>, ApiError>),
    Liked {
        uris: Vec<String>,
        res: Result<HashMap<String, bool>, ApiError>,
    },
    Duplicate {
        t: TrackRef,
        playlist_uri: String,
        name: String,
    },
    LibraryWrite(menu::LibraryWriteMsg),
}

/// Work the model asks for; the runtime does it off the UI thread.
pub enum Cmd {
    /// Runs and answers with a message.
    Run(Box<dyn FnOnce() -> Msg + Send>),
    /// Sends the message after a while.
    After(Duration, Box<Msg>),
    /// Ends the program.
    Quit,
}

pub type Cmds = Vec<Cmd>;

/// A command that runs f and sends what it answers.
fn run(f: impl FnOnce() -> Msg + Send + 'static) -> Cmds {
    vec![Cmd::Run(Box::new(f))]
}

fn after(wait: Duration, msg: Msg) -> Cmds {
    vec![Cmd::After(wait, Box::new(msg))]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum InputMode {
    #[default]
    None,
    Play,
    Queue,
    Filter,
    NewPlaylist,
    Search,
}

/// A loaded context track listing.
#[derive(Debug, Clone, Default)]
struct ListState {
    ct: Option<api::ContextTracks>,
    err: Option<ApiError>,
    /// Polls in a row without newly resolved tracks.
    stalls: usize,
    /// Set when a write changed the context: the listing is shown until a
    /// new one is ready, and loaded again before it is shown next.
    stale: bool,
    /// When the daemon last answered with the listing ready.
    at: Option<SystemTime>,
}

/// Configures the UI.
pub struct Options {
    pub cover: CoverMode,
}

/// The root UI model.
pub struct Model {
    client: Arc<Client>,

    status: Option<api::Status>,
    status_at: Instant,
    /// The status shows the last track while the next one loads.
    track_held: bool,
    /// Counts audio keys Spotify refused in a row, see note_playback_error.
    key_refusals: usize,
    loaded: bool,
    reachable: bool,
    conn_err: Option<ApiError>,
    ws_up: bool,

    err: Option<ShownError>,
    err_at: Instant,
    note: String,
    note_at: Instant,

    width: usize,
    height: usize,
    show_help: bool,

    /// The pages browsed into; stack[0] is the start page.
    stack: Vec<Page>,

    /// Context track listings by URI, so going back to a page does not load
    /// it again.
    lists: HashMap<String, ListState>,

    /// The playing track the cursor was last moved to automatically.
    follow_uri: String,
    /// The user moved the cursor on the followed list.
    navigated: bool,

    library: LibraryData,

    menu: Option<Menu>,

    covers: Covers,
    cover_mode: CoverMode,
    /// Hidden with i.
    cover_off: bool,
    /// Cell height over width, 0 when unknown.
    cell_aspect: f64,

    /// Liked state of tracks, asked for the playing track and visible rows.
    liked: Option<HashMap<String, bool>>,
    liked_pending: HashSet<String>,
    liked_at: SystemTime,
    liked_unavailable: bool,

    mode: InputMode,
    input: TextInput,

    /// The play order as the daemon last listed it.
    queue: Option<api::Queue>,
    queue_unavailable: bool,
    /// Where respot queued tracks from, by uri.
    queue_origins: HashMap<String, String>,

    /// The results of the searches made, by query.
    searches: HashMap<String, SearchState>,

    /// A filtered page playing as a list, if any.
    played: Option<PlayedList>,

    /// A playlist just created, for the cursor to land on once the playlists
    /// reload.
    select_playlist: String,

    /// Login state of a daemon without a Spotify session.
    login_known: bool,
    login_ready: bool,
    login_auth: Option<api::DeviceAuth>,
}

impl Model {
    /// Creates the root model.
    pub fn new(client: Client, opts: Options) -> Self {
        let now = Instant::now();
        Self {
            client: Arc::new(client),
            status: None,
            status_at: now,
            track_held: false,
            key_refusals: 0,
            loaded: false,
            reachable: false,
            conn_err: None,
            ws_up: false,
            err: None,
            err_at: now,
            note: String::new(),
            note_at: now,
            width: 0,
            height: 0,
            show_help: false,
            stack: vec![Page {
                kind: PageKind::Home,
                title: "Start".into(),
                ..Page::default()
            }],
            lists: HashMap::new(),
            follow_uri: String::new(),
            navigated: false,
            library: LibraryData::default(),
            menu: None,
            covers: Covers::default(),
            cover_mode: opts.cover.resolve(|name| std::env::var(name).ok()),
            cover_off: false,
            cell_aspect: 0.0,
            liked: None,
            liked_pending: HashSet::new(),
            liked_at: SystemTime::now(),
            liked_unavailable: false,
            mode: InputMode::None,
            input: TextInput::new(),
            queue: None,
            queue_unavailable: false,
            queue_origins: HashMap::new(),
            searches: HashMap::new(),
            played: None,
            select_playlist: String::new(),
            login_known: false,
            login_ready: false,
            login_auth: None,
        }
    }

    /// The commands to start with.
    pub fn init(&mut self) -> Cmds {
        let mut cmds = self.fetch_status();
        cmds.extend(after(TICK_INTERVAL, Msg::Tick));
        cmds.extend(after(POLL_INTERVAL, Msg::Poll));
        cmds.extend(self.fetch_playlists());
        cmds.extend(self.fetch_albums());
        cmds.extend(self.fetch_artists());
        cmds
    }

    fn fetch_status(&self) -> Cmds {
        let c = self.client.clone();
        run(move || Msg::Status(c.status()))
    }

    /// Runs a player command and reports its result.
    fn action(&self, f: impl FnOnce(&Client) -> Result<(), ApiError> + Send + 'static) -> Cmds {
        let c = self.client.clone();
        run(move || Msg::Action(f(&c).map_err(|e| e.to_string())))
    }

    fn set_err(&mut self, err: impl Into<ShownError>) {
        self.err = Some(err.into());
        self.err_at = Instant::now();
    }

    fn set_note(&mut self, note: impl Into<String>) {
        self.note = note.into();
        self.note_at = Instant::now();
    }

    /// Returns the interpolated playback position in milliseconds.
    fn position(&self) -> i64 {
        let Some(st) = &self.status else { return 0 };
        let Some(t) = &st.track else { return 0 };
        let mut pos = t.position;
        if !st.paused && !st.stopped && (!st.buffering || self.track_held) {
            pos += self.status_at.elapsed().as_millis() as i64;
        }
        pos.min(t.duration).max(0)
    }

    /// The playing context, or for a filtered list respot plays the listing
    /// it filters.
    fn context_uri(&self) -> String {
        if let Some(p) = self.playing_list() {
            return p.uri.clone();
        }
        self.status_context_uri().to_string()
    }

    /// The context the daemon reports playing.
    fn status_context_uri(&self) -> &str {
        self.status
            .as_ref()
            .and_then(|st| st.context_uri.as_deref())
            .unwrap_or("")
    }

    fn current_track(&self) -> Option<&Arc<api::Track>> {
        self.status.as_ref().and_then(|st| st.track.as_ref())
    }

    fn current_uri(&self) -> &str {
        self.current_track().map_or("", |t| t.uri.as_str())
    }

    fn username(&self) -> &str {
        self.status.as_ref().map_or("", |st| st.username.as_str())
    }

    /// Takes in what happened and returns the work that follows from it.
    pub fn update(&mut self, msg: Msg) -> Cmds {
        match msg {
            Msg::Resize {
                width,
                height,
                cell_aspect,
            } => {
                self.width = width;
                self.height = height;
                self.input.width = width.min(view::MAX_WIDTH).saturating_sub(40).max(10);
                self.cell_aspect = cell_aspect;
                self.clamp_offset();
                vec![]
            }

            Msg::Tick => {
                if self.err_expired() {
                    self.err = None;
                }
                if !self.note.is_empty() && self.note_at.elapsed() > ERROR_TTL {
                    self.note.clear();
                }
                after(TICK_INTERVAL, Msg::Tick)
            }

            Msg::Poll => {
                let mut cmds = self.fetch_status();
                cmds.extend(after(POLL_INTERVAL, Msg::Poll));
                cmds
            }

            Msg::Event(ev) => {
                match ev.kind.as_str() {
                    "queue" => {
                        let mut cmds = self.fetch_status();
                        cmds.extend(self.fetch_queue());
                        return cmds;
                    }
                    "playback_error" => self.note_playback_error(&ev.data),
                    "metadata" => self.note_track_loaded(),
                    _ => {}
                }
                self.fetch_status()
            }

            Msg::Queue(res) => self.apply_queue(res),
            Msg::PlayList(res) => self.apply_play_list(res),
            Msg::Search(msg) => self.apply_search(msg),
            Msg::ListUpdated(res) => self.apply_list_updated(res),

            Msg::Action(res) => {
                if let Err(e) = res {
                    self.set_err(e);
                }
                self.fetch_status()
            }

            Msg::WsState(up) => {
                self.ws_up = up;
                vec![]
            }

            Msg::Status(res) => {
                self.loaded = true;
                let st = match res {
                    Ok(st) => st,
                    Err(e) => {
                        self.reachable = false;
                        self.conn_err = Some(e);
                        return vec![];
                    }
                };
                let had_session = self.status.is_some();
                self.reachable = true;
                self.conn_err = None;
                let no_session = st.is_none();
                let (st, held) = self.hold_track(st);
                self.status = st;
                self.status_at = Instant::now();
                self.track_held = held;
                self.sync_played();
                if no_session {
                    return self.fetch_login();
                }
                self.login_known = false;
                self.login_auth = None;
                let retry = if had_session {
                    vec![]
                } else {
                    self.retry_failed_library()
                };
                let mut cmds = self.sync_list();
                self.follow_cursor(false);
                cmds.extend(self.fetch_liked());
                cmds.extend(self.fetch_covers());
                cmds.extend(retry);
                cmds.extend(self.sync_queue());
                cmds
            }

            Msg::Login(res) => {
                if let (Ok((ready, auth)), true) = (res, self.status.is_none()) {
                    self.login_known = true;
                    self.login_ready = ready;
                    self.login_auth = auth;
                }
                vec![]
            }

            Msg::Cover { url, res } => {
                self.apply_cover(url, res);
                vec![]
            }

            Msg::List { uri, res } => self.apply_list(uri, res),

            Msg::ListPoll(uri) => {
                if self.watched_lists().contains(&uri) {
                    return self.fetch_list(&uri);
                }
                vec![]
            }

            Msg::Playlists(res) => {
                self.library.apply_playlists(res);
                if !self.select_playlist.is_empty() {
                    let uri = std::mem::take(&mut self.select_playlist);
                    self.cursor_to_playlist(&uri);
                }
                self.clamp_cursor();
                vec![]
            }
            Msg::Albums(res) => {
                self.library.apply_albums(res);
                self.clamp_cursor();
                vec![]
            }
            Msg::Artists(res) => {
                self.library.apply_artists(res);
                self.clamp_cursor();
                vec![]
            }

            Msg::Liked { uris, res } => {
                self.apply_liked(uris, res);
                vec![]
            }

            Msg::Duplicate {
                t,
                playlist_uri,
                name,
            } => {
                self.ask_add_again(t, playlist_uri, name);
                vec![]
            }

            Msg::LibraryWrite(msg) => {
                match msg.err {
                    Some(e) => self.set_err(e),
                    None => {
                        self.set_note(msg.note);
                        if let (false, Some(liked)) =
                            (msg.liked_uri.is_empty(), self.liked.as_mut())
                        {
                            liked.insert(msg.liked_uri, msg.liked);
                        }
                    }
                }
                let mut cmds = vec![];
                if !msg.changed.is_empty() {
                    cmds.extend(self.list_changed(&msg.changed));
                }
                if msg.playlists_changed {
                    cmds.extend(self.fetch_playlists());
                }
                if !msg.created.is_empty() {
                    self.select_playlist = msg.created;
                }
                cmds
            }

            Msg::Paste(text) => {
                if self.mode != InputMode::None {
                    self.input.insert(&text);
                    self.filter_follows_input();
                }
                vec![]
            }

            Msg::Key(key) => {
                if self.mode != InputMode::None {
                    self.update_input(&key)
                } else if self.show_help {
                    self.show_help = false;
                    vec![]
                } else if self.menu.is_some() {
                    self.handle_menu_key(&key)
                } else {
                    self.handle_key(&key)
                }
            }
        }
    }

    /// Handles keys on the pages; menus and inputs have their own.
    fn handle_key(&mut self, key: &str) -> Cmds {
        match key {
            "ctrl+c" | "q" => vec![Cmd::Quit],
            "?" => {
                self.show_help = true;
                vec![]
            }
            " " => self.action(|c| c.play_pause()),
            "n" => self.action(|c| c.next()),
            "p" => self.action(|c| c.prev()),
            "shift+right" => self.action(|c| c.seek(SEEK_STEP_MS, true)),
            "shift+left" => self.action(|c| c.seek(-SEEK_STEP_MS, true)),
            "+" | "=" => self.volume_cmd(1),
            "-" | "_" => self.volume_cmd(-1),
            "s" => {
                let Some(st) = self.status.as_mut() else {
                    return vec![];
                };
                let on = !st.shuffle_context;
                // Show the new mode at once; the status that follows
                // confirms it.
                st.shuffle_context = on;
                self.set_note(if on { "Shuffle on" } else { "Playing in order" });
                self.action(move |c| c.set_shuffle(on))
            }
            "r" => {
                let Some(st) = self.status.as_mut() else {
                    return vec![];
                };
                let (was_track, was_context) = (st.repeat_track, st.repeat_context);
                let note = if was_track {
                    st.repeat_track = false;
                    st.repeat_context = false;
                    "Repeat off"
                } else if was_context {
                    st.repeat_track = true;
                    "Repeat track"
                } else {
                    st.repeat_context = true;
                    "Repeat all"
                };
                self.set_note(note);
                // Advances off → context → track → off.
                self.action(move |c| {
                    if was_track {
                        c.set_repeat_track(false)?;
                        c.set_repeat_context(false)
                    } else if was_context {
                        c.set_repeat_track(true)
                    } else {
                        c.set_repeat_context(true)
                    }
                })
            }
            "f" => self.toggle_liked(),
            "A" => self.open_add_menu(),
            "e" => self.enqueue_selected(),
            "x" => self.remove_selected(),
            "N" => self.start_input(InputMode::NewPlaylist),
            "F" => self.open_set_menu(),
            "S" => self.start_input(InputMode::Search),
            "o" => self.start_input(InputMode::Play),
            "a" => self.start_input(InputMode::Queue),
            "/" => self.start_input(InputMode::Filter),
            "i" => {
                self.cover_off = !self.cover_off;
                self.clamp_offset();
                self.fetch_covers()
            }
            "m" => self.go_home(),
            "c" => self.go_now_playing(),
            "ctrl+r" => self.reload_library(),
            "esc" => {
                let p = self.page_mut();
                if !p.filter.is_empty() {
                    p.filter.clear();
                    p.cursor = 0;
                    p.offset = 0;
                }
                vec![]
            }
            _ => self.handle_page_key(key),
        }
    }

    fn volume_cmd(&self, dir: i64) -> Cmds {
        let steps = match &self.status {
            Some(st) if st.volume_steps > 0 => st.volume_steps,
            _ => 100,
        };
        let delta = dir * (steps / 20).max(1);
        self.action(move |c| c.set_volume(delta, true))
    }

    fn start_input(&mut self, mode: InputMode) -> Cmds {
        self.mode = mode;
        self.input.set_value("");
        self.input.placeholder = "spotify:… or https://open.spotify.com/…".into();
        match mode {
            InputMode::Play => self.input.prompt = "Play URI: ".into(),
            InputMode::Queue => self.input.prompt = "Queue URI: ".into(),
            InputMode::Filter => {
                self.input.prompt = "/".into();
                self.input.placeholder = "filter this page".into();
                let filter = self.page().filter.clone();
                self.input.set_value(&filter);
            }
            InputMode::NewPlaylist => {
                self.input.prompt = "New playlist: ".into();
                self.input.placeholder = "name".into();
            }
            InputMode::Search => {
                self.input.prompt = "Search: ".into();
                self.input.placeholder = "tracks, artists, albums, playlists".into();
            }
            InputMode::None => {}
        }
        vec![]
    }

    fn update_input(&mut self, key: &str) -> Cmds {
        if self.mode == InputMode::Filter {
            return self.update_filter_input(key);
        }
        match key {
            "esc" | "ctrl+c" => {
                self.mode = InputMode::None;
                vec![]
            }
            "enter" => {
                let mode = std::mem::take(&mut self.mode);
                let value = self.input.value();
                match mode {
                    InputMode::NewPlaylist => return self.create_playlist(&value),
                    InputMode::Search => return self.start_search(&value),
                    _ => {}
                }
                let uri = match normalize_uri(&value) {
                    Ok(uri) => uri,
                    Err(e) => {
                        self.set_err(e);
                        return vec![];
                    }
                };
                if mode == InputMode::Play {
                    return self.action(move |c| c.play(&uri, ""));
                }
                self.set_note(format!("Queued: {uri}"));
                self.queue_origins.remove(&uri); // typed in, from nowhere to name
                self.action(move |c| c.add_to_queue(&uri))
            }
            _ => {
                self.input.key(key);
                vec![]
            }
        }
    }

    /// Narrows the current page while the filter is typed. Enter keeps the
    /// filter, esc drops it.
    fn update_filter_input(&mut self, key: &str) -> Cmds {
        match key {
            "esc" | "ctrl+c" => {
                self.mode = InputMode::None;
                let p = self.page_mut();
                p.filter.clear();
                p.cursor = 0;
                p.offset = 0;
                vec![]
            }
            "enter" | "down" | "up" => {
                self.mode = InputMode::None;
                self.fetch_liked()
            }
            _ => {
                self.input.key(key);
                self.filter_follows_input();
                vec![]
            }
        }
    }

    /// Takes the typed filter over to the page.
    fn filter_follows_input(&mut self) {
        if self.mode != InputMode::Filter {
            return;
        }
        let v = self.input.value();
        let p = self.page_mut();
        if v != p.filter {
            p.filter = v;
            p.cursor = 0;
            p.offset = 0;
        }
    }
}

/// Accepts spotify: URIs and open.spotify.com links.
fn normalize_uri(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty URI".into());
    }
    if s.starts_with("spotify:") {
        return Ok(s.to_string());
    }
    let not_spotify = || format!("not a Spotify URI or link: {s}");
    let (_, rest) = s.split_once("://").ok_or_else(not_spotify)?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !host.ends_with("spotify.com") {
        return Err(not_spotify());
    }
    let mut parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if parts.first().is_some_and(|p| p.starts_with("intl-")) {
        parts.remove(0);
    }
    if parts.len() < 2 {
        return Err(format!("cannot parse Spotify link: {s}"));
    }
    Ok(format!("spotify:{}", parts.join(":")))
}

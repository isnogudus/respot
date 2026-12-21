//! What the UI asks its player: the built-in one, or a go-librespot daemon
//! over its HTTP API.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::engine::Engine;

/// What went wrong talking to the daemon.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// The daemon does not serve /context/tracks (older version or
    /// metadata.enabled is false).
    ContextTracksUnavailable,
    /// The daemon does not serve /library/playlists.
    LibraryUnavailable,
    /// The daemon cannot write to Liked Songs or playlists.
    LibraryWriteUnavailable,
    /// The daemon cannot play a list of tracks without a context.
    PlayListUnavailable,
    /// What plays is no list `play_list` started.
    NotPlayingList,
    /// The daemon cannot tell which tracks are liked.
    LikedUnavailable,
    /// The daemon cannot tell whether a playlist holds a track.
    ContainsUnavailable,
    /// A playlist does not hold the track to remove, or the daemon cannot
    /// remove from playlists.
    NotInPlaylist,
    /// A playlist changed since it was listed, so the entry to remove is no
    /// longer where it was.
    PlaylistChanged,
    /// The playlist to remove is not in the user's library, or the daemon
    /// cannot remove playlists.
    NotInLibrary,
    /// The daemon has no active Spotify session.
    NoSession,
    /// The daemon cannot list the play order.
    QueueUnavailable,
    /// The daemon does not search: it is older than search, or
    /// search.enabled is off in its config.
    SearchDisabled,
    /// The search query is empty or too long.
    SearchQuery,
    /// Spotify rate limited the search; retry after this long when known.
    SearchRateLimited(Duration),
    /// Nothing listens at the daemon's address.
    Refused(String),
    /// The daemon did not answer in time.
    Timeout(String),
    /// Any other failure, in words.
    Other(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextTracksUnavailable => f.write_str("context track listing unavailable"),
            Self::LibraryUnavailable => f.write_str("library listing unavailable"),
            Self::LibraryWriteUnavailable => f.write_str("daemon cannot write to the library"),
            Self::PlayListUnavailable => f.write_str("daemon cannot play a list of tracks"),
            Self::NotPlayingList => f.write_str("no list plays"),
            Self::LikedUnavailable => f.write_str("liked state unavailable"),
            Self::ContainsUnavailable => f.write_str("playlist membership unavailable"),
            Self::NotInPlaylist => f.write_str("not in the playlist"),
            Self::PlaylistChanged => f.write_str("the playlist changed"),
            Self::NotInLibrary => f.write_str("not in the library"),
            Self::NoSession => f.write_str("no active Spotify session"),
            Self::QueueUnavailable => f.write_str("the daemon cannot list the queue"),
            Self::SearchDisabled => f.write_str("search is disabled"),
            Self::SearchQuery => f.write_str("the search query is empty or too long"),
            Self::SearchRateLimited(after) if !after.is_zero() => {
                write!(
                    f,
                    "Spotify rate limited the search; try again in {}s",
                    after.as_secs()
                )
            }
            Self::SearchRateLimited(_) => {
                f.write_str("Spotify rate limited the search; try again later")
            }
            Self::Refused(s) | Self::Timeout(s) | Self::Other(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for ApiError {}

/// Reads a JSON null as the type's default: the daemon writes empty lists
/// as null.
fn nullable<'de, D, T>(d: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A track or podcast episode.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Track {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub artist_names: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub artist_uris: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub album_name: String,
    #[serde(deserialize_with = "nullable")]
    pub album_uri: String,
    pub album_cover_url: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub position: i64,
    #[serde(deserialize_with = "nullable")]
    pub duration: i64,
    #[serde(deserialize_with = "nullable")]
    pub release_date: String,
    #[serde(deserialize_with = "nullable")]
    pub codec: String,
    pub bitrate: Option<i64>,
}

/// The player status.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Status {
    #[serde(deserialize_with = "nullable")]
    pub username: String,
    #[serde(deserialize_with = "nullable")]
    pub device_type: String,
    #[serde(deserialize_with = "nullable")]
    pub device_name: String,
    pub context_uri: Option<String>,
    pub context_name: Option<String>,
    pub stopped: bool,
    pub paused: bool,
    pub buffering: bool,
    #[serde(deserialize_with = "nullable")]
    pub volume: i64,
    #[serde(deserialize_with = "nullable")]
    pub volume_steps: i64,
    pub repeat_context: bool,
    pub repeat_track: bool,
    pub shuffle_context: bool,
    pub track: Option<Arc<Track>>,
    pub next_track: Option<Arc<Track>>,
}

/// One entry of a context listing.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContextTrackItem {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    pub track: Option<Arc<Track>>,
}

/// A context's track listing.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ContextTracks {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    pub ready: bool,
    #[serde(deserialize_with = "nullable")]
    pub length: usize,
    #[serde(deserialize_with = "nullable")]
    pub cached: usize,
    #[serde(deserialize_with = "nullable")]
    pub tracks: Vec<ContextTrackItem>,
}

impl ContextTracks {
    /// Reports whether the listing is fully enumerated and resolved.
    pub fn complete(&self) -> bool {
        self.ready && self.cached >= self.length
    }
}

/// A playlist in the user's library.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct LibraryPlaylist {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub owner_username: String,
    #[serde(deserialize_with = "nullable")]
    pub length: usize,
    pub can_edit: bool,
    #[serde(deserialize_with = "nullable")]
    pub folder: Vec<String>,
}

/// An album saved in the user's library.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct LibraryAlbum {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub artist_names: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub year: i64,
}

/// An artist the user follows.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct LibraryArtist {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
}

/// A playlist found by a search.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SearchPlaylist {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub owner_username: String,
}

/// A page of a library listing or of search results. For a search, total is
/// Spotify's estimate, at most 1000.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, bound(deserialize = "T: Deserialize<'de>"))]
pub struct Page<T> {
    #[serde(deserialize_with = "nullable")]
    pub total: usize,
    #[serde(deserialize_with = "nullable")]
    pub items: Vec<T>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self {
            total: 0,
            items: Vec::new(),
        }
    }
}

/// A pairing code the daemon waits on the user to approve.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct DeviceAuth {
    #[serde(deserialize_with = "nullable")]
    pub url: String,
    #[serde(deserialize_with = "nullable")]
    pub code: String,
    pub expires_at: Option<DateTime<Utc>>,
}

/// One entry of the play order.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct QueueEntry {
    #[serde(deserialize_with = "nullable")]
    pub uri: String,
    /// Where the entry comes from: "queue", "context" or "autoplay".
    #[serde(deserialize_with = "nullable")]
    pub provider: String,
    pub track: Option<Arc<Track>>,
}

/// The play order around the current track.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Queue {
    #[serde(rename = "prev_tracks", deserialize_with = "nullable")]
    pub prev: Vec<QueueEntry>,
    #[serde(rename = "track")]
    pub current: Option<QueueEntry>,
    #[serde(rename = "next_tracks", deserialize_with = "nullable")]
    pub next: Vec<QueueEntry>,
}

/// A player event pushed over the /events WebSocket.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Event {
    #[serde(rename = "type", deserialize_with = "nullable")]
    pub kind: String,
    pub data: Value,
}

/// The largest page /library/playlists hands out.
const LIBRARY_PAGE_SIZE: usize = 500;
/// How many URIs one `liked` query may carry.
pub const MAX_LIKED_QUERY: usize = 50;
/// How many tracks `play_list` plays at most.
pub const MAX_PLAY_URIS: usize = 10_000;
/// The most results one search request returns.
pub const MAX_SEARCH_LIMIT: usize = 50;
/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounds a response body; a long listing with its metadata is a few MB.
const MAX_BODY_BYTES: u64 = 64 << 20;

/// An HTTP answer of the daemon.
struct Response {
    status: u16,
    reason: String,
    body: Vec<u8>,
    retry_after: Option<String>,
}

/// Talks to a go-librespot daemon.
pub struct Client {
    base: String,
    http: ureq::Agent,
    /// The built-in player; with it nothing goes over HTTP.
    engine: Option<Arc<Engine>>,
}

type Result<T> = std::result::Result<T, ApiError>;

impl Client {
    /// Creates a client for the daemon at base, e.g. "http://localhost:3678".
    pub fn new(base: &str) -> Self {
        Self::with_timeout(base, REQUEST_TIMEOUT)
    }

    /// Creates a client whose requests may each take this long.
    pub fn with_timeout(base: &str, timeout: Duration) -> Self {
        let http = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_string(),
            http,
            engine: None,
        }
    }

    /// Creates a client that asks the built-in player instead of a daemon.
    pub fn embedded(engine: Arc<Engine>) -> Self {
        Self {
            engine: Some(engine),
            ..Self::new("")
        }
    }

    /// Reports whether the built-in player answers, rather than a daemon.
    pub fn is_embedded(&self) -> bool {
        self.engine.is_some()
    }

    /// Returns the daemon base URL.
    pub fn base(&self) -> &str {
        &self.base
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Response> {
        let url = format!("{}{}", self.base, path);
        let sent = match (method, body) {
            ("GET", _) => self.http.get(&url).call(),
            (_, Some(body)) => self.http.post(&url).send_json(&body),
            (_, None) => self.http.post(&url).send_empty(),
        };
        let mut resp = sent.map_err(|e| transport_error(method, path, e))?;
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|e| transport_error(method, path, e))?;
        Ok(Response {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or_default().to_string(),
            body,
            retry_after,
        })
    }

    fn get(&self, path: &str) -> Result<Response> {
        self.call("GET", path, None)
    }

    fn post(&self, path: &str, body: Option<Value>) -> Result<()> {
        let resp = self.call("POST", path, body)?;
        checked("POST", path, &resp)
    }

    /// Returns the player status, or None when there is no active session.
    pub fn status(&self) -> Result<Option<Status>> {
        if let Some(engine) = &self.engine {
            return engine.status();
        }
        let resp = self.get("/status")?;
        checked("GET", "/status", &resp)?;
        if resp.status == 204 {
            return Ok(None);
        }
        decode("/status", &resp).map(Some)
    }

    /// Reports whether the daemon is logged in and ready to play; it is not
    /// while it is still logging in to Spotify.
    pub fn ready(&self) -> Result<bool> {
        if let Some(engine) = &self.engine {
            return engine.ready();
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Root {
            playback_ready: bool,
        }
        let resp = self.get("/")?;
        checked("GET", "/", &resp)?;
        if resp.status == 204 {
            return Ok(false);
        }
        Ok(decode::<Root>("/", &resp)?.playback_ready)
    }

    /// Returns the pairing code the daemon waits on, or None when it waits
    /// on none.
    pub fn auth_code(&self) -> Result<Option<DeviceAuth>> {
        if let Some(engine) = &self.engine {
            return engine.auth_code();
        }
        let resp = self.get("/auth/code")?;
        if resp.status == 404 || resp.status == 204 {
            return Ok(None); // older daemons lack the endpoint
        }
        checked("GET", "/auth/code", &resp)?;
        decode("/auth/code", &resp).map(Some)
    }

    /// Lists the tracks of a context. It never blocks on the network on the
    /// daemon side; poll until the result is complete.
    pub fn context_tracks(&self, uri: &str) -> Result<ContextTracks> {
        if let Some(engine) = &self.engine {
            return engine.context_tracks(uri);
        }
        let path = format!("/context/tracks?uri={}", query_escape(uri));
        let resp = self.get(&path)?;
        if resp.status == 404 {
            return Err(ApiError::ContextTracksUnavailable);
        }
        checked("GET", &path, &resp)?;
        if resp.status == 204 {
            return Ok(ContextTracks::default());
        }
        decode(&path, &resp)
    }

    /// Lists all playlists in the user's library, in library order.
    pub fn library_playlists(&self) -> Result<Vec<LibraryPlaylist>> {
        if let Some(engine) = &self.engine {
            return engine.library_playlists();
        }
        self.fetch_all_pages("/library/playlists")
    }

    /// Lists the user's saved albums, most recently saved first.
    pub fn library_albums(&self) -> Result<Vec<LibraryAlbum>> {
        if let Some(engine) = &self.engine {
            return engine.library_albums();
        }
        self.fetch_all_pages("/library/albums")
    }

    /// Lists the artists the user follows, most recent first.
    pub fn library_artists(&self) -> Result<Vec<LibraryArtist>> {
        if let Some(engine) = &self.engine {
            return engine.library_artists();
        }
        self.fetch_all_pages("/library/artists")
    }

    /// Reads every page of a library listing.
    fn fetch_all_pages<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut all = Vec::new();
        loop {
            let paged = format!("{path}?offset={}&limit={LIBRARY_PAGE_SIZE}", all.len());
            let resp = self.get(&paged)?;
            match resp.status {
                404 => return Err(ApiError::LibraryUnavailable),
                204 => return Err(ApiError::NoSession),
                _ => checked("GET", &paged, &resp)?,
            }
            let page: Page<T> = decode(&paged, &resp)?;
            let got = page.items.len();
            all.extend(page.items);
            if got == 0 || all.len() >= page.total {
                return Ok(all);
            }
        }
    }

    /// Tells for each of uris whether it is in Liked Songs.
    pub fn liked(&self, uris: &[String]) -> Result<HashMap<String, bool>> {
        if let Some(engine) = &self.engine {
            return engine.liked(uris);
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Item {
            uri: String,
            liked: bool,
        }
        let path = format!("/library/liked?uris={}", query_escape(&uris.join(",")));
        let resp = self.get(&path)?;
        match resp.status {
            404 => return Err(ApiError::LikedUnavailable),
            204 => return Err(ApiError::NoSession),
            _ => checked("GET", &path, &resp)?,
        }
        let states: Page<Item> = decode(&path, &resp)?;
        Ok(states.items.into_iter().map(|s| (s.uri, s.liked)).collect())
    }

    /// Saves uris to, or removes them from, Liked Songs.
    pub fn set_liked(&self, uris: &[String], liked: bool) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.set_liked(uris, liked);
        }
        self.library_write("/library/liked", json!({"uris": uris, "liked": liked}))
    }

    /// Tells for each of uris whether the playlist holds it.
    pub fn playlist_contains(
        &self,
        playlist_uri: &str,
        uris: &[String],
    ) -> Result<HashMap<String, bool>> {
        if let Some(engine) = &self.engine {
            return engine.playlist_contains(playlist_uri, uris);
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Item {
            uri: String,
            contained: bool,
        }
        let path = format!(
            "/library/playlists/contains?playlist_uri={}&uris={}",
            query_escape(playlist_uri),
            query_escape(&uris.join(","))
        );
        let resp = self.get(&path)?;
        match resp.status {
            404 => return Err(ApiError::ContainsUnavailable),
            204 => return Err(ApiError::NoSession),
            _ => checked("GET", &path, &resp)?,
        }
        let states: Page<Item> = decode(&path, &resp)?;
        Ok(states
            .items
            .into_iter()
            .map(|s| (s.uri, s.contained))
            .collect())
    }

    /// Removes the entry of uri at position from a playlist.
    pub fn remove_from_playlist(
        &self,
        playlist_uri: &str,
        uri: &str,
        position: usize,
    ) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.remove_from_playlist(playlist_uri, uri, position);
        }
        let path = "/library/playlists/remove_track";
        let body = json!({"playlist_uri": playlist_uri, "uri": uri, "position": position});
        let resp = self.call("POST", path, Some(body))?;
        match resp.status {
            404 => Err(ApiError::NotInPlaylist),
            409 => Err(ApiError::PlaylistChanged),
            204 => Err(ApiError::NoSession),
            _ => checked("POST", path, &resp),
        }
    }

    /// Creates an empty playlist named name at the top of the user's library
    /// and returns its URI. `LibraryWriteUnavailable` means the daemon cannot
    /// create playlists; `PlaylistChanged` that the playlist was created but
    /// the library kept changing, so it is not in the library.
    pub fn create_playlist(&self, name: &str) -> Result<String> {
        if let Some(engine) = &self.engine {
            return engine.create_playlist(name);
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Created {
            uri: String,
        }
        let path = "/library/playlists/create";
        let resp = self.call("POST", path, Some(json!({"name": name})))?;
        match resp.status {
            404 => return Err(ApiError::LibraryWriteUnavailable),
            409 => return Err(ApiError::PlaylistChanged),
            204 => return Err(ApiError::NoSession),
            _ => checked("POST", path, &resp)?,
        }
        Ok(decode::<Created>(path, &resp)?.uri)
    }

    /// Takes a playlist out of the user's library: it deletes a playlist the
    /// user owns and unfollows anyone else's. Spotify keeps the playlist
    /// itself, for its followers and to be restored.
    pub fn remove_playlist(&self, playlist_uri: &str) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.remove_playlist(playlist_uri);
        }
        let path = "/library/playlists/remove";
        let resp = self.call("POST", path, Some(json!({"playlist_uri": playlist_uri})))?;
        match resp.status {
            404 => Err(ApiError::NotInLibrary),
            409 => Err(ApiError::PlaylistChanged),
            204 => Err(ApiError::NoSession),
            _ => checked("POST", path, &resp),
        }
    }

    /// Appends uris to the end of a playlist.
    pub fn add_to_playlist(&self, playlist_uri: &str, uris: &[String]) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.add_to_playlist(playlist_uri, uris);
        }
        self.library_write(
            "/library/playlists/add_tracks",
            json!({"playlist_uri": playlist_uri, "uris": uris}),
        )
    }

    fn library_write(&self, path: &str, body: Value) -> Result<()> {
        let resp = self.call("POST", path, Some(body))?;
        match resp.status {
            404 => Err(ApiError::LibraryWriteUnavailable),
            204 => Err(ApiError::NoSession),
            _ => checked("POST", path, &resp),
        }
    }

    pub fn play_pause(&self) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.play_pause();
        }
        self.post("/player/playpause", None)
    }

    pub fn next(&self) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.next();
        }
        self.post("/player/next", None)
    }

    pub fn prev(&self) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.prev();
        }
        self.post("/player/prev", None)
    }

    /// Starts playing uri; skip_to optionally selects a track within a
    /// context.
    pub fn play(&self, uri: &str, skip_to: &str) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.play(uri, skip_to);
        }
        let mut body = json!({"uri": uri});
        if !skip_to.is_empty() {
            body["skip_to_uri"] = json!(skip_to);
        }
        self.post("/player/play", Some(body))
    }

    /// Plays tracks in this order as a list of their own, starting at
    /// skip_to when set. `PlayListUnavailable` means the daemon cannot: one
    /// before /player/play took uris answers 400.
    pub fn play_list(&self, uris: &[String], skip_to: &str) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.play_list(uris, skip_to);
        }
        let mut body = json!({"uris": uris});
        if !skip_to.is_empty() {
            body["skip_to_uri"] = json!(skip_to);
        }
        let resp = self.call("POST", "/player/play", Some(body))?;
        if resp.status == 400 {
            return Err(ApiError::PlayListUnavailable);
        }
        checked("POST", "/player/play", &resp)
    }

    /// Replaces the tracks of the list `play_list` started, while it plays:
    /// the playing one keeps playing. `NotPlayingList` means no such list
    /// plays; `PlayListUnavailable` that the daemon cannot update one.
    pub fn update_list(&self, uris: &[String]) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.update_list(uris);
        }
        let path = "/player/update_list";
        let resp = self.call("POST", path, Some(json!({"uris": uris})))?;
        match resp.status {
            409 => Err(ApiError::NotPlayingList),
            404 => Err(ApiError::PlayListUnavailable),
            _ => checked("POST", path, &resp),
        }
    }

    pub fn add_to_queue(&self, uri: &str) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.add_to_queue(uri);
        }
        self.post("/player/add_to_queue", Some(json!({"uri": uri})))
    }

    pub fn seek(&self, pos_ms: i64, relative: bool) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.seek(pos_ms, relative);
        }
        self.post(
            "/player/seek",
            Some(json!({"position": pos_ms, "relative": relative})),
        )
    }

    pub fn set_volume(&self, vol: i64, relative: bool) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.set_volume(vol, relative);
        }
        self.post(
            "/player/volume",
            Some(json!({"volume": vol, "relative": relative})),
        )
    }

    pub fn set_shuffle(&self, on: bool) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.set_shuffle(on);
        }
        self.post(
            "/player/shuffle_context",
            Some(json!({"shuffle_context": on})),
        )
    }

    pub fn set_repeat_context(&self, on: bool) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.set_repeat_context(on);
        }
        self.post(
            "/player/repeat_context",
            Some(json!({"repeat_context": on})),
        )
    }

    pub fn set_repeat_track(&self, on: bool) -> Result<()> {
        if let Some(engine) = &self.engine {
            return engine.set_repeat_track(on);
        }
        self.post("/player/repeat_track", Some(json!({"repeat_track": on})))
    }

    /// Returns the play order, or None when there is no active session.
    pub fn queue(&self) -> Result<Option<Queue>> {
        if let Some(engine) = &self.engine {
            return engine.queue();
        }
        let path = "/player/queue";
        let resp = self.get(path)?;
        match resp.status {
            404 => return Err(ApiError::QueueUnavailable),
            204 => return Ok(None),
            _ => checked("GET", path, &resp)?,
        }
        decode(path, &resp).map(Some)
    }

    /// Finds tracks, most relevant first.
    pub fn search_tracks(&self, q: &str, offset: usize, limit: usize) -> Result<Page<Track>> {
        if let Some(engine) = &self.engine {
            return engine.search_tracks(q, offset, limit);
        }
        self.search("tracks", q, offset, limit)
    }

    /// Finds albums.
    pub fn search_albums(
        &self,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<LibraryAlbum>> {
        if let Some(engine) = &self.engine {
            return engine.search_albums(q, offset, limit);
        }
        self.search("albums", q, offset, limit)
    }

    /// Finds artists.
    pub fn search_artists(
        &self,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<LibraryArtist>> {
        if let Some(engine) = &self.engine {
            return engine.search_artists(q, offset, limit);
        }
        self.search("artists", q, offset, limit)
    }

    /// Finds playlists.
    pub fn search_playlists(
        &self,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<SearchPlaylist>> {
        if let Some(engine) = &self.engine {
            return engine.search_playlists(q, offset, limit);
        }
        self.search("playlists", q, offset, limit)
    }

    fn search<T: DeserializeOwned>(
        &self,
        kind: &str,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<T>> {
        let path = format!(
            "/search/{kind}?limit={limit}&offset={offset}&q={}",
            query_escape(q)
        );
        let resp = self.get(&path)?;
        match resp.status {
            200 => {}
            204 => return Err(ApiError::NoSession),
            404 => return Err(ApiError::SearchDisabled),
            400 => return Err(ApiError::SearchQuery),
            429 => {
                let secs = resp
                    .retry_after
                    .as_deref()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                return Err(ApiError::SearchRateLimited(Duration::from_secs(secs)));
            }
            status => {
                return Err(ApiError::Other(format!(
                    "search {kind}: {status} {}",
                    resp.reason
                )));
            }
        }
        serde_json::from_slice(&resp.body)
            .map_err(|e| ApiError::Other(format!("decode search {kind}: {e}")))
    }

    /// Connects to the daemon's event WebSocket and calls on_event for every
    /// event. It reconnects with a backoff for as long as the process runs
    /// and reports connection changes through on_conn.
    pub fn stream_events(&self, mut on_event: impl FnMut(Event), mut on_conn: impl FnMut(bool)) {
        if let Some(engine) = &self.engine {
            return engine.stream_events(on_event, on_conn);
        }
        let ws_url = format!(
            "ws{}/events",
            self.base.strip_prefix("http").unwrap_or(&self.base)
        );
        let config =
            tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(1 << 20));
        let mut backoff = Duration::from_secs(1);
        loop {
            if let Ok((mut conn, _)) =
                tungstenite::client::connect_with_config(ws_url.as_str(), Some(config), 3)
            {
                backoff = Duration::from_secs(1);
                on_conn(true);
                while let Ok(msg) = conn.read() {
                    let event = match &msg {
                        tungstenite::Message::Text(text) => {
                            serde_json::from_str::<Event>(text).ok()
                        }
                        tungstenite::Message::Binary(data) => {
                            serde_json::from_slice::<Event>(data).ok()
                        }
                        tungstenite::Message::Close(_) => break,
                        _ => None,
                    };
                    if let Some(event) = event {
                        on_event(event);
                    }
                }
                on_conn(false);
            }
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_secs(15));
        }
    }
}

/// Fails for any answer that is no success.
fn checked(method: &str, path: &str, resp: &Response) -> Result<()> {
    if resp.status < 300 {
        return Ok(());
    }
    let shown = &resp.body[..resp.body.len().min(512)];
    let msg = String::from_utf8_lossy(shown);
    Err(ApiError::Other(
        format!(
            "{method} {path}: {} {} {}",
            resp.status,
            resp.reason,
            msg.trim()
        )
        .trim_end()
        .to_string(),
    ))
}

fn decode<T: DeserializeOwned>(path: &str, resp: &Response) -> Result<T> {
    serde_json::from_slice(&resp.body).map_err(|e| ApiError::Other(format!("decode {path}: {e}")))
}

/// Says in which way a request did not get through.
fn transport_error(method: &str, path: &str, err: ureq::Error) -> ApiError {
    let text = format!("{method} {path}: {err}");
    match &err {
        ureq::Error::Timeout(_) => ApiError::Timeout(text),
        ureq::Error::Io(e) => match e.kind() {
            io::ErrorKind::ConnectionRefused => ApiError::Refused(text),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => ApiError::Timeout(text),
            _ => ApiError::Other(text),
        },
        _ => ApiError::Other(text),
    }
}

/// Escapes s for a URL query, a space as "+".
pub fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Downloads url, at most max_bytes of it.
pub fn download(
    url: &str,
    timeout: Duration,
    max_bytes: u64,
) -> std::result::Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent.get(url).call().map_err(|e| e.to_string())?;
    if resp.status().as_u16() != 200 {
        return Err(format!("cover: {}", resp.status()));
    }
    resp.body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_lists_decode_as_empty() {
        let t: Track =
            serde_json::from_str(r#"{"uri":"spotify:track:1","artist_names":null,"bitrate":null}"#)
                .unwrap();
        assert_eq!(t.uri, "spotify:track:1");
        assert!(t.artist_names.is_empty());
        assert_eq!(t.bitrate, None);
    }

    #[test]
    fn query_escape_matches_go() {
        assert_eq!(
            query_escape("spotify:track:1,a b"),
            "spotify%3Atrack%3A1%2Ca+b"
        );
        assert_eq!(query_escape("ä"), "%C3%A4");
    }

    #[test]
    fn rate_limit_names_the_wait() {
        assert_eq!(
            ApiError::SearchRateLimited(Duration::from_secs(7)).to_string(),
            "Spotify rate limited the search; try again in 7s"
        );
        assert_eq!(
            ApiError::SearchRateLimited(Duration::ZERO).to_string(),
            "Spotify rate limited the search; try again later"
        );
    }
}

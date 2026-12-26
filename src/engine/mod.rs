//! The player built into respot: a Spotify Connect device on librespot. It
//! answers what the UI otherwise asks a go-librespot daemon.

mod context;
mod library;
mod login;
mod meta;
pub mod output;
mod search;
mod wire;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use librespot_connect::{
    ConnectConfig, LoadContextOptions, LoadRequest, LoadRequestOptions, Options, PlayingTrack,
    Snapshot, SnapshotTrack, Spirc, TRACKS_CONTEXT_URI,
};
use librespot_core::authentication::Credentials;
use librespot_core::cache::Cache;
use librespot_core::config::{DeviceType, SessionConfig};
use librespot_core::session::Session;
use librespot_core::{SpotifyId, SpotifyUri};
use librespot_metadata::audio::AudioItem;
use librespot_playback::audio_backend;
use librespot_playback::config::{AudioFormat, Bitrate, PlayerConfig};
use librespot_playback::mixer::{self, MixerConfig};
use librespot_playback::player::{Player, PlayerEvent};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::watch;

use crate::api::{ApiError, DeviceAuth, Event, Queue, QueueEntry, Status, Track};

type Result<T> = std::result::Result<T, ApiError>;

/// The volume scale the UI works in.
const VOLUME_STEPS: i64 = 100;
const MAX_VOLUME: i64 = u16::MAX as i64;
/// The volume of a first start, in steps.
const INITIAL_VOLUME: i64 = 60;
/// How much audio is kept on disk.
const AUDIO_CACHE_BYTES: u64 = 1 << 30;
/// How long one request to Spotify may take before the UI gets an error.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long quitting waits for the device to sign off.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// How long after a lost session playback is still taken up again.
const RESUME_WITHIN: Duration = Duration::from_secs(600);
/// How long a step from a parked track waits for its play order.
const PARKED_LOAD_WAIT: Duration = Duration::from_secs(3);
/// How often a session is looked at for whether it still lives.
const SESSION_CHECK: Duration = Duration::from_secs(1);

/// Where the player keeps its things and what it calls itself.
pub struct Config {
    pub device_name: String,
    /// Holds the credentials, the device id and the volume.
    pub config_dir: PathBuf,
    /// Holds downloaded audio.
    pub cache_dir: PathBuf,
    /// Whether a login opens the browser by itself.
    pub open_browser: bool,
}

impl Config {
    /// The places a user's respot keeps its things in.
    pub fn for_user() -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let dir = |var: &str, fallback: PathBuf| {
            std::env::var_os(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or(fallback)
                .join("respot")
        };
        let cache_home = if cfg!(target_os = "macos") {
            home.join("Library/Caches")
        } else {
            home.join(".cache")
        };
        Self {
            device_name: "respot".into(),
            config_dir: dir("XDG_CONFIG_HOME", home.join(".config")),
            cache_dir: dir("XDG_CACHE_HOME", cache_home),
            open_browser: true,
        }
    }
}

/// The built-in player. Its methods block; call them off the UI thread.
pub struct Engine {
    rt: Runtime,
    inner: Arc<Inner>,
}

/// A logged-in session with its Connect device.
#[derive(Clone)]
struct Live {
    session: Session,
    spirc: Arc<Spirc>,
    snapshot: watch::Receiver<Snapshot>,
}

struct Inner {
    cfg: Config,
    live: RwLock<Option<Live>>,
    /// The login the user has to finish in the browser.
    auth: Mutex<Option<DeviceAuth>>,
    /// Why there is no session, when it is not for a pending login.
    problem: Mutex<Option<String>>,
    listeners: Mutex<Vec<std_mpsc::Sender<Event>>>,
    meta: meta::Meta,
    contexts: context::Contexts,
    names: Mutex<HashMap<String, String>>,
    /// What respot itself last started.
    started: Mutex<Started>,
    /// What played when the state was last seen; taken up again when the
    /// session is lost and comes back.
    resume: Mutex<Option<Resume>>,
    /// The paused track of a device Spotify signed off; see parked_after.
    parked: Mutex<Option<Resume>>,
}

/// What a play request of respot's started.
#[derive(Default, Clone, PartialEq, Debug)]
enum Started {
    /// A context Spotify knows, or nothing yet.
    #[default]
    Context,
    /// One track by itself.
    Track(String),
    /// A list of tracks, which update_list may replace.
    List(Vec<String>),
}

/// Playback to take up again after the session was lost.
#[derive(Clone, Debug)]
struct Resume {
    context_uri: String,
    track: String,
    position_ms: i64,
    playing: bool,
    shuffle: bool,
    repeat: bool,
    seen: Instant,
}

impl Resume {
    /// Returns what to take up from a state, if it plays something.
    fn of(snapshot: &Snapshot, position_ms: i64) -> Option<Self> {
        let current = snapshot.current.as_ref()?;
        if !snapshot.active || !(snapshot.playing || snapshot.paused || snapshot.buffering) {
            return None;
        }
        Some(Self {
            context_uri: snapshot.context_uri.clone(),
            track: current.uri.clone(),
            position_ms,
            playing: !snapshot.paused,
            shuffle: snapshot.shuffle,
            repeat: snapshot.repeat_context,
            seen: Instant::now(),
        })
    }

    /// Moves the position it starts at.
    fn seek(&mut self, pos_ms: i64, relative: bool) {
        let base = if relative { self.position_ms } else { 0 };
        self.position_ms = (base + pos_ms).clamp(0, i64::from(u32::MAX));
    }

    /// Whether a new session loads it by itself, `waited` after it was seen.
    fn loads_after(&self, waited: Duration) -> bool {
        waited < RESUME_WITHIN
    }

    /// The state of a device that holds it paused.
    fn paused_snapshot(&self, volume: u16) -> Snapshot {
        Snapshot {
            active: true,
            context_uri: self.context_uri.clone(),
            current: Some(SnapshotTrack {
                uri: self.track.clone(),
                provider: "context".into(),
            }),
            paused: true,
            position_ms: self.position_ms,
            shuffle: self.shuffle,
            repeat_context: self.repeat,
            volume,
            ..Default::default()
        }
    }

    /// Builds the request that starts it again, `waited` after it was seen.
    fn request(&self, started: &Started, waited: Duration) -> LoadRequest {
        // Music that played went on until the session was lost.
        let position = if self.playing {
            self.position_ms + waited.as_millis() as i64
        } else {
            self.position_ms
        };
        let options = LoadRequestOptions {
            start_playing: self.playing,
            seek_to: position.clamp(0, i64::from(u32::MAX)) as u32,
            context_options: Some(LoadContextOptions::Options(Options {
                shuffle: self.shuffle,
                repeat: self.repeat,
                repeat_track: false,
            })),
            playing_track: Some(PlayingTrack::Uri(self.track.clone())),
        };
        if self.context_uri != TRACKS_CONTEXT_URI && !self.context_uri.is_empty() {
            return LoadRequest::from_context_uri(self.context_uri.clone(), options);
        }
        let tracks = match started {
            Started::List(uris) if uris.contains(&self.track) => uris.clone(),
            _ => vec![self.track.clone()],
        };
        LoadRequest::from_tracks(tracks, options)
    }
}

/// Returns the paused track to keep after the state went from `last` to
/// `now`. Spotify signs a device off that stays paused for a while, and
/// librespot then forgets what it held. The user did not end anything, so
/// the track is kept, shown as paused and started again on the next play.
/// A device that plays or holds something again has nothing parked.
fn parked_after(last: &Snapshot, now: &Snapshot, parked: Option<Resume>) -> Option<Resume> {
    if Resume::of(now, 0).is_some() {
        return None;
    }
    if last.paused
        && let Some(mut held) = Resume::of(last, last.position_ms)
    {
        held.playing = false;
        return Some(held);
    }
    parked
}

impl Engine {
    /// Starts the player; it logs in and connects in the background.
    pub fn start(cfg: Config) -> std::io::Result<Arc<Self>> {
        // rustls is built with two crypto providers here, one per dependency
        // that wants its own, and then refuses to pick one by itself. An
        // error only says one is installed already.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("respot-player")
            .enable_all()
            .build()?;
        let inner = Arc::new(Inner {
            cfg,
            live: RwLock::new(None),
            auth: Mutex::new(None),
            problem: Mutex::new(None),
            listeners: Mutex::new(Vec::new()),
            meta: meta::Meta::default(),
            contexts: context::Contexts::default(),
            names: Mutex::new(HashMap::new()),
            started: Mutex::new(Started::default()),
            resume: Mutex::new(None),
            parked: Mutex::new(None),
        });
        rt.spawn(run(inner.clone()));
        Ok(Arc::new(Self { rt, inner }))
    }

    /// Stops playback and takes the device off Spotify Connect.
    pub fn shutdown(&self) {
        let Some(live) = self.inner.live() else {
            return;
        };
        let _ = live.spirc.shutdown();
        let session = live.session.clone();
        self.rt.block_on(async {
            let gone = async {
                while !session.is_invalid() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            let _ = tokio::time::timeout(SHUTDOWN_GRACE, gone).await;
        });
    }

    /// Runs a request against the session, bounded in time.
    fn with_live<T, F>(&self, work: impl FnOnce(Arc<Inner>, Live) -> F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        let work = work(self.inner.clone(), live);
        self.rt.block_on(async {
            tokio::time::timeout(REQUEST_TIMEOUT, work)
                .await
                .unwrap_or_else(|_| Err(ApiError::Timeout("Spotify does not answer".into())))
        })
    }

    // --- session ---

    pub fn status(&self) -> Result<Option<Status>> {
        let Some(live) = self.inner.live() else {
            return match self.inner.problem.lock().unwrap().clone() {
                Some(problem) => Err(ApiError::Other(problem)),
                None => Ok(None),
            };
        };
        Ok(Some(self.inner.status_of(&live)))
    }

    pub fn ready(&self) -> Result<bool> {
        Ok(self.inner.live().is_some())
    }

    pub fn auth_code(&self) -> Result<Option<DeviceAuth>> {
        Ok(self.inner.auth.lock().unwrap().clone())
    }

    /// Hands every event to on_event until the process ends.
    pub fn stream_events(&self, mut on_event: impl FnMut(Event), mut on_conn: impl FnMut(bool)) {
        let rx = self.events();
        on_conn(true);
        while let Ok(event) = rx.recv() {
            on_event(event);
        }
    }

    /// Returns the events from now on.
    pub fn events(&self) -> std_mpsc::Receiver<Event> {
        let (tx, rx) = std_mpsc::channel();
        self.inner.listeners.lock().unwrap().push(tx);
        rx
    }

    // --- playback ---

    pub fn play_pause(&self) -> Result<()> {
        if self.unpark()? {
            return Ok(());
        }
        let live = self.active()?;
        sent(live.spirc.play_pause())
    }

    /// Starts the paused track of a signed-off device again, see
    /// parked_after. It reports whether there was one.
    fn unpark(&self) -> Result<bool> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        if Resume::of(&live.snapshot.borrow(), 0).is_some() {
            return Ok(false);
        }
        let Some(mut parked) = self.inner.parked.lock().unwrap().take() else {
            return Ok(false);
        };
        parked.playing = true;
        let request = parked.request(&self.inner.started.lock().unwrap(), Duration::ZERO);
        self.load(&live, request)?;
        Ok(true)
    }

    /// Loads the parked track without starting it, so that a step to its
    /// neighbours has a play order to walk. Spotify resolves a context after
    /// the load is taken, hence the wait for the neighbours to show up; a
    /// track without any is not waited for longer than PARKED_LOAD_WAIT.
    fn load_parked(&self) -> Result<()> {
        if !self.inner.shows_parked() {
            return Ok(());
        }
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        let Some(parked) = self.inner.parked.lock().unwrap().take() else {
            return Ok(());
        };
        let request = parked.request(&self.inner.started.lock().unwrap(), Duration::ZERO);
        self.load(&live, request)?;
        let mut snapshot = live.snapshot.clone();
        self.rt.block_on(async {
            let loaded = snapshot.wait_for(|now| {
                Resume::of(now, 0).is_some() && !(now.prev.is_empty() && now.next.is_empty())
            });
            let _ = tokio::time::timeout(PARKED_LOAD_WAIT, loaded).await;
        });
        Ok(())
    }

    /// Pauses or goes on; nothing happens when it is so already.
    pub fn set_paused(&self, paused: bool) -> Result<()> {
        if self.inner.shows_parked() {
            // What is parked is paused already.
            return if paused {
                Ok(())
            } else {
                self.unpark().map(|_| ())
            };
        }
        let live = self.active()?;
        sent(if paused {
            live.spirc.pause()
        } else {
            live.spirc.play()
        })
    }

    pub fn next(&self) -> Result<()> {
        self.load_parked()?;
        sent(self.active()?.spirc.next())
    }

    pub fn prev(&self) -> Result<()> {
        self.load_parked()?;
        sent(self.active()?.spirc.prev())
    }

    pub fn play(&self, uri: &str, skip_to: &str) -> Result<()> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        let options = load_options(&live, skip_to);
        // A track by itself is no context Spotify resolves; it plays as a
        // list of one.
        let (request, started) =
            if uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:") {
                (
                    LoadRequest::from_tracks(vec![uri.to_string()], options),
                    Started::Track(uri.to_string()),
                )
            } else {
                (
                    LoadRequest::from_context_uri(uri.to_string(), options),
                    Started::Context,
                )
            };
        self.load(&live, request)?;
        *self.inner.started.lock().unwrap() = started;
        Ok(())
    }

    pub fn play_list(&self, uris: &[String], skip_to: &str) -> Result<()> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        if uris.is_empty() {
            return Err(ApiError::Other("no tracks to play".into()));
        }
        let options = load_options(&live, skip_to);
        self.load(&live, LoadRequest::from_tracks(uris.to_vec(), options))?;
        *self.inner.started.lock().unwrap() = Started::List(uris.to_vec());
        Ok(())
    }

    fn load(&self, live: &Live, request: LoadRequest) -> Result<()> {
        if !live.snapshot.borrow().active {
            sent(live.spirc.activate())?;
        }
        sent(live.spirc.load(request))
    }

    /// Replaces the items of the playing list without interrupting it.
    pub fn update_list(&self, uris: &[String]) -> Result<()> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        if uris.is_empty() {
            return Err(ApiError::Other("no tracks to play".into()));
        }
        let mut started = self.inner.started.lock().unwrap();
        // Another Spotify client may have started something else since.
        let plays_list = {
            let snapshot = live.snapshot.borrow();
            snapshot.active
                && snapshot.current.is_some()
                && snapshot.context_uri == TRACKS_CONTEXT_URI
        };
        if !plays_list || !matches!(*started, Started::List(_)) {
            return Err(ApiError::NotPlayingList);
        }
        sent(live.spirc.update_tracks(uris.to_vec()))?;
        *started = Started::List(uris.to_vec());
        Ok(())
    }

    pub fn add_to_queue(&self, uri: &str) -> Result<()> {
        sent(self.active()?.spirc.add_to_queue(uri.to_string()))
    }

    pub fn seek(&self, pos_ms: i64, relative: bool) -> Result<()> {
        if self.inner.shows_parked() {
            // Nothing is loaded that could seek; the track starts there.
            if let Some(parked) = self.inner.parked.lock().unwrap().as_mut() {
                parked.seek(pos_ms, relative);
            }
            self.inner.emit("state", Value::Null);
            return Ok(());
        }
        let live = self.active()?;
        let base = if relative {
            position_of(&live.snapshot.borrow(), &live.session)
        } else {
            0
        };
        let target = (base + pos_ms).clamp(0, i64::from(u32::MAX));
        sent(live.spirc.set_position_ms(target as u32))
    }

    pub fn set_volume(&self, vol: i64, relative: bool) -> Result<()> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        let base = if relative {
            steps_of(live.snapshot.borrow().volume)
        } else {
            0
        };
        let steps = (base + vol).clamp(0, VOLUME_STEPS);
        sent(live.spirc.set_volume(volume_of(steps)))
    }

    pub fn set_shuffle(&self, on: bool) -> Result<()> {
        sent(self.active()?.spirc.shuffle(on))
    }

    pub fn set_repeat_context(&self, on: bool) -> Result<()> {
        sent(self.active()?.spirc.repeat(on))
    }

    pub fn set_repeat_track(&self, on: bool) -> Result<()> {
        sent(self.active()?.spirc.repeat_track(on))
    }

    pub fn queue(&self) -> Result<Option<Queue>> {
        self.with_live(|inner, live| async move {
            let snapshot = live.snapshot.borrow().clone();
            if !snapshot.active || snapshot.current.is_none() {
                return Ok(None);
            }
            let uris: Vec<String> = snapshot
                .prev
                .iter()
                .chain(&snapshot.current)
                .chain(&snapshot.next)
                .map(|t| t.uri.clone())
                .collect();
            // The order is still worth showing when Spotify withholds the
            // names; the UI then lists the uris.
            let _ = inner.meta.fetch_all(&live.session, &uris).await;
            let entry = |t: &SnapshotTrack| QueueEntry {
                uri: t.uri.clone(),
                provider: t.provider.clone(),
                track: inner.meta.get(&t.uri),
            };
            Ok(Some(Queue {
                prev: snapshot.prev.iter().map(entry).collect(),
                current: snapshot.current.as_ref().map(entry),
                next: snapshot.next.iter().map(entry).collect(),
            }))
        })
    }

    /// Returns the session when this device is the one that plays.
    fn active(&self) -> Result<Live> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        if !live.snapshot.borrow().active {
            return Err(ApiError::Other("nothing plays on this device".into()));
        }
        Ok(live)
    }
}

/// Maps a command that could not be handed to the Connect device.
fn sent(res: std::result::Result<(), librespot_core::Error>) -> Result<()> {
    res.map_err(|e| ApiError::Other(format!("the player is gone: {e}")))
}

/// Starts playing at once, at skip_to when given, and keeps the play modes.
fn load_options(live: &Live, skip_to: &str) -> LoadRequestOptions {
    let snapshot = live.snapshot.borrow();
    LoadRequestOptions {
        start_playing: true,
        seek_to: 0,
        context_options: Some(LoadContextOptions::Options(Options {
            shuffle: snapshot.shuffle,
            repeat: snapshot.repeat_context,
            repeat_track: false,
        })),
        playing_track: (!skip_to.is_empty()).then(|| PlayingTrack::Uri(skip_to.to_string())),
    }
}

/// Returns the context to report for the one that plays. A list of tracks
/// is none: the UI tells by the missing context that the list it started
/// plays.
fn shown_context(uri: &str) -> Option<String> {
    (!uri.is_empty() && uri != TRACKS_CONTEXT_URI).then(|| uri.to_string())
}

fn steps_of(volume: u16) -> i64 {
    (i64::from(volume) * VOLUME_STEPS + MAX_VOLUME / 2) / MAX_VOLUME
}

fn volume_of(steps: i64) -> u16 {
    (steps.clamp(0, VOLUME_STEPS) * MAX_VOLUME / VOLUME_STEPS) as u16
}

/// Returns where playback stands now, in milliseconds.
fn position_of(snapshot: &Snapshot, session: &Session) -> i64 {
    if !snapshot.playing {
        return snapshot.position_ms.max(0);
    }
    // The snapshot's clock is Spotify's: ours plus the session's offset.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
        + 1000 * session.time_delta();
    (snapshot.position_ms + (now - snapshot.timestamp).max(0)).max(0)
}

impl Inner {
    fn live(&self) -> Option<Live> {
        self.live.read().unwrap().clone()
    }

    /// Starts what played when the last session was lost, on the new one.
    /// What was paused long ago, or stopped playing long ago, is not loaded
    /// behind the user's back: it is parked, shown as paused and started
    /// again on the next play.
    fn take_up_again(&self) {
        let Some(mut resume) = self.resume.lock().unwrap().take() else {
            return;
        };
        let waited = resume.seen.elapsed();
        if !resume.loads_after(waited) {
            log::info!("keeping {} paused after the session was lost", resume.track);
            resume.playing = false;
            *self.parked.lock().unwrap() = Some(resume);
            self.emit("state", Value::Null);
            return;
        }
        let Some(live) = self.live() else {
            return;
        };
        log::info!(
            "taking up {} again after the session was lost",
            resume.track
        );
        let request = resume.request(&self.started.lock().unwrap(), waited);
        if let Err(e) = live
            .spirc
            .activate()
            .and_then(|()| live.spirc.load(request))
        {
            log::warn!("playback is not taken up again: {e}");
        }
    }

    fn emit(&self, kind: &str, data: Value) {
        let event = Event {
            kind: kind.to_string(),
            data,
        };
        self.listeners
            .lock()
            .unwrap()
            .retain(|tx| tx.send(event.clone()).is_ok());
    }

    /// Whether the track shown is the parked one of a signed-off device.
    fn shows_parked(&self) -> bool {
        self.live().is_some_and(|live| {
            Resume::of(&live.snapshot.borrow(), 0).is_none()
                && self.parked.lock().unwrap().is_some()
        })
    }

    fn status_of(&self, live: &Live) -> Status {
        let mut snapshot = live.snapshot.borrow().clone();
        if Resume::of(&snapshot, 0).is_none()
            && let Some(parked) = self.parked.lock().unwrap().as_ref()
        {
            snapshot = parked.paused_snapshot(snapshot.volume);
        }
        let position = position_of(&snapshot, &live.session);
        let shown = |entry: Option<&SnapshotTrack>| {
            entry.map(|entry| {
                self.meta.get(&entry.uri).unwrap_or_else(|| {
                    Arc::new(Track {
                        uri: entry.uri.clone(),
                        ..Default::default()
                    })
                })
            })
        };
        let playing = snapshot.active && snapshot.current.is_some();
        let track = shown(snapshot.current.as_ref().filter(|_| playing)).map(|track| {
            let mut track = (*track).clone();
            track.position = if track.duration > 0 {
                position.min(track.duration)
            } else {
                position
            };
            track.codec = "vorbis".into();
            track.bitrate = Some(320);
            Arc::new(track)
        });
        let context_uri = shown_context(&snapshot.context_uri).filter(|_| playing);
        let context_name = context_uri
            .as_ref()
            .and_then(|uri| self.names.lock().unwrap().get(uri).cloned());
        Status {
            username: live.session.username(),
            device_type: "computer".into(),
            device_name: self.cfg.device_name.clone(),
            context_uri,
            context_name,
            stopped: !playing || !(snapshot.playing || snapshot.paused),
            paused: playing && snapshot.paused,
            buffering: playing && snapshot.buffering && !snapshot.paused,
            volume: steps_of(snapshot.volume),
            volume_steps: VOLUME_STEPS,
            repeat_context: snapshot.repeat_context,
            repeat_track: snapshot.repeat_track,
            shuffle_context: snapshot.shuffle,
            track,
            next_track: shown(snapshot.next.first().filter(|_| playing)),
        }
    }
}

/// Keeps a session up for as long as respot runs: logs in, connects, and
/// starts over when the connection is lost.
async fn run(inner: Arc<Inner>) {
    let mut backoff = Duration::from_secs(2);
    loop {
        match connect(&inner).await {
            Ok(device) => {
                backoff = Duration::from_secs(2);
                *inner.problem.lock().unwrap() = None;
                inner.emit("active", Value::Null);
                inner.take_up_again();
                let session = inner.live().map(|live| live.session);
                let lost = tokio::select! {
                    () = device => false,
                    () = lost(session.clone()) => true,
                };
                // The device's loop only looks at the session when something
                // else wakes it, which nothing does while the music is
                // paused: a dead session would stay until the next key.
                if lost && let Some(session) = session {
                    log::warn!("the session is lost, connecting again");
                    session.dealer().close().await;
                }
                *inner.live.write().unwrap() = None;
                inner.emit("inactive", Value::Null);
            }
            Err(problem) => {
                log::warn!("no Spotify session: {problem}");
                *inner.problem.lock().unwrap() = Some(problem);
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// Returns once the session is no longer usable.
async fn lost(session: Option<Session>) {
    let Some(session) = session else {
        return std::future::pending().await;
    };
    while !session.is_invalid() {
        tokio::time::sleep(SESSION_CHECK).await;
    }
}

/// Logs in and brings the Connect device up. It returns the device's event
/// loop, which ends with the session.
async fn connect(inner: &Arc<Inner>) -> std::result::Result<impl Future<Output = ()>, String> {
    let cfg = &inner.cfg;
    let cache = Cache::new(
        Some(cfg.config_dir.clone()),
        Some(cfg.config_dir.clone()),
        Some(cfg.cache_dir.join("files")),
        Some(AUDIO_CACHE_BYTES),
    )
    .map_err(|e| format!("cannot use {}: {e}", cfg.config_dir.display()))?;

    let session_config = SessionConfig {
        device_id: device_id(&cfg.config_dir),
        ..Default::default()
    };

    let cached = cache.credentials();
    let from_cache = cached.is_some();
    let credentials = match cached {
        Some(credentials) => credentials,
        None => log_in(inner, &session_config.client_id).await?,
    };

    let session = Session::new(session_config, Some(cache.clone()));
    let mixer = mixer::find(None).ok_or("no volume control")?(MixerConfig::default())
        .map_err(|e| format!("volume control: {e}"))?;
    let backend = audio_backend::find(None).ok_or("no audio output")?;
    let player_config = PlayerConfig {
        bitrate: Bitrate::Bitrate320,
        ..Default::default()
    };
    let output_inner = inner.clone();
    let player = Player::new(
        player_config,
        session.clone(),
        mixer.get_soft_volume(),
        move || {
            Box::new(output::Output::new(
                move || backend(None, AudioFormat::default()),
                move |why: &str| {
                    log::error!("no audio output: {why}");
                    output_inner.emit(
                        "playback_error",
                        json!({ "kind": "output", "stage": "play", "message": why }),
                    );
                },
            ))
        },
    );
    let connect_config = ConnectConfig {
        name: cfg.device_name.clone(),
        device_type: DeviceType::Computer,
        initial_volume: cache.volume().unwrap_or_else(|| volume_of(INITIAL_VOLUME)),
        volume_steps: VOLUME_STEPS as u16,
        ..Default::default()
    };

    let mut player_events = player.get_player_event_channel();
    let (spirc, device) =
        match Spirc::new(connect_config, session.clone(), credentials, player, mixer).await {
            Ok(up) => up,
            Err(e) => {
                // Stored credentials Spotify no longer takes would fail forever;
                // without them the next attempt asks the user to log in again.
                if from_cache && e.kind == librespot_core::error::ErrorKind::PermissionDenied {
                    let _ = std::fs::remove_file(cfg.config_dir.join("credentials.json"));
                }
                return Err(format!("connecting to Spotify: {e}"));
            }
        };

    let snapshot = spirc.snapshot();
    *inner.live.write().unwrap() = Some(Live {
        session: session.clone(),
        spirc: Arc::new(spirc),
        snapshot: snapshot.clone(),
    });

    // Volume changes are kept for the next start, playback trouble is shown.
    let events_inner = inner.clone();
    let events_session = session.clone();
    tokio::spawn(async move {
        while let Some(event) = player_events.recv().await {
            match event {
                PlayerEvent::VolumeChanged { volume } => cache.save_volume(volume),
                PlayerEvent::Unavailable { track_id, .. } => {
                    tokio::spawn(report_unavailable(
                        events_inner.clone(),
                        events_session.clone(),
                        track_id,
                    ));
                }
                PlayerEvent::Playing { .. } => events_inner.emit("metadata", Value::Null),
                _ => {}
            }
        }
    });
    tokio::spawn(watch_state(inner.clone(), session, snapshot));

    Ok(device)
}

/// Why a track did not load.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum LoadFailure {
    /// Spotify does not offer the track to this account.
    NotOffered,
    /// Spotify refused the key to the audio, as it does for every track
    /// while it throttles the account.
    KeyRefused,
    /// The connection the key is asked on has gone silent.
    KeyUnanswered,
    /// Something that may work the next time.
    Other,
}

impl LoadFailure {
    /// The playback_error the UI is told, in the words of go-librespot: it
    /// counts refused keys by the kind and by "aes key" in the message.
    fn event(self, uri: &str) -> Value {
        let (kind, message) = match self {
            Self::NotOffered => ("restricted", "Spotify does not offer the track here"),
            Self::KeyRefused => ("restricted", "Spotify refused the aes key of the track"),
            Self::KeyUnanswered => ("load", "Spotify does not answer, connecting again"),
            Self::Other => ("load", "the track could not be loaded"),
        };
        json!({ "uri": uri, "kind": kind, "stage": "load", "message": message })
    }

    /// Tells a failed key request apart: the player gives up on a key
    /// without saying why.
    fn of_key(answer: &std::result::Result<(), librespot_core::Error>) -> Self {
        use librespot_core::error::ErrorKind;
        match answer {
            Ok(()) => Self::Other,
            Err(e) if e.kind == ErrorKind::Aborted => Self::KeyUnanswered,
            Err(_) => Self::KeyRefused,
        }
    }
}

/// Finds out why the player could not load a track and tells the UI. A key
/// request nobody answers means the connection is dead long before its
/// keep-alive notices, so the session is dropped; a new one takes playback
/// up again.
async fn report_unavailable(inner: Arc<Inner>, session: Session, track: SpotifyUri) {
    let uri = track.to_uri().unwrap_or_default();
    let failure = match AudioItem::get_file(&session, track.clone()).await {
        Err(_) => LoadFailure::Other,
        Ok(item) if item.availability.is_err() || item.files.is_empty() => LoadFailure::NotOffered,
        Ok(item) => {
            let id = match &track {
                SpotifyUri::Track { id } | SpotifyUri::Episode { id } => Some(*id),
                _ => None,
            };
            match (id, item.files.values().next()) {
                (Some(id), Some(file)) => {
                    let answer = ask_key(&session, id, *file).await;
                    LoadFailure::of_key(&answer)
                }
                _ => LoadFailure::Other,
            }
        }
    };
    log::warn!("{uri} did not load: {failure:?}");
    inner.emit("playback_error", failure.event(&uri));
    if failure == LoadFailure::KeyUnanswered && !session.is_invalid() {
        session.shutdown();
    }
}

async fn ask_key(
    session: &Session,
    track: SpotifyId,
    file: librespot_core::FileId,
) -> std::result::Result<(), librespot_core::Error> {
    session.audio_key().request(track, file).await.map(|_| ())
}

/// Tells the UI about every change of the playback state, once the tracks
/// around the playing one have names.
async fn watch_state(inner: Arc<Inner>, session: Session, mut snapshot: watch::Receiver<Snapshot>) {
    let mut last = Snapshot::default();
    while snapshot.changed().await.is_ok() {
        let now = snapshot.borrow_and_update().clone();
        // A session that is lost signs its device off, which is not the end
        // of what played.
        if !session.is_invalid() {
            *inner.resume.lock().unwrap() = Resume::of(&now, position_of(&now, &session));
            let mut parked = inner.parked.lock().unwrap();
            *parked = parked_after(&last, &now, parked.take());
        }
        let uris: Vec<String> = now
            .current
            .iter()
            .chain(now.next.first())
            .map(|t| t.uri.clone())
            .collect();
        if let Err(e) = inner.meta.fetch_all(&session, &uris).await {
            log::warn!("{e}");
        }
        if !now.context_uri.is_empty()
            && now.context_uri != TRACKS_CONTEXT_URI
            && now.context_uri != last.context_uri
        {
            let inner = inner.clone();
            let session = session.clone();
            let uri = now.context_uri.clone();
            tokio::spawn(async move { context::learn_name(&inner, &session, &uri).await });
        }
        let order_changed =
            now.current != last.current || now.prev != last.prev || now.next != last.next;
        inner.emit(if order_changed { "queue" } else { "state" }, Value::Null);
        last = now;
    }
}

/// Has the user log in in the browser.
async fn log_in(inner: &Arc<Inner>, client_id: &str) -> std::result::Result<Credentials, String> {
    let pending = login::begin(client_id)?;
    *inner.auth.lock().unwrap() = Some(pending.auth.clone());
    if inner.cfg.open_browser {
        let _ = open::that_detached(&pending.auth.url);
    }
    let token = tokio::task::spawn_blocking(move || pending.finish())
        .await
        .map_err(|e| e.to_string())
        .and_then(|token| token);
    *inner.auth.lock().unwrap() = None;
    Ok(Credentials::with_access_token(token?))
}

/// Returns the id this device keeps across starts.
fn device_id(config_dir: &std::path::Path) -> String {
    let path = config_dir.join("device_id");
    if let Ok(id) = std::fs::read_to_string(&path) {
        let id = id.trim();
        if id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return id.to_string();
        }
    }
    let mut bytes = [0u8; 20];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut bytes);
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let _ = std::fs::write(&path, &id);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_of_tracks_is_reported_without_a_context() {
        assert_eq!(shown_context(TRACKS_CONTEXT_URI), None);
        assert_eq!(shown_context(""), None);
        assert_eq!(
            shown_context("spotify:album:a").as_deref(),
            Some("spotify:album:a")
        );
    }

    #[test]
    fn volume_steps_round_trip() {
        for steps in 0..=VOLUME_STEPS {
            assert_eq!(steps_of(volume_of(steps)), steps);
        }
        assert_eq!(volume_of(VOLUME_STEPS), u16::MAX);
        assert_eq!(volume_of(-3), 0);
    }

    fn snapshot(context: &str, track: &str) -> Snapshot {
        Snapshot {
            active: true,
            context_uri: context.into(),
            current: Some(SnapshotTrack {
                uri: track.into(),
                provider: "context".into(),
            }),
            playing: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_new_session_only_loads_what_it_lost_a_moment_ago() {
        let state = snapshot("spotify:album:a", "spotify:track:t");
        let resume = Resume::of(&state, 0).expect("it played");
        assert!(resume.loads_after(Duration::from_secs(30)));
        assert!(!resume.loads_after(RESUME_WITHIN), "that is parked");
    }

    #[test]
    fn a_parked_track_seeks_by_moving_where_it_starts() {
        let state = snapshot("spotify:album:a", "spotify:track:t");
        let mut parked = Resume::of(&state, 60_000).expect("it played");
        parked.seek(-15_000, true);
        assert_eq!(parked.position_ms, 45_000);
        parked.seek(-90_000, true);
        assert_eq!(parked.position_ms, 0, "not before the start");
        parked.seek(30_000, false);
        assert_eq!(parked.position_ms, 30_000);
    }

    #[test]
    fn nothing_is_taken_up_that_did_not_play() {
        let mut state = snapshot("spotify:album:a", "spotify:track:t");
        assert!(Resume::of(&state, 0).is_some());
        state.playing = false;
        assert!(Resume::of(&state, 0).is_none(), "stopped");
        state.paused = true;
        assert!(
            !Resume::of(&state, 0).unwrap().playing,
            "paused stays paused"
        );
        state.active = false;
        assert!(Resume::of(&state, 0).is_none(), "another device plays");
    }

    #[test]
    fn a_paused_track_is_kept_when_the_device_is_signed_off() {
        let mut paused = snapshot("spotify:album:a", "spotify:track:t");
        paused.playing = false;
        paused.paused = true;
        paused.position_ms = 42_000;
        // librespot stops, then forgets everything.
        let mut stopped = paused.clone();
        stopped.paused = false;
        let gone = Snapshot::default();

        let parked = parked_after(&paused, &stopped, None).expect("parked");
        assert_eq!(
            (parked.track.as_str(), parked.position_ms),
            ("spotify:track:t", 42_000)
        );
        let parked = parked_after(&stopped, &gone, Some(parked)).expect("still parked");

        // It is shown as paused, and play starts it where it stood.
        let shown = parked.paused_snapshot(7);
        assert!(shown.active && shown.paused && !shown.playing);
        assert_eq!(shown.position_ms, 42_000);
        let mut again = parked.clone();
        again.playing = true;
        let debug = format!("{:?}", again.request(&Started::Context, Duration::ZERO));
        assert!(
            debug.contains("spotify:album:a") && debug.contains("42000"),
            "{debug}"
        );

        // Anything that plays again ends it.
        let playing = snapshot("spotify:album:b", "spotify:track:u");
        assert!(parked_after(&gone, &playing, Some(parked)).is_none());
    }

    #[test]
    fn a_track_that_played_is_not_kept_when_another_device_takes_over() {
        let playing = snapshot("spotify:album:a", "spotify:track:t");
        assert!(parked_after(&playing, &Snapshot::default(), None).is_none());
    }

    #[test]
    fn a_context_is_taken_up_where_it_stood() {
        let resume = Resume::of(&snapshot("spotify:album:a", "spotify:track:t"), 5_000).unwrap();
        let request = resume.request(&Started::Context, Duration::from_secs(3));
        let debug = format!("{request:?}");
        assert!(debug.contains("spotify:album:a"), "{debug}");
        assert!(debug.contains("spotify:track:t"), "{debug}");
        assert!(debug.contains("8000"), "{debug}");
    }

    #[test]
    fn a_list_is_taken_up_with_all_its_tracks() {
        let list = vec!["spotify:track:s".to_string(), "spotify:track:t".to_string()];
        let resume = Resume::of(&snapshot(TRACKS_CONTEXT_URI, "spotify:track:t"), 0).unwrap();
        let debug = format!("{:?}", resume.request(&Started::List(list), Duration::ZERO));
        assert!(debug.contains("spotify:track:s"), "{debug}");
        // A list that lacks the track is not the one that played.
        let other = Started::List(vec!["spotify:track:x".to_string()]);
        let debug = format!("{:?}", resume.request(&other, Duration::ZERO));
        assert!(!debug.contains("spotify:track:x"), "{debug}");
    }

    #[test]
    fn a_refused_key_is_told_as_go_librespot_tells_it() {
        use librespot_core::Error;
        let refused = LoadFailure::of_key(&Err(Error::unavailable("no key")));
        assert_eq!(refused, LoadFailure::KeyRefused);
        let event = refused.event("spotify:track:t");
        assert_eq!(event["kind"], "restricted");
        assert!(event["message"].as_str().unwrap().contains("aes key"));
        let silent = LoadFailure::of_key(&Err(Error::aborted("timeout")));
        assert_eq!(silent, LoadFailure::KeyUnanswered);
        assert_eq!(LoadFailure::of_key(&Ok(())), LoadFailure::Other);
        assert_eq!(LoadFailure::NotOffered.event("u")["kind"], "restricted");
        assert!(
            !LoadFailure::NotOffered.event("u")["message"]
                .as_str()
                .unwrap()
                .contains("aes key")
        );
    }

    #[test]
    fn the_device_id_is_kept() {
        let dir = std::env::temp_dir().join(format!("respot-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = device_id(&dir);
        assert_eq!(first.len(), 40);
        assert_eq!(device_id(&dir), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

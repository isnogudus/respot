//! The system's media controls for the built-in player: on macOS the media
//! keys, headphone buttons and the Now Playing widget. Elsewhere there are
//! none.

use std::sync::Arc;

use crate::api::Status;
use crate::engine::Engine;

/// Runs the UI with the media controls beside it and returns what it
/// returned.
#[cfg(not(target_os = "macos"))]
pub fn run<T: Send + 'static>(_engine: Arc<Engine>, ui: impl FnOnce() -> T + Send + 'static) -> T {
    ui()
}

/// Runs the UI with the media controls beside it and returns what it
/// returned. macOS delivers the controls' commands through the main thread's
/// event loop, so the caller's thread, which has to be the main one, runs
/// that loop and the UI gets a thread of its own.
#[cfg(target_os = "macos")]
pub fn run<T: Send + 'static>(engine: Arc<Engine>, ui: impl FnOnce() -> T + Send + 'static) -> T {
    let ui = match std::thread::Builder::new()
        .name("respot-ui".into())
        .spawn(ui)
    {
        Ok(ui) => ui,
        Err(e) => panic!("cannot start the UI thread: {e}"),
    };
    macos::serve(engine, || ui.is_finished());
    match ui.join() {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// What the widget is to show.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct NowPlaying {
    state: State,
    uri: String,
    title: String,
    artist: String,
    album: String,
    cover: Option<String>,
    duration_ms: i64,
    position_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum State {
    /// Nothing is shown: at the end of a context the last track is still
    /// loaded, and the widget would keep it with live controls.
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl NowPlaying {
    fn of(status: Option<&Status>) -> Self {
        let Some((status, track)) = status
            .filter(|s| !s.stopped)
            .and_then(|s| s.track.as_ref().map(|t| (s, t)))
        else {
            return Self::default();
        };
        Self {
            state: if status.paused {
                State::Paused
            } else {
                State::Playing
            },
            uri: track.uri.clone(),
            title: track.name.clone(),
            artist: track.artist_names.join(", "),
            album: track.album_name.clone(),
            cover: track.album_cover_url.clone(),
            duration_ms: track.duration,
            position_ms: track.position,
        }
    }

    /// Whether the texts and the cover are the ones `other` shows.
    fn same_track(&self, other: &Self) -> bool {
        self.uri == other.uri
            && self.title == other.title
            && self.artist == other.artist
            && self.album == other.album
            && self.cover == other.cover
            && self.duration_ms == other.duration_ms
    }
}

/// What a control asks of the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Command {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    /// To a position, in milliseconds.
    SeekTo(i64),
    /// By so many milliseconds.
    SeekBy(i64),
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Command {
    /// Carries the command out. A control pressed while nothing can obey it
    /// is not worth telling anyone.
    fn run(self, engine: &Engine) {
        let result = match self {
            Self::Toggle => engine.play_pause(),
            Self::Play => engine.set_paused(false),
            Self::Pause => engine.set_paused(true),
            Self::Next => engine.next(),
            Self::Previous => engine.prev(),
            Self::SeekTo(ms) => engine.seek(ms, false),
            Self::SeekBy(ms) => engine.seek(ms, true),
        };
        if let Err(e) = result {
            log::debug!("media control {self:?}: {e}");
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // the objc macros ask for cfgs of their own
mod macos {
    use std::sync::Arc;
    use std::time::Duration;

    use objc::runtime::{BOOL, Object, YES};
    use objc::{class, msg_send, sel, sel_impl};
    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig, SeekDirection,
    };

    use super::{Command, NowPlaying, State};
    use crate::engine::Engine;

    /// How far the keys that seek without saying how far go.
    const SEEK_STEP_MS: i64 = 10_000;
    /// How long the event loop waits before it looks whether the UI is done.
    const POLL_SECONDS: f64 = 0.1;
    /// NSApplicationActivationPolicyProhibited: no Dock icon, no menu bar.
    const POLICY_PROHIBITED: isize = 2;

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {
        static NSDefaultRunLoopMode: *mut Object;
    }

    pub(super) fn command(event: MediaControlEvent) -> Option<Command> {
        let signed = |direction: SeekDirection, ms: i64| match direction {
            SeekDirection::Forward => ms,
            SeekDirection::Backward => -ms,
        };
        Some(match event {
            MediaControlEvent::Toggle => Command::Toggle,
            MediaControlEvent::Play => Command::Play,
            MediaControlEvent::Pause | MediaControlEvent::Stop => Command::Pause,
            MediaControlEvent::Next => Command::Next,
            MediaControlEvent::Previous => Command::Previous,
            MediaControlEvent::SetPosition(MediaPosition(at)) => {
                Command::SeekTo(at.as_millis() as i64)
            }
            MediaControlEvent::Seek(direction) => Command::SeekBy(signed(direction, SEEK_STEP_MS)),
            MediaControlEvent::SeekBy(direction, by) => {
                Command::SeekBy(signed(direction, by.as_millis() as i64))
            }
            _ => return None,
        })
    }

    /// Serves the media controls on the calling thread, which has to be the
    /// main one, until `done`.
    pub(super) fn serve(engine: Arc<Engine>, done: impl Fn() -> bool) {
        let config = PlatformConfig {
            display_name: "respot",
            dbus_name: "respot",
            hwnd: None,
        };
        let mut controls = match MediaControls::new(config) {
            Ok(controls) => controls,
            Err(e) => {
                log::warn!("no media controls: {e:?}");
                wait(done);
                return;
            }
        };
        let commands = engine.clone();
        if let Err(e) = controls.attach(move |event| {
            if let Some(command) = command(event) {
                command.run(&commands);
            }
        }) {
            log::warn!("no media keys: {e:?}");
        }

        let events = engine.events();
        let shown = std::thread::Builder::new()
            .name("respot-media".into())
            .spawn(move || {
                let mut last = NowPlaying::default();
                while events.recv().is_ok() {
                    // Events come in bursts; the state after the last one is
                    // the one to show.
                    while events.try_recv().is_ok() {}
                    let status = engine.status().ok().flatten();
                    let now = NowPlaying::of(status.as_ref());
                    show(&mut controls, &last, &now);
                    last = now;
                }
            });
        if let Err(e) = shown {
            log::warn!("no Now Playing: {e}");
        }

        // SAFETY: plain AppKit calls on the main thread, as AppKit wants.
        unsafe { pump(done) }
    }

    fn show(controls: &mut MediaControls, last: &NowPlaying, now: &NowPlaying) {
        if now == last {
            return;
        }
        if now.state != State::Stopped && !now.same_track(last) {
            let _ = controls.set_metadata(MediaMetadata {
                title: Some(&now.title),
                artist: Some(&now.artist),
                album: Some(&now.album),
                cover_url: now.cover.as_deref(),
                duration: Some(Duration::from_millis(now.duration_ms.max(0) as u64)),
            });
        }
        let progress = Some(MediaPosition(Duration::from_millis(
            now.position_ms.max(0) as u64
        )));
        let _ = controls.set_playback(match now.state {
            State::Stopped => MediaPlayback::Stopped,
            State::Playing => MediaPlayback::Playing { progress },
            State::Paused => MediaPlayback::Paused { progress },
        });
    }

    fn wait(done: impl Fn() -> bool) {
        while !done() {
            std::thread::sleep(Duration::from_secs_f64(POLL_SECONDS));
        }
    }

    /// Runs the application's event loop like -[NSApplication run], but
    /// looking at `done` between events.
    unsafe fn pump(done: impl Fn() -> bool) {
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let _: BOOL = msg_send![app, setActivationPolicy: POLICY_PROHIBITED];
            let _: () = msg_send![app, finishLaunching];
            while !done() {
                let pool: *mut Object = msg_send![class!(NSAutoreleasePool), new];
                let until: *mut Object =
                    msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: POLL_SECONDS];
                let event: *mut Object = msg_send![app,
                    nextEventMatchingMask: u64::MAX
                    untilDate: until
                    inMode: NSDefaultRunLoopMode
                    dequeue: YES];
                if !event.is_null() {
                    let _: () = msg_send![app, sendEvent: event];
                }
                let _: () = msg_send![pool, drain];
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn controls_map_to_commands() {
            assert_eq!(command(MediaControlEvent::Toggle), Some(Command::Toggle));
            assert_eq!(command(MediaControlEvent::Stop), Some(Command::Pause));
            assert_eq!(
                command(MediaControlEvent::SetPosition(MediaPosition(
                    Duration::from_secs(90)
                ))),
                Some(Command::SeekTo(90_000))
            );
            assert_eq!(
                command(MediaControlEvent::Seek(SeekDirection::Backward)),
                Some(Command::SeekBy(-SEEK_STEP_MS))
            );
            assert_eq!(
                command(MediaControlEvent::SeekBy(
                    SeekDirection::Forward,
                    Duration::from_secs(5)
                )),
                Some(Command::SeekBy(5_000))
            );
            assert_eq!(command(MediaControlEvent::Raise), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Track;

    fn status(paused: bool, stopped: bool) -> Status {
        Status {
            paused,
            stopped,
            track: Some(Arc::new(Track {
                uri: "spotify:track:t".into(),
                name: "Song".into(),
                artist_names: vec!["One".into(), "Two".into()],
                album_name: "Album".into(),
                album_cover_url: Some("https://i.scdn.co/image/c".into()),
                duration: 200_000,
                position: 30_000,
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    #[test]
    fn the_playing_track_is_shown() {
        let now = NowPlaying::of(Some(&status(false, false)));
        assert_eq!(now.state, State::Playing);
        assert_eq!(now.title, "Song");
        assert_eq!(now.artist, "One, Two");
        assert_eq!(now.album, "Album");
        assert_eq!(now.duration_ms, 200_000);
        assert_eq!(now.position_ms, 30_000);
        assert_eq!(
            NowPlaying::of(Some(&status(true, false))).state,
            State::Paused
        );
    }

    #[test]
    fn nothing_is_shown_once_playback_stopped() {
        // The last track is still loaded at the end of a context.
        assert_eq!(
            NowPlaying::of(Some(&status(false, true))),
            NowPlaying::default()
        );
        assert_eq!(NowPlaying::of(None), NowPlaying::default());
    }

    #[test]
    fn a_new_position_is_not_a_new_track() {
        let a = NowPlaying::of(Some(&status(false, false)));
        let mut b = a.clone();
        b.position_ms = 60_000;
        b.state = State::Paused;
        assert!(a.same_track(&b));
        assert_ne!(a, b);
    }
}

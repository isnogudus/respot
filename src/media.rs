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
        };
        if let Err(e) = result {
            log::debug!("media control {self:?}: {e}");
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask, NSImage};
    use objc2_foundation::{
        NSData, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSSize, NSString,
    };
    use objc2_media_player::{
        MPChangePlaybackPositionCommandEvent, MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle,
        MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
        MPMediaItemPropertyTitle, MPNowPlayingInfoCenter,
        MPNowPlayingInfoPropertyElapsedPlaybackTime, MPNowPlayingInfoPropertyPlaybackRate,
        MPNowPlayingPlaybackState, MPRemoteCommand, MPRemoteCommandCenter, MPRemoteCommandEvent,
        MPRemoteCommandHandlerStatus,
    };

    use super::{Command, NowPlaying, State};
    use crate::engine::Engine;

    /// How long the event loop waits for an event before it looks at what
    /// there is to show and whether the UI is done.
    const POLL_SECONDS: f64 = 0.1;
    /// How long a cover may take to arrive.
    const COVER_TIMEOUT: Duration = Duration::from_secs(10);

    /// What the thread that follows the player hands to the main thread,
    /// which alone talks to the system.
    enum Update {
        Show(NowPlaying),
        /// The image at a cover's address.
        Cover(String, Vec<u8>),
    }

    /// Serves the media controls on the calling thread, which has to be the
    /// main one, until `done`.
    pub(super) fn serve(engine: Arc<Engine>, done: impl Fn() -> bool) {
        let Some(main) = MainThreadMarker::new() else {
            log::warn!("no media controls: not on the main thread");
            while !done() {
                std::thread::sleep(Duration::from_secs_f64(POLL_SECONDS));
            }
            return;
        };
        let (updates, shown) = channel();
        let events = engine.clone();
        let follower = std::thread::Builder::new()
            .name("respot-media".into())
            .spawn(move || follow(&events, &updates));
        if let Err(e) = follower {
            log::warn!("no Now Playing: {e}");
        }

        add_commands(&engine);
        let mut widget = Widget::new();

        let app = NSApplication::sharedApplication(main);
        // A background agent: no Dock icon, no menu bar.
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        app.finishLaunching();
        // Like -[NSApplication run], but looking at the updates and at
        // `done` between events.
        while !done() {
            autoreleasepool(|_| {
                let until = NSDate::dateWithTimeIntervalSinceNow(POLL_SECONDS);
                // SAFETY: the mode is a constant of Foundation's.
                let mode = unsafe { NSDefaultRunLoopMode };
                let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&until),
                    mode,
                    true,
                );
                if let Some(event) = event {
                    app.sendEvent(&event);
                }
                widget.take(&shown);
            });
        }
        widget.clear();
    }

    /// Tells the main thread what plays, whenever the player says something
    /// changed, and fetches the covers.
    fn follow(engine: &Engine, updates: &Sender<Update>) {
        let events = engine.events();
        let mut last = NowPlaying::default();
        // The cover the widget has.
        let mut cover: Option<String> = None;
        while events.recv().is_ok() {
            // Events come in bursts; the state after the last one is the one
            // to show.
            while events.try_recv().is_ok() {}
            let now = NowPlaying::of(engine.status().ok().flatten().as_ref());
            if now == last {
                continue;
            }
            last = now.clone();
            let stopped = now.state == State::Stopped;
            let wanted = now.cover.clone();
            if updates.send(Update::Show(now)).is_err() {
                return;
            }
            // The widget drops its cover whenever another one is due, also
            // for a track without one. A cover that failed to arrive is
            // tried again with the next change.
            if stopped || wanted == cover {
                continue;
            }
            cover = None;
            let Some(url) = wanted else { continue };
            match fetch(&url) {
                Ok(image) => {
                    if updates.send(Update::Cover(url.clone(), image)).is_err() {
                        return;
                    }
                    cover = Some(url);
                }
                Err(e) => log::debug!("cover {url}: {e}"),
            }
        }
    }

    fn fetch(url: &str) -> Result<Vec<u8>, ureq::Error> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(COVER_TIMEOUT))
            .build()
            .into();
        agent.get(url).call()?.body_mut().read_to_vec()
    }

    /// Has the controls of the system ask the player.
    fn add_commands(engine: &Arc<Engine>) {
        let add = |command: &MPRemoteCommand, asked: Command| {
            let engine = engine.clone();
            let handler = RcBlock::new(move |_event: NonNull<MPRemoteCommandEvent>| {
                asked.run(&engine);
                MPRemoteCommandHandlerStatus::Success
            });
            // SAFETY: plain calls on a command of the shared center; the
            // center keeps the handler.
            unsafe {
                command.setEnabled(true);
                command.addTargetWithHandler(&handler);
            }
        };
        // SAFETY: the shared center and its commands live as long as the
        // process.
        unsafe {
            let center = MPRemoteCommandCenter::sharedCommandCenter();
            add(&center.togglePlayPauseCommand(), Command::Toggle);
            add(&center.playCommand(), Command::Play);
            add(&center.pauseCommand(), Command::Pause);
            add(&center.stopCommand(), Command::Pause);
            add(&center.nextTrackCommand(), Command::Next);
            add(&center.previousTrackCommand(), Command::Previous);

            let engine = engine.clone();
            let handler = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| {
                // This command's events are of this class.
                let seconds = event
                    .cast::<MPChangePlaybackPositionCommandEvent>()
                    .as_ref()
                    .positionTime();
                Command::SeekTo((seconds * 1000.0) as i64).run(&engine);
                MPRemoteCommandHandlerStatus::Success
            });
            let seek = center.changePlaybackPositionCommand();
            seek.setEnabled(true);
            seek.addTargetWithHandler(&handler);
        }
    }

    /// The Now Playing widget. It lives on the main thread.
    struct Widget {
        center: Retained<MPNowPlayingInfoCenter>,
        shown: NowPlaying,
        /// The cover of `shown`, once it arrived.
        artwork: Option<Retained<MPMediaItemArtwork>>,
    }

    impl Widget {
        fn new() -> Self {
            Self {
                // SAFETY: the default center lives as long as the process.
                center: unsafe { MPNowPlayingInfoCenter::defaultCenter() },
                shown: NowPlaying::default(),
                artwork: None,
            }
        }

        /// Takes in what arrived since the last look.
        fn take(&mut self, updates: &Receiver<Update>) {
            while let Ok(update) = updates.try_recv() {
                match update {
                    Update::Show(now) => {
                        // Stopping shows nothing but keeps the cover, for
                        // when the same track goes on.
                        if now.state != State::Stopped {
                            if now.cover != self.shown.cover {
                                self.artwork = None;
                            }
                            self.shown = now;
                        } else {
                            self.shown.state = State::Stopped;
                        }
                    }
                    // A cover that arrives after the track changed belongs
                    // to no one.
                    Update::Cover(url, image) if self.shown.cover.as_ref() == Some(&url) => {
                        self.artwork = artwork(&image);
                    }
                    Update::Cover(..) => continue,
                }
                self.show();
            }
        }

        fn show(&self) {
            let now = &self.shown;
            if now.state == State::Stopped {
                self.clear();
                return;
            }
            let playing = now.state == State::Playing;
            let seconds = |ms: i64| NSNumber::new_f64(ms.max(0) as f64 / 1000.0);
            let title = NSString::from_str(&now.title);
            let artist = NSString::from_str(&now.artist);
            let album = NSString::from_str(&now.album);
            let duration = seconds(now.duration_ms);
            let position = seconds(now.position_ms);
            let rate = NSNumber::new_f64(if playing { 1.0 } else { 0.0 });
            // SAFETY: the keys are constants of the framework, and each has
            // the kind of value the framework wants for it.
            unsafe {
                let mut keys: Vec<&NSString> = vec![
                    MPMediaItemPropertyTitle,
                    MPMediaItemPropertyArtist,
                    MPMediaItemPropertyAlbumTitle,
                    MPMediaItemPropertyPlaybackDuration,
                    MPNowPlayingInfoPropertyElapsedPlaybackTime,
                    MPNowPlayingInfoPropertyPlaybackRate,
                ];
                let mut values: Vec<&AnyObject> = vec![
                    title.as_ref(),
                    artist.as_ref(),
                    album.as_ref(),
                    duration.as_ref(),
                    position.as_ref(),
                    rate.as_ref(),
                ];
                if let Some(artwork) = &self.artwork {
                    keys.push(MPMediaItemPropertyArtwork);
                    values.push(artwork.as_ref());
                }
                let info = NSDictionary::from_slices(&keys, &values);
                self.center.setNowPlayingInfo(Some(&info));
                self.center.setPlaybackState(if playing {
                    MPNowPlayingPlaybackState::Playing
                } else {
                    MPNowPlayingPlaybackState::Paused
                });
            }
        }

        fn clear(&self) {
            // SAFETY: plain calls on the default center.
            unsafe {
                self.center.setNowPlayingInfo(None);
                self.center
                    .setPlaybackState(MPNowPlayingPlaybackState::Stopped);
            }
        }
    }

    /// Makes the widget's cover from an image file's bytes.
    fn artwork(bytes: &[u8]) -> Option<Retained<MPMediaItemArtwork>> {
        let data = NSData::with_bytes(bytes);
        let image = NSImage::initWithData(NSImage::alloc(), &data)?;
        let size: NSSize = image.size();
        let handler = RcBlock::new(move |_size: NSSize| NonNull::from(&*image));
        // SAFETY: the handler returns the image it keeps alive itself.
        Some(unsafe {
            MPMediaItemArtwork::initWithBoundsSize_requestHandler(
                MPMediaItemArtwork::alloc(),
                size,
                &handler,
            )
        })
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
}

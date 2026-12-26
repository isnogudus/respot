//! Saying when Spotify throttles playback, and keeping the playing track on
//! display meanwhile.

use std::fmt;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::{ERROR_TTL, Model};
use crate::api;

/// How many audio keys Spotify may refuse in a row before respot says
/// playback is being throttled. A single refusal is an ordinary gated track;
/// the daemon starts backing off after the same count.
pub(super) const KEY_REFUSALS_BEFORE_THROTTLED: usize = 3;

/// The error on the message line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ShownError {
    /// Goes away after a few seconds.
    Text(String),
    /// Shown while Spotify refuses track after track. It stays up until a
    /// track loads again, rather than expiring like other errors, because
    /// the daemon's backoff leaves longer gaps between refusals.
    Throttled { refusals: usize, limited: bool },
}

impl fmt::Display for ShownError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(s) => f.write_str(s),
            Self::Throttled { limited: true, .. } => f.write_str(
                "Spotify is rate limiting playback, the player is waiting before the next track",
            ),
            Self::Throttled { refusals, .. } => write!(
                f,
                "Spotify refused {refusals} tracks in a row, playback is probably throttled; the player is slowing down"
            ),
        }
    }
}

impl From<String> for ShownError {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for ShownError {
    fn from(s: &str) -> Self {
        Self::Text(s.to_string())
    }
}

/// The part of the daemon's playback_error event respot uses.
#[derive(Deserialize, Default)]
#[serde(default)]
struct PlaybackError {
    kind: String,
    message: String,
}

impl Model {
    /// Counts refused audio keys and reports throttling once they run on.
    pub(super) fn note_playback_error(&mut self, data: &Value) {
        let Ok(pe) = PlaybackError::deserialize(data) else {
            return;
        };
        if pe.kind == "output" {
            self.set_err(format!("No audio output: {}", pe.message));
        } else if pe.kind == "rate_limited" {
            self.set_err(ShownError::Throttled {
                refusals: self.key_refusals,
                limited: true,
            });
        } else if pe.kind == "restricted" && pe.message.contains("aes key") {
            self.key_refusals += 1;
            if self.key_refusals >= KEY_REFUSALS_BEFORE_THROTTLED {
                self.set_err(ShownError::Throttled {
                    refusals: self.key_refusals,
                    limited: false,
                });
            }
        }
    }

    /// Ends a run of refusals, and the message about it.
    pub(super) fn note_track_loaded(&mut self) {
        self.key_refusals = 0;
        if matches!(self.err, Some(ShownError::Throttled { .. })) {
            self.err = None;
        }
    }

    /// Keeps the last track on display while the daemon is loading the next
    /// one: the daemon reports no track then, but the old one is still
    /// playing, and while Spotify refuses keys the gap can last for minutes.
    /// Reports whether the track shown is such a held one.
    pub(super) fn hold_track(&self, st: Option<api::Status>) -> (Option<api::Status>, bool) {
        let Some(mut st) = st else {
            return (None, false);
        };
        if st.track.is_some() || st.stopped {
            return (Some(st), false);
        }
        let Some(last) = self.current_track() else {
            return (Some(st), false);
        };
        let mut t = api::Track::clone(last);
        t.position = self.position();
        st.track = Some(Arc::new(t));
        (Some(st), true)
    }

    /// Reports whether the shown error has been up long enough to go.
    pub(super) fn err_expired(&self) -> bool {
        matches!(self.err, Some(ShownError::Text(_))) && self.err_at.elapsed() > ERROR_TTL
    }
}

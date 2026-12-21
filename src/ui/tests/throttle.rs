//! Throttled playback and the track held meanwhile.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::ui::throttle::KEY_REFUSALS_BEFORE_THROTTLED;

/// The status the daemon reports while it loads the next track: still
/// playing, buffering, and no track.
fn loading() -> Msg {
    Msg::Status(Ok(Some(api::Status {
        buffering: true,
        ..status_of(TEST_CTX, None)
    })))
}

fn event(kind: &str, data: serde_json::Value) -> Msg {
    Msg::Event(api::Event {
        kind: kind.into(),
        data,
    })
}

fn refusal() -> Msg {
    event(
        "playback_error",
        json!({
            "kind": "restricted",
            "unplayable": true,
            "message": "failed creating stream for spotify:track:x: failed retrieving audio key: failed retrieving aes key with code 2",
        }),
    )
}

#[test]
fn the_last_track_stays_while_the_next_one_loads() {
    let mut m = new_test_model();
    m.status_at = Instant::now() - Duration::from_secs(3);
    let track = m.status.as_mut().and_then(|st| st.track.as_mut()).unwrap();
    Arc::make_mut(track).duration = 10_000;

    m.update(loading());

    assert_eq!(
        m.current_uri(),
        track_uri(1),
        "the track still playing stays shown"
    );
    assert!(
        view(&m).contains("T1"),
        "the player no longer names the playing track"
    );
    m.status_at = Instant::now() - Duration::from_secs(1);
    assert!(
        m.position() >= 3_900,
        "position = {}ms, want the held track to keep running",
        m.position()
    );

    m.update(status(TEST_CTX, Some(2)));
    assert_eq!(
        m.current_uri(),
        track_uri(2),
        "the next track shows once it loaded"
    );
}

#[test]
fn a_stopped_player_shows_no_track() {
    let mut m = new_test_model();
    m.update(Msg::Status(Ok(Some(api::Status {
        stopped: true,
        ..status_of(TEST_CTX, None)
    }))));
    assert_eq!(m.current_uri(), "");
}

#[test]
fn refused_keys_in_a_row_say_playback_is_throttled() {
    let mut m = new_test_model();

    for _ in 0..KEY_REFUSALS_BEFORE_THROTTLED - 1 {
        m.update(refusal());
    }
    assert!(
        m.err.is_none(),
        "a gated track or two already reports {:?}",
        m.err
    );

    m.update(refusal());
    assert!(
        err_text(&m).contains("throttled"),
        "error = {:?}, want throttling reported",
        m.err
    );

    m.err_at = Instant::now() - Duration::from_secs(60);
    m.update(Msg::Tick);
    assert!(
        m.err.is_some(),
        "the throttling message expired while still throttled"
    );

    m.update(event("metadata", json!(null)));
    assert!(
        m.err.is_none() && m.key_refusals == 0,
        "a loaded track ends the run of refusals"
    );
}

#[test]
fn other_errors_expire() {
    let mut m = new_test_model();
    m.set_err("something else");
    m.err_at = Instant::now() - Duration::from_secs(60);
    m.update(Msg::Tick);
    assert!(m.err.is_none(), "an ordinary error goes away after a while");
}

#[test]
fn rate_limiting_is_reported_at_once() {
    let mut m = new_test_model();
    m.update(event(
        "playback_error",
        json!({"kind": "rate_limited", "message": "slow down"}),
    ));
    assert!(
        err_text(&m).contains("rate limiting playback"),
        "error = {:?}",
        m.err
    );
}

#[test]
fn other_playback_errors_do_not_count_as_refusals() {
    let mut m = new_test_model();
    for _ in 0..KEY_REFUSALS_BEFORE_THROTTLED + 2 {
        m.update(event(
            "playback_error",
            json!({"kind": "restricted", "message": "media is restricted"}),
        ));
    }
    assert!(m.err.is_none(), "restricted media reported as {:?}", m.err);
}

#[test]
fn starting_a_track_does_not_pull_the_cursor_back_while_it_loads() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 100)));
    press(&mut m, &["down", "down", "down"]); // T4, while T1 plays

    key(&mut m, "enter");
    m.update(loading());
    assert_eq!(m.page().cursor, 4, "the cursor stays on T4 while it loads");

    m.update(status(TEST_CTX, Some(4)));
    assert_eq!(m.page().cursor, 4, "the cursor is on T4 once it plays");
    m.update(status(TEST_CTX, Some(5)));
    assert_eq!(m.page().cursor, 5, "the cursor follows playback on to T5");
}

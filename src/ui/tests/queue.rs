//! Tracks playing from the queue.

use serde_json::json;

use super::daemon::FakeDaemon;
use super::*;

/// Has the daemon play T<track> from the user's queue within TEST_CTX
/// (Cool).
fn playing_queued(f: &FakeDaemon, m: &mut Model, track: usize) {
    f.state().queue = json!({
        "prev_tracks": [],
        "track": {"uri": track_uri(track), "provider": "queue"},
        "next_tracks": [{"uri": track_uri(1), "provider": "context"}],
    });
    m.update(status(TEST_CTX, Some(track)));
    let cmds = m.update(Msg::Event(api::Event {
        kind: "queue".into(),
        data: json!(null),
    }));
    run(m, cmds);
}

#[test]
fn a_queued_track_says_so() {
    let f = FakeDaemon::default();
    let mut m = new_test_model_with(f.client());
    playing_queued(&f, &mut m, 9);

    assert_eq!(m.playing_from(), "from the queue, then Cool");
    assert_eq!(m.now_playing_label(), "Now playing · queue, then Cool");
    assert_eq!(m.home_rows()[0].label, "Now playing · queue, then Cool");
}

#[test]
fn a_queued_track_names_where_it_was_queued_from() {
    let f = FakeDaemon::default();
    let mut m = on_liked_songs(new_test_model_with(f.client()));
    press(&mut m, &["down", "down"]); // T2
    let cmds = key(&mut m, "e");
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/player/add_to_queue"),
        Some(json!({"uri": track_uri(2)}))
    );

    playing_queued(&f, &mut m, 2);
    assert_eq!(m.playing_from(), "from the queue (Liked Songs), then Cool");
}

#[test]
fn a_context_track_is_from_its_context() {
    let f = FakeDaemon::new(|f| {
        f.queue = json!({"prev_tracks": [], "next_tracks": [], "track": {"uri": track_uri(1), "provider": "context"}});
    });
    let mut m = new_test_model_with(f.client());
    let cmds = m.update(Msg::Event(api::Event {
        kind: "queue".into(),
        data: json!(null),
    }));
    run(&mut m, cmds);

    assert_eq!(m.playing_from(), "from Cool");
    assert_eq!(m.now_playing_label(), "Now playing · Cool");
}

/// The queue entry must be the playing track: a stale listing of the play
/// order says nothing about a track that started since.
#[test]
fn an_old_queue_listing_is_ignored() {
    let mut m = new_test_model();
    m.queue = Some(api::Queue {
        current: Some(api::QueueEntry {
            uri: track_uri(7),
            provider: "queue".into(),
            ..api::QueueEntry::default()
        }),
        ..api::Queue::default()
    });
    assert!(!m.plays_from_queue(), "T1 plays, not the queued T7");
    assert!(
        !m.sync_queue().is_empty(),
        "the play order must be asked for again"
    );
}

/// The play order of a list without a context: T<number> each, the playing
/// one being `playing`.
fn order(numbers: &[usize], playing: usize) -> Msg {
    let entry = |&i: &usize| api::QueueEntry {
        uri: track_uri(i),
        provider: "context".into(),
        track: Some(std::sync::Arc::new(test_track(i))),
    };
    let at = numbers
        .iter()
        .position(|&i| i == playing)
        .expect("the playing track is in the order");
    Msg::Queue(Ok(Some(api::Queue {
        prev: numbers[..at].iter().map(entry).collect(),
        current: Some(entry(&numbers[at])),
        next: numbers[at + 1..].iter().map(entry).collect(),
    })))
}

/// A list of tracks started elsewhere plays without a context: Now playing
/// lists the daemon's play order then.
#[test]
fn now_playing_without_a_context_lists_the_play_order() {
    let mut m = new_test_model();
    m.update(status("", Some(3)));
    press(&mut m, &["c"]);
    assert!(
        m.rows().is_empty(),
        "nothing to list before the daemon gave its play order"
    );
    assert_eq!(
        m.empty_text(),
        "Nothing is playing from a playlist, album or Liked Songs."
    );

    m.update(order(&[1, 2, 3, 4, 5], 3));
    assert_eq!(
        labels(&m.rows()),
        "T1 — Band|T2 — Band|T3 — Band|T4 — Band|T5 — Band"
    );
    assert_eq!(m.page().cursor, 2, "the cursor starts on the playing track");
    assert!(
        m.liked_pending.contains(&track_uri(5)),
        "the listed tracks are asked about like any others"
    );

    let page = ansi::strip(&m.render_page(100).join("\n"));
    let playing = page
        .lines()
        .find(|l| l.contains("T3 — Band"))
        .expect("the playing track is listed");
    assert!(
        playing.contains('▶'),
        "the playing track must be marked: {playing:?}"
    );
    assert_eq!(
        page.matches('▶').count(),
        1,
        "only the playing track is marked:\n{page}"
    );
}

#[test]
fn the_cursor_follows_the_play_order() {
    let mut m = new_test_model();
    m.update(status("", Some(3)));
    press(&mut m, &["c"]);
    m.update(order(&[1, 2, 3, 4, 5], 3));

    // The next track starts; the daemon lists its order again.
    let cmds = m.update(status("", Some(4)));
    assert!(
        !cmds.is_empty(),
        "a new track asks for the play order again"
    );
    m.update(order(&[1, 2, 3, 4, 5], 4));
    assert_eq!(m.page().cursor, 3, "the cursor follows playback");

    press(&mut m, &["up", "up"]);
    m.update(status("", Some(5)));
    m.update(order(&[1, 2, 3, 4, 5], 5));
    assert_eq!(
        m.page().cursor,
        1,
        "the cursor stays where the user moved it"
    );
}

/// A track the order holds twice is followed where it plays, not where it
/// played before.
#[test]
fn a_track_played_twice_is_followed_where_it_plays() {
    let mut m = new_test_model();
    m.update(status("", Some(1)));
    press(&mut m, &["c"]);
    let entry = |i| api::QueueEntry {
        uri: track_uri(i),
        ..api::QueueEntry::default()
    };
    m.update(Msg::Queue(Ok(Some(api::Queue {
        prev: vec![entry(1), entry(2)],
        current: Some(entry(1)),
        next: vec![entry(3)],
    }))));
    assert_eq!(m.page().cursor, 2);
    let page = ansi::strip(&m.render_page(100).join("\n"));
    assert_eq!(
        page.matches('▶').count(),
        1,
        "only the entry that plays is marked:\n{page}"
    );
}

#[test]
fn enter_plays_the_play_order_from_the_row() {
    let f = FakeDaemon::default();
    let mut m = new_test_model_with(f.client());
    m.update(status("", Some(3)));
    press(&mut m, &["c"]);
    m.update(order(&[1, 2, 3, 4, 5], 3));
    press(&mut m, &["down", "down"]); // T5

    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/player/play"),
        Some(json!({
            "uris": [track_uri(1), track_uri(2), track_uri(3), track_uri(4), track_uri(5)],
            "skip_to_uri": track_uri(5),
        })),
        "the listed order plays on from the chosen track"
    );
    assert!(m.err.is_none(), "err = {:?}", m.err);
}

#[test]
fn enter_on_the_play_order_with_an_old_daemon() {
    let f = FakeDaemon::new(|f| f.play_err = 400);
    let mut m = new_test_model_with(f.client());
    m.update(status("", Some(3)));
    press(&mut m, &["c"]);
    m.update(order(&[1, 2, 3], 3));

    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert_eq!(
        err_text(&m),
        "the daemon cannot play from a track of the play order"
    );
}

/// With a context playing, Now playing lists the context as before.
#[test]
fn a_context_is_listed_rather_than_the_play_order() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 10)));
    m.update(order(&[7, 1, 8], 1));
    assert_eq!(m.rows().len(), 10, "the context's tracks are listed");
    assert_eq!(m.page().cursor, 1);
}

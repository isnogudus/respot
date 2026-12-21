//! Playing what a filtered page shows.

use serde_json::json;

use super::daemon::FakeDaemon;
use super::*;
use crate::ui::menu::LibraryWriteMsg;

/// Opens Liked Songs − Cool, which shows T4 and T5.
fn on_liked_without_cool(f: &FakeDaemon) -> Model {
    let mut m = on_liked_songs(new_test_model_with(f.client()));
    m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3])));
    pick_set(&mut m, "Cool", false);
    m
}

/// Plays the filtered page from the row under the cursor.
fn play_selected(m: &mut Model) {
    let cmds = key(m, "enter");
    run(m, cmds);
}

/// A write that changed Cool.
fn cool_changed() -> Msg {
    Msg::LibraryWrite(LibraryWriteMsg {
        changed: TEST_CTX.into(),
        ..LibraryWriteMsg::default()
    })
}

fn uris(tracks: &[usize]) -> serde_json::Value {
    json!(tracks.iter().map(|&i| track_uri(i)).collect::<Vec<_>>())
}

#[test]
fn enter_plays_only_the_filtered_tracks() {
    let f = FakeDaemon::default();
    let mut m = on_liked_without_cool(&f);
    press(&mut m, &["down"]); // T5

    play_selected(&mut m);
    assert_eq!(
        f.asked("/player/play"),
        Some(json!({"uris": [track_uri(4), track_uri(5)], "skip_to_uri": track_uri(5)})),
        "Enter must play the shown tracks from the selected one, without a context"
    );

    // Until the daemon plays the list, it still reports Cool.
    assert_eq!(m.context_name(), "Cool");

    m.update(status("", Some(5)));
    assert_eq!(
        m.context_name(),
        "Liked Songs − Cool",
        "the playing list is named by its filter"
    );
    assert_eq!(
        m.context_uri(),
        liked_songs_uri(TEST_USERNAME),
        "the list stands in for Liked Songs"
    );
    let home = &m.home_rows()[0];
    let open = home.open.as_ref().expect("Now playing opens a page");
    assert!(home.label.starts_with("Now playing"));
    assert_eq!(
        open.sets.len(),
        1,
        "Now playing must list the filtered page again"
    );
    assert_eq!(open.sets[0].uri, TEST_CTX);
    let page = m.render_page(100).join("\n");
    assert!(
        page.contains('▶'),
        "the playing track must be marked on the filtered page:\n{page}"
    );

    // Playing a context again drops the list.
    m.update(status(TEST_CTX, Some(1)));
    assert!(
        m.played.is_none() && m.context_name() == "Cool",
        "a context playing again must drop the list"
    );
}

#[test]
fn enter_on_a_filtered_page_with_an_old_daemon() {
    let f = FakeDaemon::new(|f| f.play_err = 400);
    let mut m = on_liked_without_cool(&f);

    play_selected(&mut m);
    assert_eq!(
        err_text(&m),
        "the daemon cannot play only the filtered tracks"
    );
    assert!(
        m.played.is_none(),
        "a list that did not play must not stand in for the context"
    );
}

#[test]
fn enter_on_a_plain_list_plays_the_context() {
    let f = FakeDaemon::default();
    let mut m = on_liked_songs(new_test_model_with(f.client()));

    play_selected(&mut m);
    assert_eq!(
        f.asked("/player/play"),
        Some(json!({"uri": liked_songs_uri(TEST_USERNAME), "skip_to_uri": track_uri(0)})),
        "an unfiltered list plays its context"
    );
}

/// Adding a shown track to Cool takes it out of Liked Songs − Cool.
#[test]
fn adding_to_the_compared_playlist_updates_the_filter() {
    let f = FakeDaemon::default();
    let mut m = on_liked_without_cool(&f); // T4, T5, cursor on T4

    key(&mut m, "A");
    press(&mut m, &["down"]); // past Liked Songs, onto Cool
    let added = answer(key(&mut m, "enter"));
    let cmds = m.update(added); // the add answers
    assert!(
        !cmds.is_empty() && m.lists[TEST_CTX].stale,
        "adding to Cool must load Cool again"
    );

    m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3, 4])));
    let shown: Vec<String> = m.rows().into_iter().map(|r| r.uri).collect();
    assert_eq!(shown, vec![track_uri(5)], "only T5 is left");
}

/// A track added to Cool while Liked Songs − Cool plays leaves the list the
/// daemon plays, even with the page no longer open.
#[test]
fn the_playing_list_follows_the_compared_playlist() {
    let f = FakeDaemon::default();
    let mut m = on_liked_without_cool(&f); // T4, T5
    play_selected(&mut m);
    m.update(status("", Some(4)));
    press(&mut m, &["left", "left"]); // back home

    // T5 goes to Cool elsewhere in respot.
    let cmds = m.update(cool_changed());
    assert!(
        !cmds.is_empty() && m.lists[TEST_CTX].stale,
        "Cool must load again while the list made of it plays"
    );
    let cmds = m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3, 5])));
    run(&mut m, cmds);

    assert_eq!(
        f.asked("/player/update_list"),
        Some(json!({"uris": uris(&[4])})),
        "the daemon must get the list without T5"
    );
    assert!(m.err.is_none(), "err = {:?}", m.err);

    // Nothing changed: nothing is sent again.
    f.forget();
    let cmds = m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3, 5])));
    run(&mut m, cmds);
    assert!(
        f.asked("/player/update_list").is_none(),
        "an unchanged list must not be sent again"
    );
}

/// When the playing track itself goes to Cool, the list keeps it until it
/// ends: the daemon gets what is left.
#[test]
fn the_playing_track_leaving_the_list() {
    let f = FakeDaemon::default();
    let mut m = on_liked_without_cool(&f);
    play_selected(&mut m);
    m.update(status("", Some(4)));

    m.update(cool_changed());
    let cmds = m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3, 4])));
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/player/update_list"),
        Some(json!({"uris": uris(&[5])}))
    );

    // Everything in Cool: the list ends after the playing track.
    m.update(cool_changed());
    f.forget();
    let cmds = m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3, 4, 5])));
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/player/update_list"),
        Some(json!({"uris": uris(&[4])})),
        "with nothing left only the playing track stays"
    );
}

#[test]
fn a_list_that_no_longer_plays_is_dropped() {
    let f = FakeDaemon::new(|f| f.update_err = 409);
    let mut m = on_liked_without_cool(&f);
    play_selected(&mut m);
    m.update(status("", Some(4)));

    m.update(cool_changed());
    let cmds = m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3, 5])));
    run(&mut m, cmds);
    assert!(
        m.played.is_none() && m.err.is_none(),
        "a list the daemon no longer plays must be dropped quietly, err {:?}",
        m.err
    );
}

/// The cursor follows playback on a filtered list after the track it
/// followed has left the list.
#[test]
fn the_cursor_follows_on_after_the_playing_track_left_the_list() {
    let f = FakeDaemon::default();
    let mut m = on_liked_songs(new_test_model_with(f.client()));
    m.update(list(tracks_of(TEST_CTX, &[0, 1])));
    pick_set(&mut m, "Cool", false); // T2 … T5
    press(&mut m, &["down"]); // T3
    play_selected(&mut m);
    m.update(status("", Some(3)));

    // T3 goes to Cool and leaves the list while it plays.
    m.update(cool_changed());
    let cmds = m.update(list(tracks_of(TEST_CTX, &[0, 1, 3])));
    run(&mut m, cmds);

    for track in [4, 5] {
        m.update(status("", Some(track)));
        let on = m.selected_row().map(|r| r.uri);
        assert_eq!(
            on,
            Some(track_uri(track)),
            "the cursor must be on T{track} while it plays"
        );
    }
}

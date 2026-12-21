//! Narrowing a track list by a playlist.

use std::time::{Duration, SystemTime};

use serde_json::json;

use super::daemon::FakeDaemon;
use super::*;
use crate::ui::LIST_TTL;

const THEIRS: &str = "spotify:playlist:theirs";

#[test]
fn liked_songs_without_a_playlist() {
    let mut m = on_liked_songs(new_test_model());
    pick_set(&mut m, "Cool", false);

    assert_eq!(m.page().title, "− Cool");
    assert!(
        m.rows().is_empty(),
        "a page narrowed by Cool must wait for Cool"
    );
    assert_eq!(m.empty_text(), "Loading Cool to compare with …");

    // The uris are enough, metadata need not be there.
    m.update(list(api::ContextTracks {
        cached: 0,
        ..tracks_of(TEST_CTX, &[1, 3])
    }));
    assert_eq!(
        labels(&m.rows()),
        "T0 — Band|T2 — Band|T4 — Band|T5 — Band",
        "Liked Songs − Cool"
    );
    assert_eq!(
        m.rows()[1].index,
        2,
        "rows keep their position in Liked Songs"
    );
    let crumbs = ansi::strip(&m.render_breadcrumb(100));
    assert!(
        crumbs.contains("Liked Songs › − Cool") && crumbs.contains("4 of 6"),
        "breadcrumb = {crumbs:?}"
    );

    press(&mut m, &["left"]);
    assert!(
        m.rows().len() == 6 && m.page().sets.is_empty(),
        "← must return to all of Liked Songs"
    );
}

#[test]
fn only_tracks_also_in_a_playlist_and_chaining() {
    let mut m = on_liked_songs(new_test_model());
    m.update(list(tracks_of(TEST_CTX, &[1, 2, 3])));
    m.update(list(tracks_of(THEIRS, &[2])));

    pick_set(&mut m, "Cool", true);
    assert_eq!(
        labels(&m.rows()),
        "T1 — Band|T2 — Band|T3 — Band",
        "Liked Songs ∩ Cool"
    );

    key(&mut m, "F");
    let got = menu_labels(m.menu.as_ref().unwrap());
    assert!(
        got.starts_with("Add all 3 tracks to a playlist|Queue all 3 tracks|"),
        "a narrowed page offers to act on what it shows, menu = {got:?}"
    );
    assert!(
        !got.split('|').any(|l| l == "Cool" || l == LIKED_SONGS_NAME),
        "listings already used are not offered again: {got:?}"
    );
    m.menu = None;

    pick_set(&mut m, "Theirs", false);
    assert_eq!(
        labels(&m.rows()),
        "T1 — Band|T3 — Band",
        "Liked Songs ∩ Cool − Theirs"
    );
    let crumbs = ansi::strip(&m.render_breadcrumb(100));
    assert!(
        crumbs.contains("Liked Songs › ∩ Cool › − Theirs"),
        "breadcrumb = {crumbs:?}"
    );
}

#[test]
fn add_all_shown_to_a_playlist() {
    let f = FakeDaemon::default();
    let mut m = on_liked_songs(new_test_model_with(f.client()));
    m.update(list(tracks_of(TEST_CTX, &[1, 3])));
    pick_set(&mut m, "Cool", false);

    key(&mut m, "F");
    key(&mut m, "enter"); // Add all 4 tracks to a playlist
    assert_eq!(
        menu_labels(m.menu.as_ref().unwrap()),
        "Cool|Party › Party One",
        "add all offers the editable playlists"
    );

    key(&mut m, "enter"); // Cool holds none of them: ask about all four
    assert_eq!(
        m.menu.as_ref().map(|mn| mn.title.as_str()),
        Some("Add 4 tracks to Cool?"),
        "adding many must ask first"
    );
    assert!(
        f.asked("/library/playlists/add_tracks").is_none(),
        "nothing may be added before the answer"
    );

    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/library/playlists/add_tracks"),
        Some(
            json!({"playlist_uri": TEST_CTX, "uris": [track_uri(0), track_uri(2), track_uri(4), track_uri(5)]})
        ),
        "add all must send the shown tracks in one request"
    );
    assert_eq!(m.note, "Added 4 tracks to Cool");
}

#[test]
fn add_all_leaves_out_what_the_playlist_holds() {
    let mut m = on_liked_songs(new_test_model());
    m.update(list(tracks_of(TEST_CTX, &[0, 1])));
    pick_set(&mut m, "Cool", true); // T0, T1

    key(&mut m, "F");
    key(&mut m, "enter");
    key(&mut m, "enter"); // Cool
    assert!(m.menu.is_none(), "nothing to add must not ask");
    assert_eq!(m.note, "Cool already holds all of them");
}

#[test]
fn add_all_names_what_it_leaves_out() {
    let mut m = on_liked_songs(new_test_model());
    m.update(list(tracks_of(TEST_CTX, &[0, 1])));
    m.update(list(tracks_of("spotify:playlist:p1", &[1, 9])));
    pick_set(&mut m, "Cool", true); // T0, T1

    key(&mut m, "F");
    key(&mut m, "enter");
    press(&mut m, &["down", "enter"]); // Party One holds T1
    let mn = m.menu.as_ref().expect("adding must ask first");
    assert_eq!(mn.title, "Add 1 track to Party One?");
    assert_eq!(mn.subtitle, "1 track it already holds are left out.");
}

#[test]
fn queue_all_shown() {
    let f = FakeDaemon::default();
    let mut m = on_liked_songs(new_test_model_with(f.client()));
    m.update(list(tracks_of(TEST_CTX, &[0, 1, 2, 3])));
    pick_set(&mut m, "Cool", false); // T4, T5

    key(&mut m, "F");
    press(&mut m, &["down"]);
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert_eq!(m.note, "Queued 2 tracks", "err = {:?}", m.err);
    assert_eq!(f.count("/player/add_to_queue"), 2);
}

#[test]
fn filter_needs_a_track_list() {
    let mut m = new_test_model();
    key(&mut m, "F");
    assert!(
        m.menu.is_none() && m.err.is_some(),
        "F on the start page must explain, not open a menu"
    );
}

/// A listing loaded long ago is loaded again when a page shows it, as
/// Discover Weekly renews itself every week; the old one shows until then.
#[test]
fn an_old_listing_loads_again() {
    let mut m = on_liked_songs(new_test_model());
    let liked = m.list_uri();
    press(&mut m, &["left"]);

    key(&mut m, "right");
    assert!(
        !m.lists[&liked].stale,
        "a fresh listing must not load again"
    );

    press(&mut m, &["left"]);
    m.lists.get_mut(&liked).unwrap().at =
        Some(SystemTime::now() - LIST_TTL - Duration::from_secs(1));
    key(&mut m, "right");
    assert!(m.lists[&liked].stale, "an old listing must load again");
    assert_eq!(
        m.rows().len(),
        6,
        "the old listing shows until the new one is ready"
    );

    m.update(list(tracks_of(&liked, &[7, 8])));
    assert_eq!(m.rows().len(), 2, "the new listing shows once ready");
    assert!(!m.lists[&liked].stale);
}

#[test]
fn reload_loads_the_listings_again() {
    let mut m = on_liked_songs(new_test_model());
    let cmds = key(&mut m, "ctrl+r");
    assert!(
        !cmds.is_empty() && m.lists[&m.list_uri()].stale,
        "ctrl+r must load the open listing again"
    );
}

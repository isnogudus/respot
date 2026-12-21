//! Adding to, removing from, creating and deleting playlists.

use serde_json::json;

use super::daemon::FakeDaemon;
use super::*;

/// Picks "Cool" in the add menu for the playing track.
fn add_to_cool(m: &mut Model) {
    key(m, "A");
    press(m, &["down"]); // past Liked Songs, onto Cool
    let cmds = key(m, "enter");
    run(m, cmds);
}

fn menu_title(m: &Model) -> &str {
    m.menu.as_ref().map_or("", |mn| mn.title.as_str())
}

#[test]
fn add_asks_before_a_duplicate() {
    let f = FakeDaemon::new(|f| f.contained = true);
    let mut m = new_test_model_with(f.client());
    add_to_cool(&mut m);

    assert_eq!(
        menu_title(&m),
        "Already in Cool",
        "a duplicate must be asked about"
    );
    assert!(
        f.asked("/library/playlists/add_tracks").is_none(),
        "nothing may be added before the answer"
    );

    let cmds = key(&mut m, "enter"); // "Add it again"
    run(&mut m, cmds);
    let body = f
        .asked("/library/playlists/add_tracks")
        .expect("confirming must add the track again");
    assert_eq!(
        body,
        json!({"playlist_uri": TEST_CTX, "uris": [track_uri(1)]})
    );
    assert!(m.note.starts_with("Added"), "note = {:?}", m.note);
}

#[test]
fn add_duplicate_cancelled() {
    let f = FakeDaemon::new(|f| f.contained = true);
    let mut m = new_test_model_with(f.client());
    add_to_cool(&mut m);
    press(&mut m, &["down"]);
    let cmds = key(&mut m, "enter"); // "Cancel"
    run(&mut m, cmds);
    assert!(m.menu.is_none());
    assert!(
        f.asked("/library/playlists/add_tracks").is_none(),
        "cancel must not add"
    );
}

#[test]
fn add_without_duplicate_adds_at_once() {
    for (name, f) in [
        ("new track", FakeDaemon::default()),
        ("old daemon", FakeDaemon::new(|f| f.no_contain = true)),
    ] {
        let mut m = new_test_model_with(f.client());
        add_to_cool(&mut m);
        assert!(
            m.menu.is_none(),
            "{name}: no question expected, menu = {:?}",
            menu_title(&m)
        );
        assert!(
            f.asked("/library/playlists/add_tracks").is_some(),
            "{name}: the track must be added"
        );
    }
}

/// Opens Now playing on Cool with five listed tracks and the cursor on the
/// third.
fn cool_with_tracks(f: &FakeDaemon) -> Model {
    let mut m = new_test_model_with(f.client());
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 5)));
    m.page_mut().cursor = 2;
    m
}

#[test]
fn remove_asks_and_sends_the_position() {
    let f = FakeDaemon::default();
    let mut m = cool_with_tracks(&f);
    key(&mut m, "x");
    assert_eq!(menu_title(&m), "Remove from Cool?", "x must ask first");
    assert!(f.asked("/library/playlists/remove_track").is_none());

    let cmds = key(&mut m, "enter"); // "Remove"
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/library/playlists/remove_track"),
        Some(json!({"playlist_uri": TEST_CTX, "uri": track_uri(2), "position": 2})),
        "remove must name the entry"
    );
    assert!(
        m.note.starts_with("Removed") && m.lists[TEST_CTX].stale,
        "a removal must reload the playlist"
    );
}

#[test]
fn remove_from_a_stale_listing_reloads() {
    let f = FakeDaemon::new(|f| f.remove_err = 409);
    let mut m = cool_with_tracks(&f);
    key(&mut m, "x");
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert!(
        err_text(&m).contains("changed meanwhile"),
        "a moved entry must be reported, err = {:?}",
        m.err
    );
    assert!(m.lists[TEST_CTX].stale, "and the listing reloaded");
}

#[test]
fn remove_only_from_own_playlists() {
    let f = FakeDaemon::default();
    let mut m = new_test_model_with(f.client());
    m.update(list(test_tracks(TEST_ALBUM, 3)));
    press(&mut m, &["down", "down", "down", "right", "right"]); // Albums › Album
    key(&mut m, "x");
    assert!(
        m.menu.is_none() && m.err.is_some(),
        "an album is not a playlist of yours: no question, an error"
    );
}

/// Opens the Playlists page with the cursor on the playlist named name; Cool
/// is owned by the user, Theirs by someone else.
fn on_playlist(f: &FakeDaemon, name: &str) -> Model {
    let mut m = new_test_model_with(f.client());
    m.library.playlists[0].owner_username = TEST_USERNAME.into();
    m.library.playlists[2].owner_username = "someone".into();
    press(&mut m, &["down", "down", "right"]); // Playlists: Cool, Party, Theirs
    let at = m
        .rows()
        .iter()
        .position(|r| r.label == name)
        .unwrap_or_else(|| panic!("no playlist {name:?}"));
    m.page_mut().cursor = at;
    m
}

#[test]
fn delete_own_playlist_asks_first() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Cool");
    key(&mut m, "x");
    assert_eq!(
        menu_title(&m),
        "Delete Cool?",
        "x on an own playlist must ask to delete it"
    );
    assert!(
        f.asked("/library/playlists/remove").is_none(),
        "nothing may be deleted before the answer"
    );

    let cmds = key(&mut m, "enter"); // "Delete"
    run(&mut m, cmds);
    assert_eq!(
        f.asked("/library/playlists/remove"),
        Some(json!({"playlist_uri": TEST_CTX}))
    );
    assert_eq!(m.note, "Deleted Cool");
    assert!(
        m.library.playlists_state.loading,
        "a deletion must list the playlists again"
    );
}

#[test]
fn remove_someone_elses_playlist_from_the_library() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Theirs");
    key(&mut m, "x");
    assert_eq!(menu_title(&m), "Remove Theirs from your library?");
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert_eq!(m.note, "Removed Theirs from your library");
}

#[test]
fn delete_playlist_cancelled() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Cool");
    key(&mut m, "x");
    press(&mut m, &["down"]);
    let cmds = key(&mut m, "enter"); // "Cancel"
    run(&mut m, cmds);
    assert!(
        f.asked("/library/playlists/remove").is_none(),
        "cancel must not delete"
    );
}

#[test]
fn delete_a_playlist_gone_or_on_an_old_daemon() {
    let f = FakeDaemon::new(|f| f.delete_err = 404);
    let mut m = on_playlist(&f, "Cool");
    key(&mut m, "x");
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert!(
        err_text(&m).contains("cannot delete playlists"),
        "a 404 must be explained, err = {:?}",
        m.err
    );
    assert!(
        m.library.playlists_state.loading,
        "and the playlists listed again"
    );
}

#[test]
fn only_playlists_are_deleted() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Party"); // a folder
    key(&mut m, "x");
    assert!(
        m.menu.is_none() && m.err.is_some(),
        "a folder is not deleted: no question, an error"
    );

    let mut m = new_test_model_with(f.client());
    press(&mut m, &["down"]); // home: Liked Songs
    key(&mut m, "x");
    assert!(
        m.menu.is_none(),
        "Liked Songs on the home page is not deleted, menu = {:?}",
        menu_title(&m)
    );
}

#[test]
fn create_playlist_lands_on_it() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Theirs");
    key(&mut m, "N");
    assert_eq!(
        m.mode,
        InputMode::NewPlaylist,
        "N must ask for the new playlist's name"
    );
    type_text(&mut m, " Road Trip ");
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);

    assert_eq!(
        f.asked("/library/playlists/create"),
        Some(json!({"name": "Road Trip"})),
        "the name is sent trimmed"
    );
    assert_eq!(m.note, "Created Road Trip");
    assert!(
        m.library.playlists_state.loading,
        "a creation must list the playlists again"
    );

    let mut playlists = m.library.playlists.clone();
    playlists.insert(
        0,
        api::LibraryPlaylist {
            uri: "spotify:playlist:new".into(),
            name: "Road Trip".into(),
            ..api::LibraryPlaylist::default()
        },
    );
    m.update(Msg::Playlists(Ok(playlists)));
    let selected = m.selected_row().expect("a row is selected");
    assert_eq!(
        selected.uri, "spotify:playlist:new",
        "the cursor must land on the new playlist"
    );
}

#[test]
fn create_playlist_needs_a_name() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Cool");
    key(&mut m, "N");
    type_text(&mut m, "   ");
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert!(
        f.asked("/library/playlists/create").is_none() && m.err.is_some(),
        "an empty name is an error"
    );
}

#[test]
fn create_playlist_cancelled() {
    let f = FakeDaemon::default();
    let mut m = on_playlist(&f, "Cool");
    key(&mut m, "N");
    type_text(&mut m, "Road Trip");
    let cmds = key(&mut m, "esc");
    run(&mut m, cmds);
    assert!(
        f.asked("/library/playlists/create").is_none(),
        "esc must cancel without creating"
    );
    assert_eq!(m.mode, InputMode::None);
}

#[test]
fn create_playlist_on_an_old_daemon() {
    let f = FakeDaemon::new(|f| f.create_err = 404);
    let mut m = on_playlist(&f, "Cool");
    key(&mut m, "N");
    type_text(&mut m, "Road Trip");
    let cmds = key(&mut m, "enter");
    run(&mut m, cmds);
    assert!(
        err_text(&m).contains("cannot create playlists"),
        "err = {:?}",
        m.err
    );
}

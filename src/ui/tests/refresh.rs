//! Loading listings again after they changed.

use super::*;
use crate::ui::menu::{LibraryWriteMsg, TrackRef};

fn not_ready(uri: &str) -> api::ContextTracks {
    api::ContextTracks {
        uri: uri.into(),
        ..api::ContextTracks::default()
    }
}

fn written(changed: &str, playlists_changed: bool) -> Msg {
    Msg::LibraryWrite(LibraryWriteMsg {
        note: "Added".into(),
        changed: changed.into(),
        playlists_changed,
        ..LibraryWriteMsg::default()
    })
}

#[test]
fn added_track_shows_up_in_the_open_playlist() {
    let mut m = new_test_model();
    press(&mut m, &["c"]); // Now playing lists TEST_CTX
    m.update(list(test_tracks(TEST_CTX, 3)));

    let cmds = m.update(written(TEST_CTX, true));
    assert!(
        !cmds.is_empty() && m.lists[TEST_CTX].stale && m.library.playlists_state.loading,
        "a write must reload the open listing and the playlists"
    );

    // The daemon enumerates the playlist again: the old rows stay meanwhile.
    m.update(list(not_ready(TEST_CTX)));
    assert_eq!(
        m.rows().len(),
        3,
        "the old rows show while the daemon enumerates again"
    );

    m.update(list(test_tracks(TEST_CTX, 4)));
    assert_eq!(m.rows().len(), 4);
    assert!(!m.lists[TEST_CTX].stale, "the new listing is fresh");
    assert!(
        m.sync_list().is_empty(),
        "a fresh complete listing must not load again"
    );
}

#[test]
fn changed_listing_loads_again_when_opened() {
    let mut m = new_test_model();
    m.update(list(test_tracks(TEST_ALBUM, 2))); // cached, not shown

    let cmds = m.update(written(TEST_ALBUM, false));
    assert!(
        cmds.is_empty(),
        "a listing no page shows is not loaded right away"
    );
    assert!(m.lists[TEST_ALBUM].stale, "but it is marked as changed");

    press(&mut m, &["down", "down", "down", "right"]); // Albums
    let cmds = key(&mut m, "right"); // the album
    assert!(
        !cmds.is_empty(),
        "opening a changed listing must load it again"
    );
}

#[test]
fn liking_changes_liked_songs() {
    let m = new_test_model();
    let t = TrackRef {
        uri: track_uri(1),
        title: "T1".into(),
        ..TrackRef::default()
    };
    let Msg::LibraryWrite(msg) = answer(m.set_liked_cmd(&t, true)) else {
        panic!("want a library write")
    };
    assert_eq!(msg.changed, liked_songs_uri(TEST_USERNAME));
}

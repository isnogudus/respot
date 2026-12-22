//! Tests of the UI as a whole: messages go in, and the model and what it
//! draws are checked.

mod cover;
mod daemon;
mod login;
mod playlist_edit;
mod queue;
mod refresh;
mod search;
mod setfilter;
mod setplay;
mod throttle;

use std::collections::HashMap;
use std::sync::Arc;

use super::library::{LIKED_SONGS_NAME, liked_songs_uri};
use super::menu::Menu;
use super::nav::{PageKind, Row};
use super::view::CURSOR;
use super::{Cmd, Cmds, CoverMode, InputMode, LIST_MAX_STALLS, Model, Msg, Options, normalize_uri};
use crate::ansi;
use crate::api::{self, ApiError, Client};

const TEST_CTX: &str = "spotify:playlist:cool";
const TEST_ALBUM: &str = "spotify:album:alb";
const TEST_ARTIST: &str = "spotify:artist:art";
const TEST_USERNAME: &str = "me";

fn track_uri(i: usize) -> String {
    format!("spotify:track:{i}")
}

fn key(m: &mut Model, k: &str) -> Cmds {
    m.update(Msg::Key(k.to_string()))
}

fn press(m: &mut Model, keys: &[&str]) {
    for k in keys {
        key(m, k);
    }
}

/// Types text into the open input, as a paste does.
fn type_text(m: &mut Model, s: &str) {
    m.update(Msg::Paste(s.to_string()));
}

fn test_track(i: usize) -> api::Track {
    api::Track {
        uri: track_uri(i),
        name: format!("T{i}"),
        artist_names: vec!["Band".into()],
        duration: 1000,
        ..api::Track::default()
    }
}

/// The status of the test device playing the track in the context, each if
/// given.
fn status_of(ctx_uri: &str, track: Option<usize>) -> api::Status {
    api::Status {
        username: TEST_USERNAME.into(),
        device_name: "tron".into(),
        device_type: "COMPUTER".into(),
        volume_steps: 100,
        context_uri: (!ctx_uri.is_empty()).then(|| ctx_uri.to_string()),
        track: track.map(|i| Arc::new(test_track(i))),
        ..api::Status::default()
    }
}

fn status(ctx_uri: &str, track: Option<usize>) -> Msg {
    Msg::Status(Ok(Some(status_of(ctx_uri, track))))
}

fn list(ct: api::ContextTracks) -> Msg {
    Msg::List {
        uri: ct.uri.clone(),
        res: Ok(ct),
    }
}

/// A listing of n tracks, with their albums and artists.
fn test_tracks(uri: &str, n: usize) -> api::ContextTracks {
    let tracks = (0..n)
        .map(|i| api::ContextTrackItem {
            uri: track_uri(i),
            track: Some(Arc::new(api::Track {
                album_uri: TEST_ALBUM.into(),
                album_name: "Album".into(),
                artist_uris: vec![TEST_ARTIST.into()],
                ..test_track(i)
            })),
        })
        .collect();
    api::ContextTracks {
        uri: uri.into(),
        ready: true,
        length: n,
        cached: n,
        tracks,
    }
}

/// Lists the tracks with the given numbers, metadata included.
fn tracks_of(uri: &str, numbers: &[usize]) -> api::ContextTracks {
    let tracks = numbers
        .iter()
        .map(|&i| api::ContextTrackItem {
            uri: track_uri(i),
            track: Some(Arc::new(test_track(i))),
        })
        .collect();
    api::ContextTracks {
        uri: uri.into(),
        ready: true,
        length: numbers.len(),
        cached: numbers.len(),
        tracks,
    }
}

/// A client of a daemon that refuses connections.
fn refusing() -> Client {
    Client::new("http://127.0.0.1:1")
}

/// A model playing track 1 of TEST_CTX with a small library loaded.
fn new_test_model() -> Model {
    new_test_model_with(refusing())
}

/// new_test_model talking to client.
fn new_test_model_with(client: Client) -> Model {
    let playlist = |uri: &str, name: &str, folder: &[&str], can_edit| api::LibraryPlaylist {
        uri: uri.into(),
        name: name.into(),
        folder: folder.iter().map(|s| s.to_string()).collect(),
        can_edit,
        ..api::LibraryPlaylist::default()
    };
    let mut m = Model::new(
        client,
        Options {
            cover: CoverMode::Blocks,
        },
    );
    m.update(Msg::Resize {
        width: 100,
        height: 30,
        cell_aspect: 0.0,
    });
    m.update(status(TEST_CTX, Some(1)));
    m.update(Msg::Playlists(Ok(vec![
        api::LibraryPlaylist {
            length: 100,
            ..playlist(TEST_CTX, "Cool", &[], true)
        },
        playlist("spotify:playlist:p1", "Party One", &["Party"], true),
        playlist("spotify:playlist:theirs", "Theirs", &[], false),
        playlist(
            "spotify:playlist:p2",
            "Party Deep",
            &["Party", "Old"],
            false,
        ),
    ])));
    m.update(Msg::Albums(Ok(vec![api::LibraryAlbum {
        uri: TEST_ALBUM.into(),
        name: "Album".into(),
        artist_names: vec!["Band".into()],
        year: 1999,
    }])));
    m.update(Msg::Artists(Ok(vec![api::LibraryArtist {
        uri: TEST_ARTIST.into(),
        name: "Band".into(),
    }])));
    m
}

fn labels(rows: &[Row]) -> String {
    rows.iter()
        .map(|r| r.label.as_str())
        .collect::<Vec<_>>()
        .join("|")
}

fn menu_labels(mn: &Menu) -> String {
    mn.items
        .iter()
        .map(|it| it.label.as_str())
        .collect::<Vec<_>>()
        .join("|")
}

/// Does the work of the commands and returns what they answer. Timers are
/// left out: they would only poll again.
fn answers(cmds: Cmds) -> Vec<Msg> {
    cmds.into_iter()
        .filter_map(|cmd| match cmd {
            Cmd::Run(work) => Some(work()),
            Cmd::After(..) | Cmd::Quit => None,
        })
        .collect()
}

/// The answer of the one command there is.
fn answer(cmds: Cmds) -> Msg {
    let mut msgs = answers(cmds);
    assert_eq!(msgs.len(), 1, "want one command");
    msgs.remove(0)
}

/// Executes the commands and feeds their messages back, as the runtime
/// would; what follows from those is left undone.
fn run(m: &mut Model, cmds: Cmds) {
    for msg in answers(cmds) {
        m.update(msg);
    }
}

/// Executes the commands and all that follows from them.
fn run_all(m: &mut Model, cmds: Cmds) {
    for msg in answers(cmds) {
        let next = m.update(msg);
        run_all(m, next);
    }
}

fn view(m: &Model) -> String {
    m.view().join("\n")
}

fn err_text(m: &Model) -> String {
    m.err.as_ref().map(|e| e.to_string()).unwrap_or_default()
}

/// Opens Liked Songs holding T0 … T5.
fn on_liked_songs(mut m: Model) -> Model {
    press(&mut m, &["down", "right"]);
    let uri = m.list_uri();
    assert_eq!(uri, liked_songs_uri(TEST_USERNAME), "not on Liked Songs");
    m.update(list(tracks_of(&uri, &[0, 1, 2, 3, 4, 5])));
    m
}

/// Chooses the playlist labelled name in the F menu, then "without" or
/// "only".
fn pick_set(m: &mut Model, name: &str, only: bool) {
    key(m, "F");
    let menu = m
        .menu
        .as_mut()
        .unwrap_or_else(|| panic!("F must open the filter menu"));
    let at = menu
        .items
        .iter()
        .position(|it| it.label == name)
        .unwrap_or_else(|| panic!("no {name:?} in the filter menu: {}", menu_labels(menu)));
    menu.cursor = at;
    key(m, "enter");
    if only {
        key(m, "down");
    }
    key(m, "enter");
}

#[test]
fn home_page() {
    let m = new_test_model();
    assert_eq!(
        labels(&m.rows()),
        format!("Now playing · Cool|{LIKED_SONGS_NAME}|Playlists|Albums|Artists")
    );
}

#[test]
fn browse_into_folders_and_back() {
    let mut m = new_test_model();
    press(&mut m, &["down", "down", "right"]); // Playlists
    assert_eq!(
        labels(&m.rows()),
        "Cool|Party|Theirs",
        "folders show where their first playlist is"
    );
    assert_eq!(m.rows()[1].info, "2 playlists");

    press(&mut m, &["down", "right"]); // Party
    assert_eq!(labels(&m.rows()), "Party One|Old");
    let crumbs = ansi::strip(&m.render_breadcrumb(100));
    assert!(
        crumbs.contains("Start › Playlists › Party"),
        "breadcrumb = {crumbs:?}"
    );

    press(&mut m, &["left"]);
    assert_eq!(
        (m.page().kind, m.page().cursor),
        (PageKind::Playlists, 1),
        "back must restore the cursor on Party"
    );
    press(&mut m, &["left", "left"]);
    assert_eq!(
        (m.stack.len(), m.page().cursor),
        (1, 2),
        "back to start must keep its cursor"
    );
}

#[test]
fn enter_plays_and_right_opens() {
    let mut m = new_test_model();
    press(&mut m, &["down", "down", "right"]); // Playlists, cursor on Cool

    let cmds = key(&mut m, "enter");
    assert!(!cmds.is_empty() && m.note.starts_with("Playing Cool") && m.stack.len() == 2);

    press(&mut m, &["right"]);
    let p = m.page();
    assert_eq!(
        (p.kind, p.uri.as_str(), p.title.as_str()),
        (PageKind::Tracks, TEST_CTX, "Cool")
    );
}

#[test]
fn shift_arrows_seek_instead_of_navigating() {
    let mut m = new_test_model();
    press(&mut m, &["down", "down", "right"]);
    for k in ["shift+left", "shift+right"] {
        let cmds = key(&mut m, k);
        assert!(
            !cmds.is_empty() && m.stack.len() == 2,
            "{k} must seek (a command) and not navigate"
        );
    }
}

#[test]
fn filter_per_page() {
    let mut m = new_test_model();
    press(&mut m, &["down", "down", "right", "/", "p", "a", "r", "t"]);
    assert_eq!(labels(&m.rows()), "Party");
    press(&mut m, &["enter", "right"]); // keep the filter, open Party
    assert!(
        m.page().filter.is_empty() && m.rows().len() == 2,
        "a new page starts unfiltered"
    );
    press(&mut m, &["left"]);
    assert_eq!(
        m.page().filter,
        "part",
        "going back keeps the page's filter"
    );
    press(&mut m, &["esc"]);
    assert_eq!(m.page().filter, "", "esc clears the filter");
}

#[test]
fn filter_typing_does_not_trigger_keys() {
    let mut m = new_test_model();
    press(&mut m, &["/", "q", "m", "n"]);
    assert_eq!(m.page().filter, "qmn");
    assert_eq!(m.mode, InputMode::Filter);
}

#[test]
fn home_and_now_playing_keys() {
    let mut m = new_test_model();
    m.update(list(test_tracks(TEST_CTX, 50)));
    press(&mut m, &["down", "down", "right", "down", "right"]);
    press(&mut m, &["m"]);
    assert_eq!(m.stack.len(), 1, "m must return to the start page");
    press(&mut m, &["c"]);
    assert!(
        m.page().now_playing() && m.page().cursor == 1,
        "c must show now playing on the playing track"
    );
}

#[test]
fn lists_are_cached_across_navigation() {
    let mut m = new_test_model();
    press(&mut m, &["down", "down", "right"]);
    m.update(list(test_tracks(TEST_CTX, 5)));
    key(&mut m, "right");
    assert_eq!(m.list_uri(), TEST_CTX);
    assert_eq!(
        m.rows().len(),
        5,
        "an opened playlist shows its cached tracks"
    );
    assert!(
        m.sync_list().is_empty(),
        "a complete cached list must not load again"
    );
}

#[test]
fn now_playing_follows_playback() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 100)));
    assert_eq!(m.page().cursor, 1, "the cursor starts on the playing track");
    m.update(status(TEST_CTX, Some(80)));
    assert_eq!(m.page().cursor, 80, "the cursor follows playback");
    press(&mut m, &["up", "up"]);
    m.update(status(TEST_CTX, Some(90)));
    assert_eq!(
        m.page().cursor,
        78,
        "the cursor stays where the user moved it"
    );
    press(&mut m, &["c"]);
    assert_eq!(m.page().cursor, 90, "c must jump back to the playing track");
}

#[test]
fn browsed_list_does_not_follow_playback() {
    let mut m = new_test_model();
    m.update(list(test_tracks(TEST_ALBUM, 10)));
    press(&mut m, &["down", "down", "down", "right", "right"]); // Albums › Album
    assert_eq!((m.list_uri().as_str(), m.page().cursor), (TEST_ALBUM, 0));
}

#[test]
fn list_stops_polling_without_progress() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    let partial = api::ContextTracks {
        cached: 90,
        ..test_tracks(TEST_CTX, 100)
    };
    let polls = |cmds: &Cmds| {
        cmds.iter()
            .any(|c| matches!(c, Cmd::After(_, msg) if matches!(**msg, Msg::ListPoll(_))))
    };

    let cmds = m.update(list(partial.clone()));
    assert!(polls(&cmds), "a partial listing is asked for again");
    let mut last = cmds;
    for _ in 0..LIST_MAX_STALLS {
        last = m.update(list(partial.clone()));
    }
    assert!(
        m.lists[TEST_CTX].stalls >= LIST_MAX_STALLS,
        "stalls = {}",
        m.lists[TEST_CTX].stalls
    );
    assert!(
        !polls(&last),
        "a listing that makes no progress is left alone"
    );
}

fn open_track_menu() -> Model {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 10)));
    press(&mut m, &["down", "right"]); // track 2
    assert!(m.menu.is_some(), "→ on a track must open its menu");
    m
}

#[test]
fn track_menu() {
    let mut m = open_track_menu();
    assert_eq!(
        menu_labels(m.menu.as_ref().unwrap()),
        format!(
            "Play|Add to queue|Add to {LIKED_SONGS_NAME}|Remove from Cool|Add to playlist|Go to album · Album|Go to artist · Band"
        )
    );

    press(&mut m, &["down", "down", "down", "down", "right"]); // Add to playlist
    let sub = m
        .menu
        .as_ref()
        .expect("Add to playlist must open a submenu");
    assert!(sub.parent.is_some());
    assert_eq!(
        menu_labels(sub),
        "Cool|Party › Party One",
        "only editable playlists are offered"
    );
    press(&mut m, &["left"]);
    assert_eq!(
        m.menu.as_ref().map(|mn| mn.title.as_str()),
        Some("T2 — Band"),
        "← must return to the track menu"
    );

    press(&mut m, &["down", "right"]); // Go to album
    assert!(m.menu.is_none());
    assert_eq!(
        (m.page().uri.as_str(), m.page().title.as_str()),
        (TEST_ALBUM, "Album")
    );
}

#[test]
fn menu_q_does_not_quit() {
    let mut m = open_track_menu();
    let cmds = key(&mut m, "q");
    assert!(
        m.menu.is_none() && cmds.is_empty(),
        "q must close the menu, not quit"
    );
}

#[test]
fn q_quits_on_a_page() {
    let mut m = new_test_model();
    assert!(matches!(key(&mut m, "q").as_slice(), [Cmd::Quit]));
}

#[test]
fn add_menu_targets_playing_track_off_track_pages() {
    let mut m = new_test_model();
    key(&mut m, "A");
    let mn = m
        .menu
        .as_ref()
        .expect("A must offer to add the playing track");
    assert_eq!(mn.subtitle, "T1 — Band");
    assert_eq!(mn.items[0].label, LIKED_SONGS_NAME);
}

#[test]
fn toggle_liked() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 10)));
    press(&mut m, &["down", "down", "down", "down"]);

    let Msg::LibraryWrite(msg) = answer(m.toggle_liked()) else {
        panic!("want a library write")
    };
    assert!(
        msg.liked_uri == track_uri(5) && msg.liked,
        "an unliked track must be added: {msg:?}"
    );

    m.liked
        .get_or_insert_with(HashMap::new)
        .insert(track_uri(5), true);
    let Msg::LibraryWrite(msg) = answer(m.toggle_liked()) else {
        panic!("want a library write")
    };
    assert!(
        !msg.liked && msg.note.starts_with("Removed"),
        "a liked track must be removed: {msg:?}"
    );
}

#[test]
fn fetch_liked_asks_for_visible_rows_once() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 100)));
    assert!(
        m.liked_pending.contains(&track_uri(1)),
        "visible rows must be asked for"
    );
    assert!(
        !m.liked_pending.contains(&track_uri(99)),
        "rows below the view must not"
    );
    assert!(
        m.fetch_liked().is_empty(),
        "pending rows must not be asked for twice"
    );

    m.update(Msg::Liked {
        uris: vec![track_uri(1)],
        res: Ok(HashMap::from([(track_uri(1), true)])),
    });
    assert_eq!(m.liked_state(&track_uri(1)), Some(true));
    assert!(
        !m.liked_pending.contains(&track_uri(1)),
        "an answered state is no longer pending"
    );
}

#[test]
fn liked_unavailable_stops_asking() {
    let mut m = new_test_model();
    m.update(Msg::Liked {
        uris: vec![track_uri(1)],
        res: Err(ApiError::LikedUnavailable),
    });
    m.liked_pending.clear();
    assert!(
        m.fetch_liked().is_empty(),
        "an old daemon must not be asked again"
    );
}

#[test]
fn view_layout() {
    type Setup = fn(&mut Model);
    let cases: [(&str, Setup); 6] = [
        ("start", |_| {}),
        ("tracks", |m| {
            press(m, &["c"]);
            m.update(list(test_tracks(TEST_CTX, 100)));
        }),
        ("note", |m| m.set_note("Queued something")),
        ("prompt", |m| press(m, &["o"])),
        ("menu", |m| press(m, &["A"])),
        ("help", |m| press(m, &["?"])),
    ];
    for (name, setup) in cases {
        for height in [12, 30] {
            let mut m = new_test_model();
            m.update(Msg::Resize {
                width: 100,
                height,
                cell_aspect: 0.0,
            });
            setup(&mut m);
            let lines = m.view();
            assert_eq!(lines.len(), height, "{name}/{height}: lines");
            for line in &lines {
                assert!(
                    ansi::width(line) <= 100,
                    "{name}/{height}: {:?} is too wide",
                    ansi::strip(line)
                );
            }
            let last = ansi::strip(&lines[lines.len() - 1]);
            assert!(
                last.contains("open") && last.trim().ends_with("quit"),
                "{name}/{height}: last line {last:?}, want the whole key line"
            );
        }
    }
}

#[test]
fn overlays_show_over_the_page() {
    let mut m = new_test_model();
    m.update(Msg::Resize {
        width: 100,
        height: 50,
        cell_aspect: 0.0,
    }); // room for the whole help
    press(&mut m, &["?"]);
    let text = ansi::strip(&view(&m));
    assert!(
        text.contains("╭") && text.contains("any key closes"),
        "the help must show:\n{text}"
    );
    assert!(
        text.contains("delete the selected playlist"),
        "long descriptions wrap instead of being cut:\n{text}"
    );

    press(&mut m, &["x", "A"]); // any key closes, then the add menu
    let text = ansi::strip(&view(&m));
    assert!(
        text.contains("Add to …") && text.contains("→ choose · esc close"),
        "the menu must show:\n{text}"
    );
}

#[test]
fn hearts_and_playing_mark_rendered() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 10)));
    m.update(Msg::Liked {
        uris: vec![track_uri(1)],
        res: Ok(HashMap::from([(track_uri(1), true)])),
    });
    let text = ansi::strip(&view(&m));
    assert!(text.contains("T1 ♥"), "player must show the heart:\n{text}");
    let row = text
        .lines()
        .find(|line| line.contains(" 2 T1 — Band"))
        .unwrap_or_else(|| panic!("row of track 1 missing:\n{text}"));
    assert!(
        row.contains('▶') && row.contains('♥'),
        "playing liked row must carry ▶ and ♥: {row:?}"
    );
}

/// The playing track carries its mark in every list that holds it, not only
/// in the one it plays from.
#[test]
fn the_playing_track_is_marked_in_another_list() {
    // Track 1 plays from TEST_CTX; Liked Songs holds it too.
    let m = on_liked_songs(new_test_model());
    assert_ne!(m.list_uri(), TEST_CTX);
    let text = ansi::strip(&view(&m));
    let marked: Vec<&str> = text
        .lines()
        .filter(|line| line.contains('▶') && line.contains(" — Band"))
        .collect();
    assert_eq!(marked.len(), 1, "one row is marked:\n{text}");
    assert!(marked[0].contains("T1 — Band"), "{:?}", marked[0]);
}

/// A paused track's row says so: the play sign gives way to the pause sign.
#[test]
fn the_row_of_a_paused_track_carries_the_pause_sign() {
    let mut m = new_test_model();
    press(&mut m, &["c"]);
    m.update(list(test_tracks(TEST_CTX, 10)));
    let row_of = |m: &Model| {
        let text = ansi::strip(&view(m));
        text.lines()
            .find(|line| line.contains(" 2 T1 — Band"))
            .unwrap_or_else(|| panic!("row of track 1 missing:\n{text}"))
            .to_string()
    };
    assert!(row_of(&m).contains('▶'), "{:?}", row_of(&m));

    let mut paused = status_of(TEST_CTX, Some(1));
    paused.paused = true;
    m.update(Msg::Status(Ok(Some(paused))));
    let row = row_of(&m);
    assert!(row.contains('⏸') && !row.contains('▶'), "{row:?}");
}

#[test]
fn context_name_falls_back_to_library() {
    let mut m = new_test_model();
    m.update(status(&liked_songs_uri(TEST_USERNAME), None));
    assert_eq!(m.context_name(), LIKED_SONGS_NAME);
}

#[test]
fn normalize_uris() {
    for (input, want) in [
        (
            "spotify:track:5C1KYz8GLB8sGZYTpw3LpR",
            "spotify:track:5C1KYz8GLB8sGZYTpw3LpR",
        ),
        (
            "  https://open.spotify.com/track/5C1KYz8GLB8sGZYTpw3LpR?si=abc  ",
            "spotify:track:5C1KYz8GLB8sGZYTpw3LpR",
        ),
        (
            "https://open.spotify.com/intl-de/album/0sNOF9WDwhWunNAHPD3Baj",
            "spotify:album:0sNOF9WDwhWunNAHPD3Baj",
        ),
    ] {
        assert_eq!(normalize_uri(input).as_deref(), Ok(want), "{input:?}");
    }
    for bad in [
        "",
        "foo",
        "https://example.com/track/x",
        "https://open.spotify.com/track",
    ] {
        assert!(normalize_uri(bad).is_err(), "{bad:?} must be rejected");
    }
}

#[test]
fn shuffle_and_repeat_always_shown() {
    let controls = |m: &Model| ansi::strip(&m.controls(m.status.as_ref().unwrap()));
    let mut m = new_test_model();
    let c = controls(&m);
    assert!(
        c.contains("s → in order") && c.contains("r ⟳ off"),
        "modes must show when off: {c:?}"
    );

    let cmds = key(&mut m, "s");
    assert!(
        !cmds.is_empty() && m.status.as_ref().unwrap().shuffle_context && m.note == "Shuffle on"
    );
    assert!(controls(&m).contains("s ⤮ shuffle"));
    press(&mut m, &["s"]);
    assert!(!m.status.as_ref().unwrap().shuffle_context && m.note == "Playing in order");

    for want in ["⟳ all", "⟳ track", "⟳ off"] {
        press(&mut m, &["r"]);
        let c = controls(&m);
        assert!(
            c.contains(&format!("r {want}")),
            "repeat must cycle to {want:?}, got {c:?}"
        );
    }
}

/// The cursor's background covers the whole row, past the styled parts in
/// it.
#[test]
fn the_cursor_highlights_the_whole_row() {
    let on = CURSOR.on();
    assert!(!on.is_empty(), "the cursor style sets no background");

    let m = on_liked_songs(new_test_model());
    let rows = m.render_page(80);
    let line = &rows[0]; // the cursor row
    assert!(
        line.starts_with(&on),
        "the row must start with the background: {line:?}"
    );
    let body = line
        .strip_suffix(ansi::RESET)
        .expect("the row ends with a reset");
    for (at, reset) in body.match_indices(ansi::RESET) {
        assert!(
            body[at + reset.len()..].starts_with(&on),
            "a reset inside the row ends the background at {at}"
        );
    }
    assert_eq!(ansi::width(line), 80, "the background must span the width");
    assert!(!rows[1].contains(&on), "only the cursor row is highlighted");
}

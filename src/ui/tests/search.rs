//! Searching Spotify.

use serde_json::json;

use super::daemon::FakeSearch;
use super::*;

fn search_for(m: &mut Model, q: &str) {
    key(m, "S");
    assert_eq!(m.mode, InputMode::Search, "S must ask what to search for");
    type_text(m, q);
    let cmds = key(m, "enter");
    run_all(m, cmds);
}

#[test]
fn search_shows_the_best_of_each_kind() {
    let f = FakeSearch::new(|f| f.total = 100);
    let mut m = new_test_model_with(f.client());
    search_for(&mut m, "  adele  ");

    for kind in ["tracks", "artists", "albums", "playlists"] {
        assert!(
            f.asked(&format!("{kind} 0 20")),
            "a search must ask for {kind}, asked {:?}",
            f.state().requests
        );
    }
    let crumbs = ansi::strip(&m.render_breadcrumb(100));
    assert!(crumbs.contains("Search “adele”"), "breadcrumb = {crumbs:?}");
    let want = [
        "adele tracks 0 — Adele",
        "adele tracks 1 — Adele",
        "adele tracks 2 — Adele",
        "adele tracks 3 — Adele",
        "adele tracks 4 — Adele",
        "All tracks",
        "adele artists 0",
        "adele artists 1",
        "adele artists 2",
        "All artists",
        "adele albums 0 — Adele",
        "adele albums 1 — Adele",
        "adele albums 2 — Adele",
        "All albums",
        "adele playlists 0",
        "adele playlists 1",
        "adele playlists 2",
        "All playlists",
    ];
    assert_eq!(labels(&m.rows()), want.join("|"));

    let artist = &m.rows()[6];
    let open = artist.open.as_ref().expect("an artist opens its page");
    assert_eq!(
        (open.kind, open.uri.as_str()),
        (PageKind::Tracks, "spotify:artist:0")
    );
    assert_eq!(m.rows()[14].info, "by Spotify");
}

#[test]
fn enter_on_a_found_track_plays_it() {
    let f = FakeSearch::new(|f| f.total = 10);
    let mut m = new_test_model_with(f.client());
    search_for(&mut m, "adele");
    press(&mut m, &["down"]); // tracks 1

    let cmds = key(&mut m, "enter");
    run_all(&mut m, cmds);
    assert_eq!(
        f.state().plays,
        vec![json!({"uri": "spotify:track:1"})],
        "the track plays on its own"
    );
}

#[test]
fn all_tracks_loads_more_while_scrolling() {
    let f = FakeSearch::new(|f| f.total = 60);
    let mut m = new_test_model_with(f.client());
    search_for(&mut m, "adele");
    m.page_mut().cursor = 5; // All tracks
    let cmds = key(&mut m, "enter");
    run_all(&mut m, cmds);
    assert_eq!(m.page().kind, PageKind::Search);
    assert_eq!(m.rows().len(), 20, "All tracks lists the 20 loaded");
    let info = ansi::strip(&m.render_breadcrumb(100));
    assert!(info.contains("20 of about 60"), "breadcrumb = {info:?}");

    for _ in 0..9 {
        key(&mut m, "down");
    }
    assert!(
        !f.asked("tracks 20 50"),
        "more must not load before the cursor nears the end"
    );
    let cmds = key(&mut m, "down"); // 10 from the end
    run_all(&mut m, cmds);
    assert!(
        f.asked("tracks 20 50"),
        "nearing the end loads the next results, asked {:?}",
        f.state().requests
    );
    assert_eq!(m.rows().len(), 60);
    let last = &m.rows()[59];
    assert_eq!(
        (last.index, last.label.as_str()),
        (59, "adele tracks 59 — Adele")
    );
    let info = ansi::strip(&m.render_breadcrumb(100));
    assert!(info.contains("60 of 60"), "breadcrumb = {info:?}");

    m.page_mut().cursor = 59;
    let cmds = key(&mut m, "up");
    run_all(&mut m, cmds);
    assert_eq!(
        f.state().requests.last().map(String::as_str),
        Some("tracks 20 50"),
        "all results are loaded: nothing more is asked"
    );
}

#[test]
fn search_explains_why_it_found_nothing() {
    let cases = [
        ("nothing", FakeSearch::default(), "Nothing found for “zzz”."),
        (
            "disabled",
            FakeSearch::new(|f| f.status = 404),
            "The daemon does not search: set search.enabled: true in its config and restart it.",
        ),
        (
            "rate limited",
            FakeSearch::new(|f| {
                f.status = 429;
                f.headers = vec![("Retry-After".into(), "30".into())];
            }),
            "Spotify rate limited the search; try again in 30s.",
        ),
        (
            "failing",
            FakeSearch::new(|f| f.status = 502),
            "Search failed: search tracks: 502 Bad Gateway",
        ),
    ];
    for (name, f, want) in cases {
        let mut m = new_test_model_with(f.client());
        search_for(&mut m, "zzz");
        assert_eq!(m.empty_text(), want, "{name}");
    }
}

#[test]
fn empty_search_does_nothing() {
    let f = FakeSearch::default();
    let mut m = new_test_model_with(f.client());
    search_for(&mut m, "   ");
    assert!(
        m.page().kind != PageKind::Search && f.state().requests.is_empty(),
        "a blank query must not search"
    );
}

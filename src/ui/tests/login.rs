//! A daemon that is away or still logging in.

use std::net::TcpListener;
use std::time::Duration;

use super::daemon::logging_in_daemon;
use super::*;
use crate::ui::login::conn_problem;

/// Runs one status round against client and returns the player.
fn player_text(client: Client) -> String {
    let mut m = Model::new(
        client,
        Options {
            cover: CoverMode::Off,
        },
    );
    m.update(Msg::Resize {
        width: 100,
        height: 30,
        cell_aspect: 0.0,
    });
    let fetched = m.fetch_status();
    run_all(&mut m, fetched);
    ansi::strip(&m.render_player(100).join("\n"))
}

#[test]
fn logging_in_daemon_reads_as_logging_in() {
    let text = player_text(logging_in_daemon(""));
    assert!(text.contains("logging in to Spotify"), "{text}");
}

#[test]
fn pairing_code_is_shown() {
    let text = player_text(logging_in_daemon(
        r#"{"url":"https://spotify.com/pair?code=ABC123","code":"ABC123","expires_at":"2026-09-29T20:00:00Z"}"#,
    ));
    assert!(
        text.contains("https://spotify.com/pair?code=ABC123"),
        "the pairing link must be shown:\n{text}"
    );
    assert!(
        text.contains("enter the code ABC123"),
        "the pairing code must be shown:\n{text}"
    );
    assert!(text.contains("valid until"), "{text}");
}

#[test]
fn a_code_that_does_not_expire_names_no_time() {
    let text = player_text(logging_in_daemon(
        r#"{"url":"https://spotify.com/pair","code":"ABC123","expires_at":"0001-01-01T00:00:00Z"}"#,
    ));
    assert!(
        text.contains("ABC123") && !text.contains("valid until"),
        "{text}"
    );
}

#[test]
fn conn_problems_are_told_apart() {
    // A port nobody listens on refuses the connection.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let refused = Client::new(&format!("http://{addr}")).status().unwrap_err();
    assert_eq!(
        conn_problem(&refused, false).0,
        "go-librespot is not running",
        "{refused:?}"
    );

    // A daemon that takes the connection but never answers times out.
    let hang = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = hang.local_addr().unwrap();
    let timed_out = Client::with_timeout(&format!("http://{addr}"), Duration::from_millis(50))
        .status()
        .unwrap_err();
    let (headline, hint) = conn_problem(&timed_out, false);
    assert_eq!(headline, "go-librespot does not answer", "{timed_out:?}");
    assert!(hint.contains("logging in"), "{hint}");
    drop(hang);
}

#[test]
fn session_clears_login_state() {
    let mut m = new_test_model();
    m.login_known = true;
    m.login_auth = Some(api::DeviceAuth {
        code: "X".into(),
        ..api::DeviceAuth::default()
    });
    m.update(status(TEST_CTX, Some(1)));
    assert!(
        !m.login_known && m.login_auth.is_none(),
        "a session must clear the login state"
    );
}

#[test]
fn library_reloads_once_the_daemon_has_a_session() {
    let mut m = Model::new(
        refusing(),
        Options {
            cover: CoverMode::Off,
        },
    );
    m.update(Msg::Resize {
        width: 100,
        height: 30,
        cell_aspect: 0.0,
    });
    m.update(Msg::Status(Ok(None))); // reachable, no session yet
    m.update(Msg::Playlists(Err(ApiError::NoSession)));
    m.update(Msg::Albums(Ok(vec![])));

    let cmds = m.update(status(TEST_CTX, Some(1)));
    assert!(
        !cmds.is_empty() && m.library.playlists_state.loading,
        "the failed playlists must load again once a session appears"
    );
    assert!(
        !m.library.albums_state.loading,
        "listings that loaded must not load again"
    );

    m.update(status(TEST_CTX, Some(2)));
    m.library.playlists_state.loading = false;
    assert!(
        !m.retry_failed_library().is_empty(),
        "retry_failed_library still sees the failed listing"
    );
}

#[test]
fn the_built_in_player_names_spotify_not_a_daemon() {
    let (headline, hint) = conn_problem(&ApiError::Other("connecting: refused".into()), true);
    assert!(
        headline.contains("Spotify") && headline.contains("refused"),
        "{headline}"
    );
    assert!(!headline.contains("go-librespot") && !hint.contains("daemon"));
}

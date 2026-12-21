//! A daemon that cannot be reached, or has no Spotify session yet.

use chrono::Local;

use super::view::{ACCENT, MUTED, SUBTLE, TITLE};
use super::{Cmds, Model, Msg, run};
use crate::api::ApiError;

impl Model {
    /// Asks a daemon without a session how its login stands: whether it is
    /// ready, and which pairing code, if any, it waits on.
    pub(super) fn fetch_login(&self) -> Cmds {
        let c = self.client.clone();
        run(move || {
            Msg::Login(c.ready().and_then(|ready| {
                let auth = c.auth_code()?;
                Ok((ready, auth))
            }))
        })
    }

    /// Explains a daemon that answers but has no Spotify session.
    pub(super) fn login_lines(&self) -> Vec<String> {
        if let Some(a) = self.login_auth.as_ref().filter(|a| a.code.is_empty()) {
            return vec![
                MUTED.render("Log in to Spotify in your browser. If it did not open, go to ")
                    + &ACCENT.render(&a.url),
                SUBTLE.render("respot continues by itself once you are logged in."),
            ];
        }
        if let Some(a) = &self.login_auth {
            let mut second =
                MUTED.render("and, if asked, enter the code ") + &TITLE.render(&a.code);
            // The daemon writes year 1 for a code that does not expire.
            if let Some(at) = a.expires_at.filter(|at| at.timestamp() > 0) {
                let until = at.with_timezone(&Local).format("%-I:%M%p");
                second += &SUBTLE.render(&format!(" (valid until {until})"));
            }
            return vec![
                MUTED.render("Connect go-librespot to Spotify: open ") + &ACCENT.render(&a.url),
                second,
            ];
        }
        if self.client.is_embedded() {
            return vec![
                MUTED.render("Connecting to Spotify …"),
                SUBTLE.render("Set RESPOT_LOG to a file name to see what happens."),
            ];
        }
        if self.login_known && !self.login_ready {
            return vec![
                MUTED.render("go-librespot is logging in to Spotify …"),
                SUBTLE.render(
                    "It connects on its own once Spotify answers; see its log if this takes long.",
                ),
            ];
        }
        vec![
            MUTED.render("No active Spotify session."),
            SUBTLE.render("Select this device in a Spotify app to start."),
        ]
    }
}

/// Says in words why the daemon cannot be talked to: a headline and a hint.
pub(super) fn conn_problem(err: &ApiError, embedded: bool) -> (String, String) {
    if embedded {
        return (
            format!("No connection to Spotify: {err}"),
            "Retrying by itself.".into(),
        );
    }
    match err {
        ApiError::Refused(_) => (
            "go-librespot is not running".into(),
            "Start the daemon; retrying every few seconds.".into(),
        ),
        ApiError::Timeout(_) => (
            "go-librespot does not answer".into(),
            "It may still be logging in to Spotify; retrying every few seconds.".into(),
        ),
        _ => (
            format!("Cannot reach go-librespot: {err}"),
            "Retrying every few seconds.".into(),
        ),
    }
}

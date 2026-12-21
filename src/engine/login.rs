//! Logging in to Spotify in the browser: OAuth's authorization code flow
//! with PKCE, the redirect caught on a loopback port.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::api::{DeviceAuth, query_escape};

const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
/// The ports the redirect may arrive on; the first free one is taken.
const REDIRECT_PORTS: [u16; 3] = [5588, 8898, 43019];
/// How long the user has to finish in the browser.
const LOGIN_TTL: Duration = Duration::from_secs(10 * 60);
/// What the session may do. Playing needs "streaming"; the rest serves the
/// library, the playlists and the Connect state.
const SCOPES: &[&str] = &[
    "streaming",
    "app-remote-control",
    "playlist-modify",
    "playlist-modify-private",
    "playlist-modify-public",
    "playlist-read",
    "playlist-read-collaborative",
    "playlist-read-private",
    "user-follow-modify",
    "user-follow-read",
    "user-library-modify",
    "user-library-read",
    "user-modify",
    "user-modify-playback-state",
    "user-modify-private",
    "user-personalized",
    "user-read-currently-playing",
    "user-read-email",
    "user-read-playback-position",
    "user-read-playback-state",
    "user-read-private",
    "user-read-recently-played",
    "user-top-read",
];
const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>respot</title>\
<body style=\"font-family:sans-serif;margin:3em\"><h2>respot is logged in.</h2>\
<p>You can close this tab.</p>";
const FAILED_PAGE: &str = "<!doctype html><meta charset=utf-8><title>respot</title>\
<body style=\"font-family:sans-serif;margin:3em\"><h2>The login did not work.</h2>\
<p>Go back to respot and try again.</p>";

/// A login the user has yet to finish in the browser.
pub struct Pending {
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
    client_id: String,
    /// Spotify's login page for this request.
    authorize_url: String,
    /// What the UI shows while it waits: a short local address that leads
    /// on to Spotify's long one.
    pub auth: DeviceAuth,
}

/// Opens the port for the redirect and says where the user has to go.
pub fn begin(client_id: &str) -> Result<Pending, String> {
    let (listener, port) = REDIRECT_PORTS
        .iter()
        .find_map(|&port| {
            TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port)))
                .ok()
                .map(|l| (l, port))
        })
        .ok_or("no free port for the Spotify login")?;
    let redirect = format!("http://127.0.0.1:{port}/login");
    let verifier = random_token(48);
    let state = random_token(16);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let url = format!(
        "{AUTHORIZE_URL}?response_type=code&client_id={}&redirect_uri={}&scope={}\
         &code_challenge_method=S256&code_challenge={challenge}&state={state}",
        query_escape(client_id),
        query_escape(&redirect),
        query_escape(&SCOPES.join(" ")),
    );
    let expires_at = Utc::now() + LOGIN_TTL;
    Ok(Pending {
        listener,
        redirect,
        verifier,
        state,
        client_id: client_id.to_string(),
        authorize_url: url,
        auth: DeviceAuth {
            url: format!("http://127.0.0.1:{port}/"),
            code: String::new(),
            expires_at: Some(expires_at),
        },
    })
}

impl Pending {
    /// Waits for the browser to come back and trades the code for an access
    /// token. It blocks; run it off the async runtime.
    pub fn finish(self) -> Result<String, String> {
        let deadline = std::time::Instant::now() + LOGIN_TTL;
        self.listener
            .set_nonblocking(true)
            .map_err(|e| e.to_string())?;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                    let mut line = String::new();
                    if BufReader::new(&stream).read_line(&mut line).is_err() {
                        continue;
                    }
                    let target = line.split_whitespace().nth(1).unwrap_or("");
                    if target == "/" {
                        let _ = write!(
                            &stream,
                            "HTTP/1.1 302 Found\r\nlocation: {}\r\ncontent-length: 0\r\n\
                             connection: close\r\n\r\n",
                            self.authorize_url
                        );
                        continue;
                    }
                    // Browsers also ask for /favicon.ico; only /login counts.
                    let Some(query) = target.strip_prefix("/login?") else {
                        respond(&stream, "404 Not Found", "");
                        continue;
                    };
                    let code = self.code_of(query);
                    let page = if code.is_ok() { DONE_PAGE } else { FAILED_PAGE };
                    respond(&stream, "200 OK", page);
                    return self.exchange(&code?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() > deadline {
                        return Err("the Spotify login timed out".into());
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
                Err(e) => return Err(format!("waiting for the Spotify login: {e}")),
            }
        }
    }

    /// Reads the authorization code out of the redirect's query.
    fn code_of(&self, query: &str) -> Result<String, String> {
        let mut code = None;
        let mut state = None;
        let mut error = None;
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            match key {
                "code" => code = Some(value.to_string()),
                "state" => state = Some(value.to_string()),
                "error" => error = Some(value.to_string()),
                _ => {}
            }
        }
        if let Some(error) = error {
            return Err(format!("Spotify refused the login: {error}"));
        }
        if state.as_deref() != Some(self.state.as_str()) {
            return Err("the Spotify login answered for another request".into());
        }
        code.ok_or_else(|| "the Spotify login carried no code".into())
    }

    fn exchange(&self, code: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .build()
            .into();
        let mut resp = agent
            .post(TOKEN_URL)
            .send_form([
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", self.redirect.as_str()),
                ("client_id", self.client_id.as_str()),
                ("code_verifier", self.verifier.as_str()),
            ])
            .map_err(|e| format!("trading the login code for a token: {e}"))?;
        let token: Token = resp
            .body_mut()
            .read_json()
            .map_err(|e| format!("reading Spotify's token: {e}"))?;
        Ok(token.access_token)
    }
}

fn respond(mut stream: &std::net::TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Returns n random bytes as URL-safe text.
fn random_token(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    fn get(port: u16, target: &str) -> String {
        let mut conn = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(conn, "GET {target} HTTP/1.1\r\nhost: x\r\n\r\n").unwrap();
        let mut answer = String::new();
        conn.read_to_string(&mut answer).unwrap();
        answer
    }

    fn port_of(p: &Pending) -> u16 {
        p.listener.local_addr().unwrap().port()
    }

    #[test]
    fn the_url_carries_the_challenge_of_the_verifier() {
        let p = begin("client").unwrap();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(p.verifier.as_bytes()));
        assert!(p.authorize_url.starts_with(AUTHORIZE_URL));
        assert!(
            p.authorize_url
                .contains(&format!("code_challenge={challenge}"))
        );
        assert!(p.authorize_url.contains(&format!("state={}", p.state)));
        assert!(p.authorize_url.contains("client_id=client"));
        assert_eq!(p.auth.url, format!("http://127.0.0.1:{}/", port_of(&p)));
        assert!(p.auth.code.is_empty());
    }

    #[test]
    fn a_redirect_for_another_request_is_refused() {
        let p = begin("client").unwrap();
        let port = port_of(&p);
        let waiter = std::thread::spawn(move || p.finish());
        assert!(get(port, "/favicon.ico").starts_with("HTTP/1.1 404"));
        let lead = get(port, "/");
        assert!(lead.starts_with("HTTP/1.1 302"), "{lead}");
        assert!(
            lead.contains(&format!("location: {AUTHORIZE_URL}?")),
            "{lead}"
        );
        let answer = get(port, "/login?code=abc&state=forged");
        assert!(answer.contains("did not work"));
        let err = waiter.join().unwrap().unwrap_err();
        assert!(err.contains("another request"), "{err}");
    }

    #[test]
    fn a_denied_login_says_so() {
        let p = begin("client").unwrap();
        let port = port_of(&p);
        let state = p.state.clone();
        let waiter = std::thread::spawn(move || p.finish());
        get(port, &format!("/login?error=access_denied&state={state}"));
        let err = waiter.join().unwrap().unwrap_err();
        assert!(err.contains("access_denied"), "{err}");
    }
}

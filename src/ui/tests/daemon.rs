//! Stand-ins for the go-librespot daemon.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use serde_json::{Value, json};

use crate::api::Client;

/// A request as a fake daemon sees it.
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    /// The JSON body, null without one.
    pub body: Value,
}

/// What a fake daemon answers.
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

impl Reply {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            body: String::new(),
            headers: Vec::new(),
        }
    }

    pub fn json(body: Value) -> Self {
        Self {
            body: body.to_string(),
            ..Self::status(200)
        }
    }

    /// The status when it is set, else an empty 200.
    pub fn status_or_ok(status: u16) -> Self {
        Self::status(if status == 0 { 200 } else { status })
    }
}

fn unescape(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 2;
            }
            (b'+', _) => out.push(b' '),
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Serves HTTP on a local port for as long as the tests run and returns the
/// base URL.
pub fn serve(handler: impl Fn(&Request) -> Reply + Send + 'static) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("listen on a local port");
    let base = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        for mut incoming in server.incoming_requests() {
            let mut body = String::new();
            let _ = incoming.as_reader().read_to_string(&mut body);
            let url = incoming.url().to_string();
            let (path, query) = url.split_once('?').unwrap_or((&url, ""));
            let request = Request {
                method: incoming.method().to_string(),
                path: path.to_string(),
                query: query
                    .split('&')
                    .filter_map(|pair| pair.split_once('='))
                    .map(|(k, v)| (unescape(k), unescape(v)))
                    .collect(),
                body: serde_json::from_str(&body).unwrap_or(Value::Null),
            };
            let reply = handler(&request);
            let mut response =
                tiny_http::Response::from_string(reply.body).with_status_code(reply.status);
            for (name, value) in reply.headers {
                response.add_header(
                    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap(),
                );
            }
            let _ = incoming.respond(response);
        }
    });
    base
}

/// What a FakeDaemon answers and what it was asked.
#[derive(Default)]
pub struct DaemonState {
    /// Each request as "METHOD path" with its body.
    pub requests: Vec<(String, Value)>,
    pub contained: bool,
    /// Answer /library/playlists/contains like an old daemon.
    pub no_contain: bool,
    /// The status for remove_track, 0 for OK.
    pub remove_err: u16,
    /// The status for /library/playlists/remove, 0 for OK.
    pub delete_err: u16,
    /// The status for /library/playlists/create, 0 for OK.
    pub create_err: u16,
    /// The status for /player/play, 0 for OK.
    pub play_err: u16,
    /// The status for /player/update_list, 0 for OK.
    pub update_err: u16,
    /// The answer to /player/queue.
    pub queue: Value,
}

/// Answers the playlist and player endpoints and records what it was asked.
#[derive(Default, Clone)]
pub struct FakeDaemon(Arc<Mutex<DaemonState>>);

impl FakeDaemon {
    pub fn new(configure: impl FnOnce(&mut DaemonState)) -> Self {
        let daemon = Self::default();
        configure(&mut daemon.state());
        daemon
    }

    pub fn state(&self) -> MutexGuard<'_, DaemonState> {
        self.0.lock().unwrap()
    }

    pub fn client(&self) -> Client {
        let daemon = self.clone();
        Client::new(&serve(move |r| {
            let mut f = daemon.state();
            f.requests
                .push((format!("{} {}", r.method, r.path), r.body.clone()));
            match r.path.as_str() {
                "/library/playlists/contains" if f.no_contain => Reply::status(404),
                "/library/playlists/contains" => {
                    let uri = r.query.get("uris").cloned().unwrap_or_default();
                    Reply::json(json!({"items": [{"uri": uri, "contained": f.contained}]}))
                }
                "/library/playlists/remove_track" => Reply::status_or_ok(f.remove_err),
                "/library/playlists/remove" => Reply::status_or_ok(f.delete_err),
                "/library/playlists/create" if f.create_err != 0 => Reply::status(f.create_err),
                "/library/playlists/create" => Reply::json(json!({"uri": "spotify:playlist:new"})),
                "/player/queue" => Reply::json(f.queue.clone()),
                "/player/update_list" => Reply::status_or_ok(f.update_err),
                "/player/play" => Reply::status_or_ok(f.play_err),
                _ => Reply::status(200),
            }
        }))
    }

    /// The body of the first request for path, if there was one.
    pub fn asked(&self, path: &str) -> Option<Value> {
        let suffix = format!(" {path}");
        self.state()
            .requests
            .iter()
            .find(|(r, _)| r.ends_with(&suffix))
            .map(|(_, body)| body.clone())
    }

    /// How many requests there were for path.
    pub fn count(&self, path: &str) -> usize {
        let suffix = format!(" {path}");
        self.state()
            .requests
            .iter()
            .filter(|(r, _)| r.ends_with(&suffix))
            .count()
    }

    /// Forgets the requests so far.
    pub fn forget(&self) {
        self.state().requests.clear();
    }
}

/// What a FakeSearch answers and what it was asked.
#[derive(Default)]
pub struct SearchState {
    /// How many results there are of each kind.
    pub total: usize,
    /// When set, the answer instead of results.
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Each search as "kind offset limit".
    pub requests: Vec<String>,
    /// The bodies of the /player/play requests.
    pub plays: Vec<Value>,
}

/// Answers /search/* with numbered results and records the requests.
#[derive(Default, Clone)]
pub struct FakeSearch(Arc<Mutex<SearchState>>);

impl FakeSearch {
    pub fn new(configure: impl FnOnce(&mut SearchState)) -> Self {
        let search = Self::default();
        configure(&mut search.state());
        search
    }

    pub fn state(&self) -> MutexGuard<'_, SearchState> {
        self.0.lock().unwrap()
    }

    pub fn asked(&self, request: &str) -> bool {
        self.state().requests.iter().any(|r| r == request)
    }

    pub fn client(&self) -> Client {
        let search = self.clone();
        Client::new(&serve(move |r| {
            let mut f = search.state();
            if r.path == "/player/play" {
                f.plays.push(r.body.clone());
                return Reply::status(200);
            }
            let Some(kind) = r.path.strip_prefix("/search/") else {
                return Reply::status(200);
            };
            let number = |name: &str| {
                r.query
                    .get(name)
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0)
            };
            let (offset, limit) = (number("offset"), number("limit"));
            f.requests.push(format!("{kind} {offset} {limit}"));
            if f.status != 0 {
                return Reply {
                    headers: f.headers.clone(),
                    ..Reply::status(f.status)
                };
            }
            let q = r.query.get("q").cloned().unwrap_or_default();
            let items: Vec<Value> = (offset..(offset + limit).min(f.total))
                .map(|i| {
                    json!({
                        "uri": format!("spotify:{}:{i}", kind.trim_end_matches('s')),
                        "name": format!("{q} {kind} {i}"),
                        "artist_names": ["Adele"],
                        "duration": 1000,
                        "owner_username": "spotify",
                    })
                })
                .collect();
            Reply::json(json!({"total": f.total, "offset": offset, "limit": limit, "items": items}))
        }))
    }
}

/// Answers like a daemon that is still logging in: / is not ready, /status
/// has no session and /auth/code has the given body (none when empty).
pub fn logging_in_daemon(auth_body: &'static str) -> Client {
    Client::new(&serve(move |r| match r.path.as_str() {
        "/" => Reply::json(json!({"playback_ready": false})),
        "/auth/code" if !auth_body.is_empty() => Reply {
            body: auth_body.to_string(),
            ..Reply::status(200)
        },
        _ => Reply::status(204),
    }))
}

/// Serves body for every request and returns the base URL.
pub fn serve_bytes(body: Vec<u8>) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("listen on a local port");
    let base = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        for incoming in server.incoming_requests() {
            let _ = incoming.respond(tiny_http::Response::from_data(body.clone()));
        }
    });
    base
}

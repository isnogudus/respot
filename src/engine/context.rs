//! Track listings of contexts: which tracks a playlist, an album or the
//! liked songs hold, with their metadata filled in as it arrives.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use librespot_core::Session;
use librespot_protocol::context_page::ContextPage;

use super::wire::Fail;
use super::{Engine, Inner, library, meta};
use crate::api::{ApiError, ContextTrackItem, ContextTracks};

/// How many tracks of a context are listed.
const MAX_TRACKS: usize = 4096;
/// How many pages of a context are followed.
const MAX_PAGES: usize = 256;
/// How long a listing is taken to be current.
const LIST_TTL: Duration = Duration::from_secs(5 * 60);
/// The pause between two metadata requests of one listing. Asking faster
/// is how a client earns a rate limit.
const SWEEP_PAUSE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Listing {
    /// The context's tracks; None until they were first enumerated.
    uris: Option<Arc<Vec<String>>>,
    at: Option<Instant>,
    enumerating: bool,
    sweeping: bool,
    /// Why the last enumeration failed; handed out once.
    failed: Option<String>,
    /// Counts the writes that changed the context.
    changes: u64,
}

impl Listing {
    /// Whether the context has to be read again: it was never read, a write
    /// changed it, or the listing is old.
    fn is_stale(&self) -> bool {
        self.at.is_none_or(|at| at.elapsed() > LIST_TTL)
    }
}

/// The listings asked for so far, by context uri.
#[derive(Default)]
pub struct Contexts {
    lists: Mutex<HashMap<String, Listing>>,
}

impl Contexts {
    /// Makes the next request for uri read the context again.
    pub fn invalidate(&self, uri: &str) {
        if let Some(listing) = self.lists.lock().unwrap().get_mut(uri) {
            listing.at = None;
            listing.changes += 1;
        }
    }
}

impl Contexts {
    fn changes(&self, uri: &str) -> u64 {
        let lists = self.lists.lock().unwrap();
        lists.get(uri).map_or(0, |listing| listing.changes)
    }
}

impl Engine {
    /// Lists a context's tracks from what is known and fetches the rest in
    /// the background; poll until the listing is complete.
    pub fn context_tracks(&self, uri: &str) -> Result<ContextTracks, ApiError> {
        let live = self.inner.live().ok_or(ApiError::NoSession)?;
        let inner = &self.inner;

        let (uris, enumerate, sweep, stale) = {
            let mut lists = inner.contexts.lists.lock().unwrap();
            let listing = lists.entry(uri.to_string()).or_default();
            if let Some(failed) = listing.failed.take() {
                return Err(ApiError::Other(failed));
            }
            let stale = listing.is_stale();
            let enumerate = stale && !listing.enumerating;
            listing.enumerating |= enumerate;
            let complete = listing
                .uris
                .as_ref()
                .is_some_and(|uris| inner.meta.known(uris) >= uris.len());
            let sweep = listing.uris.is_some() && !complete && !listing.sweeping;
            listing.sweeping |= sweep;
            (listing.uris.clone(), enumerate, sweep, stale)
        };

        if enumerate {
            self.rt.spawn(enumerate_job(
                inner.clone(),
                live.session.clone(),
                uri.to_string(),
            ));
        }
        if sweep {
            self.rt.spawn(sweep_job(
                inner.clone(),
                live.session.clone(),
                uri.to_string(),
            ));
        }

        let Some(uris) = uris else {
            return Ok(ContextTracks {
                uri: uri.to_string(),
                ..Default::default()
            });
        };
        let tracks: Vec<ContextTrackItem> = uris
            .iter()
            .map(|u| ContextTrackItem {
                uri: u.clone(),
                // An entry Spotify knows nothing about is listed by its
                // uri alone.
                track: inner.meta.get(u).filter(|t| !t.name.is_empty()),
            })
            .collect();
        Ok(ContextTracks {
            uri: uri.to_string(),
            // What is known of a context that is being read again is its
            // old listing. Calling that ready would have the UI take it for
            // the new one and stop asking: a track just added to Liked
            // Songs would stay in a list filtered by them.
            ready: !stale,
            length: uris.len(),
            cached: inner.meta.known(&uris),
            tracks,
        })
    }
}

/// Reads which tracks a context holds.
async fn enumerate_job(inner: Arc<Inner>, session: Session, uri: String) {
    let changes = inner.contexts.changes(&uri);
    let result = enumerate(&inner, &session, &uri).await;
    let sweep = {
        let mut lists = inner.contexts.lists.lock().unwrap();
        let listing = lists.entry(uri.clone()).or_default();
        listing.enumerating = false;
        match result {
            Ok(uris) => {
                listing.uris = Some(Arc::new(uris));
                // A write that came while the context was read may be
                // missing from what was read: it stays stale.
                listing.at = (listing.changes == changes).then(Instant::now);
                let sweep = !listing.sweeping;
                listing.sweeping = true;
                sweep
            }
            Err(fail) => {
                log::warn!("listing {uri}: {fail:?}");
                listing.failed = Some(fail.into_api("listing the tracks").to_string());
                false
            }
        }
    };
    inner.emit("context", serde_json::json!({ "uri": uri }));
    if sweep {
        sweep_job(inner, session, uri).await;
    }
}

/// Fetches the metadata a listing still lacks, batch by batch.
async fn sweep_job(inner: Arc<Inner>, session: Session, uri: String) {
    loop {
        let uris = inner
            .contexts
            .lists
            .lock()
            .unwrap()
            .get(&uri)
            .and_then(|listing| listing.uris.clone());
        let Some(uris) = uris else { break };
        match inner.meta.fetch_some(&session, &uris).await {
            Ok(true) => tokio::time::sleep(SWEEP_PAUSE).await,
            Ok(false) => break,
            Err(e) => {
                log::warn!("{e}");
                break;
            }
        }
    }
    if let Some(listing) = inner.contexts.lists.lock().unwrap().get_mut(&uri) {
        listing.sweeping = false;
    }
}

async fn enumerate(inner: &Inner, session: &Session, uri: &str) -> Result<Vec<String>, Fail> {
    // Spotify's context service drops podcast episodes from playlists; the
    // playlist service lists them all.
    if let Some(id) = library::playlist_id(uri) {
        match library::playlist_contents(session, &library::playlist_path(id), true).await {
            Ok(contents) => {
                if !contents.name.is_empty() {
                    inner.name(uri, &contents.name);
                }
                return Ok(playable(contents.uris));
            }
            Err(fail) => log::warn!("playlist service for {uri}: {fail:?}"),
        }
    }

    let context = session.spclient().get_context(uri).await?;
    if let Some(name) = context.metadata.get("context_description") {
        inner.name(uri, name);
    }
    let mut uris = Vec::new();
    let mut pages = 0;
    for page in &context.pages {
        let mut page = page.clone();
        loop {
            pages += 1;
            // A page may come as a link alone.
            if page.tracks.is_empty() && !page.page_url().is_empty() {
                page = fetch_page(session, page.page_url()).await?;
            }
            for track in &page.tracks {
                let track_uri = if track.uri().is_empty() {
                    meta::uri_of("track", track.gid())
                } else {
                    track.uri().to_string()
                };
                uris.push(track_uri);
            }
            if uris.len() >= MAX_TRACKS || pages >= MAX_PAGES || page.next_page_url().is_empty() {
                break;
            }
            page = fetch_page(session, page.next_page_url()).await?;
        }
        if uris.len() >= MAX_TRACKS || pages >= MAX_PAGES {
            break;
        }
    }
    Ok(playable(uris))
}

async fn fetch_page(session: &Session, url: &str) -> Result<ContextPage, Fail> {
    let body = session.spclient().get_next_page(url).await?;
    let text = String::from_utf8_lossy(&body);
    protobuf_json_mapping::parse_from_str::<ContextPage>(&text)
        .map_err(|e| Fail::Other(format!("unreadable context page: {e}")))
}

/// Keeps what can be played and named: tracks and episodes.
fn playable(uris: Vec<String>) -> Vec<String> {
    uris.into_iter()
        .filter(|u| u.starts_with("spotify:track:") || u.starts_with("spotify:episode:"))
        .take(MAX_TRACKS)
        .collect()
}

impl Inner {
    fn name(&self, uri: &str, name: &str) {
        self.names
            .lock()
            .unwrap()
            .insert(uri.to_string(), name.to_string());
    }
}

/// Finds out what the playing context is called.
pub async fn learn_name(inner: &Inner, session: &Session, uri: &str) {
    if inner.names.lock().unwrap().contains_key(uri) {
        return;
    }
    let name = if let Some(id) = library::playlist_id(uri) {
        library::playlist_name(session, id).await.ok()
    } else {
        session
            .spclient()
            .get_context(uri)
            .await
            .ok()
            .and_then(|c| c.metadata.get("context_description").cloned())
    };
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        inner.name(uri, &name);
        inner.emit("state", serde_json::Value::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tracks_and_episodes_are_listed() {
        let got = playable(
            [
                "spotify:track:a",
                "spotify:local:b",
                "spotify:episode:c",
                "",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        );
        assert_eq!(got, ["spotify:track:a", "spotify:episode:c"]);
    }

    #[test]
    fn invalidating_makes_a_listing_stale() {
        let contexts = Contexts::default();
        contexts.lists.lock().unwrap().insert(
            "spotify:playlist:x".into(),
            Listing {
                uris: Some(Arc::new(vec![])),
                at: Some(Instant::now()),
                ..Default::default()
            },
        );
        contexts.invalidate("spotify:playlist:x");
        contexts.invalidate("spotify:playlist:unknown");
        assert_eq!(contexts.changes("spotify:playlist:x"), 1);
        let lists = contexts.lists.lock().unwrap();
        assert!(lists["spotify:playlist:x"].at.is_none());
        assert!(lists["spotify:playlist:x"].uris.is_some());
        // The UI must not take the old listing for the new one.
        assert!(lists["spotify:playlist:x"].is_stale());
    }
}

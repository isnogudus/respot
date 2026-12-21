//! Search, through the persisted GraphQL queries of Spotify's own clients.

use std::time::Duration;

use serde_json::{Value, json};

use super::Engine;
use super::wire::{self, Fail};
use crate::api::{ApiError, LibraryAlbum, LibraryArtist, Page, SearchPlaylist, Track};

type Result<T> = std::result::Result<T, ApiError>;

const MAX_QUERY_CHARS: usize = 200;
/// Spotify pages no further than this.
const MAX_RESULTS: usize = 1000;
/// How often an answer without data is asked for again, and after how long.
const EMPTY_RETRIES: usize = 2;
const EMPTY_RETRY_PAUSE: Duration = Duration::from_millis(250);
/// How long to stay away when Spotify throttles without saying for how long.
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(10);
/// The cover width asked for.
const COVER_WIDTH: i64 = 300;

/// One kind of search: its query, the hash Spotify knows it by, and where
/// the hits are in the answer.
struct Kind {
    operation: &'static str,
    hash: &'static str,
    node: &'static str,
    typename: &'static str,
    /// Whether a hit is wrapped in `{item: ..}`.
    wrapped: bool,
}

const TRACKS: Kind = Kind {
    operation: "searchTracks",
    hash: "b02683192a98dde7966b5e6655a79eeb62713eab703eda9902c932818dd52751",
    node: "tracksV2",
    typename: "Track",
    wrapped: true,
};
const ALBUMS: Kind = Kind {
    operation: "searchAlbums",
    hash: "202cb3305e31e5a0767ba7925f28bd728cf8f8b0217e6da43909056071cd70e9",
    node: "albumsV2",
    typename: "Album",
    wrapped: false,
};
const ARTISTS: Kind = Kind {
    operation: "searchArtists",
    hash: "7bf95d754fdbe32c8b161fbbe54d1ae50974900df4dce4c8f1afcbcad153224d",
    node: "artists",
    typename: "Artist",
    wrapped: false,
};
const PLAYLISTS: Kind = Kind {
    operation: "searchPlaylists",
    hash: "d520014e748f9ea44f7707d8df1819867ac1205e8b7f3e28f22fe5fc858921b1",
    node: "playlists",
    typename: "Playlist",
    wrapped: false,
};

impl Engine {
    pub fn search_tracks(&self, q: &str, offset: usize, limit: usize) -> Result<Page<Track>> {
        self.search(&TRACKS, q, offset, limit, track_of)
    }

    pub fn search_albums(
        &self,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<LibraryAlbum>> {
        self.search(&ALBUMS, q, offset, limit, album_of)
    }

    pub fn search_artists(
        &self,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<LibraryArtist>> {
        self.search(&ARTISTS, q, offset, limit, artist_of)
    }

    pub fn search_playlists(
        &self,
        q: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<SearchPlaylist>> {
        self.search(&PLAYLISTS, q, offset, limit, playlist_of)
    }

    fn search<T>(
        &self,
        kind: &'static Kind,
        q: &str,
        offset: usize,
        limit: usize,
        convert: fn(&Value) -> T,
    ) -> Result<Page<T>> {
        let q = q.trim().to_string();
        if q.is_empty() || q.chars().count() > MAX_QUERY_CHARS || offset + limit > MAX_RESULTS {
            return Err(ApiError::SearchQuery);
        }
        self.with_live(|_, live| async move {
            let body = json!({
                "variables": {
                    "searchTerm": q,
                    "offset": offset,
                    "limit": limit,
                    "includeEpisodeContentRatingsV2": true,
                    "numberOfTopResults": 20,
                    "includeAudiobooks": true,
                    "includePreReleases": false,
                    "includeAuthors": true,
                },
                "operationName": kind.operation,
                "extensions": {"persistedQuery": {"version": 1, "sha256Hash": kind.hash}},
            });
            let mut tries = 0;
            let node = loop {
                tries += 1;
                let answer = wire::pathfinder(&live.session, &body)
                    .await
                    .map_err(search_error)?;
                let answer: Value = serde_json::from_slice(&answer)
                    .map_err(|e| ApiError::Other(format!("search: unreadable answer: {e}")))?;
                let node = &answer["data"]["searchV2"][kind.node];
                if !node.is_null() {
                    break node.clone();
                }
                // Spotify now and then answers with no data at all and has
                // it a moment later.
                if answer["data"].is_null() || tries > EMPTY_RETRIES {
                    let why = answer["errors"][0]["message"]
                        .as_str()
                        .unwrap_or("no results came back");
                    return Err(ApiError::Other(format!("search: {why}")));
                }
                tokio::time::sleep(EMPTY_RETRY_PAUSE).await;
            };
            Ok(page_of(kind, &node, offset, convert))
        })
    }
}

fn search_error(fail: Fail) -> ApiError {
    match fail {
        Fail::RateLimited => ApiError::SearchRateLimited(DEFAULT_RETRY_AFTER),
        Fail::Outdated => {
            ApiError::Other("search: Spotify changed its search; respot needs an update".into())
        }
        other => other.into_api("search"),
    }
}

/// Reads one page of hits. Hits that are no longer there, or of another
/// kind, are left out.
fn page_of<T>(kind: &Kind, node: &Value, offset: usize, convert: fn(&Value) -> T) -> Page<T> {
    let raw = node["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let items = raw
        .iter()
        .map(|hit| if kind.wrapped { &hit["item"] } else { hit })
        .filter(|hit| {
            hit["data"]["__typename"] == kind.typename || hit["__typename"] == kind.typename
        })
        .map(|hit| &hit["data"])
        .filter(|data| data["uri"].as_str().is_some_and(|uri| !uri.is_empty()))
        .map(convert)
        .collect();
    let total = match node["pagingInfo"]["nextOffset"].as_u64() {
        None => offset + raw.len(),
        Some(next) => (node["totalCount"].as_u64().unwrap_or(0))
            .max(next + 1)
            .min(MAX_RESULTS as u64) as usize,
    };
    Page { total, items }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// Picks the image whose width is closest to the one wanted.
fn image_of(sources: &Value) -> Option<String> {
    sources
        .as_array()?
        .iter()
        .filter(|s| s["url"].as_str().is_some_and(|url| !url.is_empty()))
        .min_by_key(|s| match s["width"].as_i64() {
            Some(width) => ((width - COVER_WIDTH).abs(), -width),
            None => (i64::MAX, 0),
        })
        .map(|s| text(&s["url"]))
}

fn artists_of(data: &Value) -> (Vec<String>, Vec<String>) {
    let artists = data["artists"]["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    (
        artists
            .iter()
            .map(|a| text(&a["profile"]["name"]))
            .collect(),
        artists.iter().map(|a| text(&a["uri"])).collect(),
    )
}

fn track_of(data: &Value) -> Track {
    let (artist_names, artist_uris) = artists_of(data);
    let album = &data["albumOfTrack"];
    Track {
        uri: text(&data["uri"]),
        name: text(&data["name"]),
        artist_names,
        artist_uris,
        album_name: text(&album["name"]),
        album_uri: text(&album["uri"]),
        album_cover_url: image_of(&album["coverArt"]["sources"]),
        duration: data["duration"]["totalMilliseconds"].as_i64().unwrap_or(0),
        ..Default::default()
    }
}

fn album_of(data: &Value) -> LibraryAlbum {
    LibraryAlbum {
        uri: text(&data["uri"]),
        name: text(&data["name"]),
        artist_names: artists_of(data).0,
        year: data["date"]["year"].as_i64().unwrap_or(0),
    }
}

fn artist_of(data: &Value) -> LibraryArtist {
    LibraryArtist {
        uri: text(&data["uri"]),
        name: text(&data["profile"]["name"]),
    }
}

fn playlist_of(data: &Value) -> SearchPlaylist {
    SearchPlaylist {
        uri: text(&data["uri"]),
        name: text(&data["name"]),
        owner_username: text(&data["ownerV2"]["data"]["username"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_hits_are_unwrapped_and_gaps_skipped() {
        let node = json!({
            "totalCount": 5000,
            "pagingInfo": {"nextOffset": 20},
            "items": [
                {"item": {"__typename": "TrackResponseWrapper", "data": {
                    "__typename": "Track", "uri": "spotify:track:a", "name": "A",
                    "duration": {"totalMilliseconds": 1000},
                    "albumOfTrack": {"uri": "spotify:album:x", "name": "X", "coverArt": {"sources": [
                        {"url": "small", "width": 64}, {"url": "mid", "width": 300},
                        {"url": "big", "width": 640}]}},
                    "artists": {"items": [{"uri": "spotify:artist:b", "profile": {"name": "B"}}]}}}},
                {"item": {"__typename": "TrackResponseWrapper", "data": {"__typename": "NotFound"}}},
                {"item": {"data": {"__typename": "Track", "name": "no uri"}}},
            ],
        });
        let page = page_of(&TRACKS, &node, 0, track_of);
        assert_eq!(page.total, 1000);
        assert_eq!(page.items.len(), 1);
        let t = &page.items[0];
        assert_eq!(
            (t.uri.as_str(), t.name.as_str(), t.duration),
            ("spotify:track:a", "A", 1000)
        );
        assert_eq!(t.artist_names, ["B"]);
        assert_eq!(t.artist_uris, ["spotify:artist:b"]);
        assert_eq!(t.album_uri, "spotify:album:x");
        assert_eq!(t.album_cover_url.as_deref(), Some("mid"));
    }

    #[test]
    fn the_last_page_ends_the_count() {
        let node = json!({
            "totalCount": 999,
            "pagingInfo": {"nextOffset": null},
            "items": [
                {"__typename": "ArtistResponseWrapper",
                 "data": {"__typename": "Artist", "uri": "spotify:artist:a", "profile": {"name": "A"}}},
                {"__typename": "ArtistResponseWrapper", "data": {"__typename": "GenericError"}},
            ],
        });
        let page = page_of(&ARTISTS, &node, 40, artist_of);
        assert_eq!(page.total, 42);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].name, "A");
    }

    #[test]
    fn albums_and_playlists_are_read() {
        let album = album_of(&json!({
            "uri": "spotify:album:a", "name": "A", "date": {"year": 1999},
            "artists": {"items": [{"uri": "u", "profile": {"name": "N"}}]},
        }));
        assert_eq!((album.name.as_str(), album.year), ("A", 1999));
        assert_eq!(album.artist_names, ["N"]);
        let playlist = playlist_of(&json!({
            "uri": "spotify:playlist:p", "name": "P", "ownerV2": {"data": {"username": "spotify"}},
        }));
        assert_eq!(playlist.owner_username, "spotify");
    }

    #[test]
    fn the_cover_nearest_the_wanted_width_wins() {
        assert_eq!(image_of(&json!([])), None);
        assert_eq!(
            image_of(&json!([{"url": "a", "width": null}, {"url": "b", "width": 1200}])).as_deref(),
            Some("b")
        );
        assert_eq!(
            image_of(&json!([{"url": "a", "width": 200}, {"url": "b", "width": 400}])).as_deref(),
            Some("b")
        );
    }
}

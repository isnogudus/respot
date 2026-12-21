//! Track metadata: fetched in batches from Spotify's extended-metadata
//! service and kept for as long as respot runs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use librespot_core::{FileId, Session, SpotifyId};
use librespot_protocol::extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery};
use librespot_protocol::extension_kind::ExtensionKind;
use librespot_protocol::metadata as proto;
use protobuf::{EnumOrUnknown, Message};

use crate::api::Track;

/// How many tracks one request asks for.
const BATCH: usize = 100;
/// The service answers 200 for an entity it knows.
const STATUS_OK: i32 = 200;
const IMAGE_URL: &str = "https://i.scdn.co/image/";

/// What is known about tracks and episodes, by the uri they were asked by.
#[derive(Default)]
pub struct Meta {
    tracks: Mutex<HashMap<String, Arc<Track>>>,
}

impl Meta {
    pub fn get(&self, uri: &str) -> Option<Arc<Track>> {
        self.tracks.lock().unwrap().get(uri).cloned()
    }

    /// Counts the uris that are known.
    pub fn known(&self, uris: &[String]) -> usize {
        let tracks = self.tracks.lock().unwrap();
        uris.iter().filter(|u| tracks.contains_key(*u)).count()
    }

    #[cfg(test)]
    pub fn put(&self, track: Track) {
        self.tracks
            .lock()
            .unwrap()
            .insert(track.uri.clone(), Arc::new(track));
    }

    /// Returns the first uris that are neither known nor unfetchable, at
    /// most one batch.
    fn missing(&self, uris: &[String]) -> Vec<String> {
        let tracks = self.tracks.lock().unwrap();
        let mut seen = std::collections::HashSet::new();
        uris.iter()
            .filter(|u| kind_of(u).is_some() && !tracks.contains_key(*u))
            .filter(|u| seen.insert(u.as_str()))
            .take(BATCH)
            .cloned()
            .collect()
    }

    /// Fetches what is missing of uris, one batch per call. It reports
    /// whether anything is left to fetch.
    pub async fn fetch_some(&self, session: &Session, uris: &[String]) -> Result<bool, String> {
        let wanted = self.missing(uris);
        if wanted.is_empty() {
            return Ok(false);
        }
        let request = BatchedEntityRequest {
            entity_request: wanted
                .iter()
                .map(|uri| EntityRequest {
                    entity_uri: uri.clone(),
                    query: vec![ExtensionQuery {
                        extension_kind: EnumOrUnknown::new(kind_of(uri).unwrap()),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let response = session
            .spclient()
            .get_extended_metadata(request)
            .await
            .map_err(|e| format!("track metadata: {e}"))?;

        let mut found = Vec::new();
        for array in &response.extended_metadata {
            let kind = array.extension_kind.enum_value_or_default();
            for data in &array.extension_data {
                if data.header.status_code != STATUS_OK {
                    continue;
                }
                let Some(any) = data.extension_data.as_ref() else {
                    continue;
                };
                let track = match kind {
                    ExtensionKind::TRACK_V4 => proto::Track::parse_from_bytes(&any.value)
                        .ok()
                        .map(|t| track_of(&data.entity_uri, &t)),
                    ExtensionKind::EPISODE_V4 => proto::Episode::parse_from_bytes(&any.value)
                        .ok()
                        .map(|e| episode_of(&data.entity_uri, &e)),
                    _ => None,
                };
                found.extend(track);
            }
        }

        let mut tracks = self.tracks.lock().unwrap();
        for track in found {
            tracks.insert(track.uri.clone(), Arc::new(track));
        }
        // What Spotify does not know stays listed, under its uri alone, so
        // that it is not asked for again and again.
        for uri in wanted {
            tracks.entry(uri.clone()).or_insert_with(|| {
                Arc::new(Track {
                    uri,
                    ..Default::default()
                })
            });
        }
        Ok(true)
    }

    /// Fetches everything that is missing of uris.
    pub async fn fetch_all(&self, session: &Session, uris: &[String]) -> Result<(), String> {
        while self.fetch_some(session, uris).await? {}
        Ok(())
    }
}

fn kind_of(uri: &str) -> Option<ExtensionKind> {
    if uri.starts_with("spotify:track:") {
        Some(ExtensionKind::TRACK_V4)
    } else if uri.starts_with("spotify:episode:") {
        Some(ExtensionKind::EPISODE_V4)
    } else {
        None
    }
}

/// Builds the uri of a kind from the raw id Spotify's metadata carries.
pub fn uri_of(kind: &str, gid: &[u8]) -> String {
    SpotifyId::from_raw(gid)
        .ok()
        .and_then(|id| id.to_base62().ok())
        .map(|id| format!("spotify:{kind}:{id}"))
        .unwrap_or_default()
}

/// Picks the largest image of a group.
pub fn image_url(images: &[proto::Image]) -> Option<String> {
    images
        .iter()
        .max_by_key(|img| (img.width(), img.size() as i32))
        .and_then(|img| FileId::from_raw(img.file_id()).to_base16().ok())
        .map(|id| format!("{IMAGE_URL}{id}"))
}

/// Writes a date the way go-librespot does, protobuf's text form, which
/// is what the UI reads the year from.
pub fn date_of(date: &proto::Date) -> String {
    let mut parts = Vec::new();
    for (name, value) in [
        ("year", date.year()),
        ("month", date.month()),
        ("day", date.day()),
    ] {
        if value != 0 {
            parts.push(format!("{name}:{value}"));
        }
    }
    parts.join(" ")
}

/// Describes a track under the uri it was asked by; a relinked track
/// carries another id inside.
pub fn track_of(uri: &str, t: &proto::Track) -> Track {
    let album = t.album.get_or_default();
    let covers = if album.cover_group.image.is_empty() {
        &album.cover
    } else {
        &album.cover_group.image
    };
    Track {
        uri: uri.to_string(),
        name: t.name().to_string(),
        artist_names: t.artist.iter().map(|a| a.name().to_string()).collect(),
        artist_uris: t.artist.iter().map(|a| uri_of("artist", a.gid())).collect(),
        album_name: album.name().to_string(),
        album_uri: uri_of("album", album.gid()),
        album_cover_url: image_url(covers),
        position: 0,
        duration: i64::from(t.duration()),
        release_date: date_of(album.date.get_or_default()),
        codec: String::new(),
        bitrate: None,
    }
}

fn episode_of(uri: &str, e: &proto::Episode) -> Track {
    let show = e.show.get_or_default();
    Track {
        uri: uri.to_string(),
        name: e.name().to_string(),
        artist_names: vec![show.name().to_string()],
        artist_uris: vec![uri_of("show", show.gid())],
        album_name: show.name().to_string(),
        album_uri: uri_of("show", show.gid()),
        album_cover_url: image_url(&e.cover_image.image)
            .or_else(|| image_url(&show.cover_image.image)),
        position: 0,
        duration: i64::from(e.duration()),
        release_date: date_of(e.publish_time.get_or_default()),
        codec: String::new(),
        bitrate: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_like_the_daemons() {
        let mut d = proto::Date::new();
        assert_eq!(date_of(&d), "");
        d.set_year(1999);
        assert_eq!(date_of(&d), "year:1999");
        d.set_month(3);
        d.set_day(7);
        assert_eq!(date_of(&d), "year:1999 month:3 day:7");
    }

    #[test]
    fn a_track_keeps_the_uri_it_was_asked_by() {
        let mut t = proto::Track::new();
        t.set_gid(vec![1; 16]);
        t.set_name("Song".into());
        t.set_duration(1234);
        let mut artist = proto::Artist::new();
        artist.set_name("Band".into());
        artist.set_gid(vec![2; 16]);
        t.artist.push(artist);
        let album = t.album.mut_or_insert_default();
        album.set_name("Record".into());
        album.set_gid(vec![3; 16]);
        let mut small = proto::Image::new();
        small.set_file_id(vec![0xaa; 20]);
        small.set_width(64);
        let mut large = proto::Image::new();
        large.set_file_id(vec![0xbb; 20]);
        large.set_width(640);
        album.cover_group.mut_or_insert_default().image = vec![small, large];

        let got = track_of("spotify:track:asked", &t);
        assert_eq!(got.uri, "spotify:track:asked");
        assert_eq!(got.name, "Song");
        assert_eq!(got.duration, 1234);
        assert_eq!(got.artist_names, ["Band"]);
        assert!(got.artist_uris[0].starts_with("spotify:artist:"));
        assert!(got.album_uri.starts_with("spotify:album:"));
        assert_eq!(
            got.album_cover_url.as_deref(),
            Some(format!("{IMAGE_URL}{}", "bb".repeat(20)).as_str())
        );
    }

    #[test]
    fn only_tracks_and_episodes_are_asked_for() {
        let meta = Meta::default();
        meta.put(Track {
            uri: "spotify:track:known".into(),
            ..Default::default()
        });
        let uris: Vec<String> = [
            "spotify:track:known",
            "spotify:track:new",
            "spotify:track:new",
            "spotify:local:x",
            "spotify:episode:e",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            meta.missing(&uris),
            ["spotify:track:new", "spotify:episode:e"]
        );
        assert_eq!(meta.known(&uris), 1);
    }
}

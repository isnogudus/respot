//! The user's library: playlists, saved albums, followed artists, liked
//! songs, and the changes to them.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use librespot_core::Session;
use librespot_protocol::extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery};
use librespot_protocol::extension_kind::ExtensionKind;
use librespot_protocol::metadata as proto;
use librespot_protocol::playlist4_external::{
    Add, ChangeInfo, Delta, Item, ListAttributes, ListAttributesPartialState, ListChanges, Op,
    OpList, Rem, SelectedListContent, UpdateListAttributes, op::Kind,
};
use protobuf::{EnumOrUnknown, Message, MessageField};

use super::wire::{self, Fail, Field, Writer, fields};
use super::{Engine, Inner, Live};
use crate::api::{ApiError, LibraryAlbum, LibraryArtist, LibraryPlaylist};

type Result<T> = std::result::Result<T, ApiError>;

/// How many rootlist entries one request asks for, and how many requests
/// a listing may take.
const ROOTLIST_PAGE: usize = 500;
const ROOTLIST_MAX_PAGES: usize = 20;
const CONTENTS_PAGE: usize = 1000;
const CONTENTS_MAX_PAGES: usize = 50;
const COLLECTION_PAGE: u64 = 500;
const COLLECTION_MAX_PAGES: usize = 100;
const DETAILS_BATCH: usize = 100;
/// The set that holds liked tracks and saved albums, and the one of the
/// followed artists.
const SET_COLLECTION: &str = "collection";
const SET_ARTIST: &str = "artist";

/// A playlist's or the rootlist's items with the revision they belong to.
pub struct Contents {
    pub revision: Vec<u8>,
    pub uris: Vec<String>,
    pub name: String,
}

/// Returns the id of a playlist uri.
pub fn playlist_id(uri: &str) -> Option<&str> {
    uri.strip_prefix("spotify:playlist:")
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub fn playlist_path(id: &str) -> String {
    format!("/playlist/v2/playlist/{id}")
}

fn rootlist_path(session: &Session) -> String {
    format!(
        "/playlist/v2/user/{}/rootlist",
        wire::path_escape(&session.username())
    )
}

/// Reads all items of a playlist or of the rootlist.
pub async fn playlist_contents(
    session: &Session,
    path: &str,
    with_name: bool,
) -> std::result::Result<Contents, Fail> {
    let decorate = if with_name {
        "revision,attributes"
    } else {
        "revision"
    };
    let mut contents = Contents {
        revision: Vec::new(),
        uris: Vec::new(),
        name: String::new(),
    };
    for page in 0..CONTENTS_MAX_PAGES {
        let url = format!(
            "{path}?decorate={decorate}&from={}&length={CONTENTS_PAGE}",
            contents.uris.len()
        );
        let list: SelectedListContent = wire::get_proto(session, &url).await?;
        if page == 0 {
            contents.revision = list.revision().to_vec();
            contents.name = list.attributes.name().to_string();
        } else if contents.revision != list.revision() {
            return Err(Fail::Conflict);
        }
        let items = &list.contents.items;
        contents
            .uris
            .extend(items.iter().map(|item| item.uri().to_string()));
        if !list.contents.truncated() || items.is_empty() {
            break;
        }
    }
    Ok(contents)
}

pub async fn playlist_name(session: &Session, id: &str) -> std::result::Result<String, Fail> {
    let url = format!("{}?decorate=attributes&from=0&length=1", playlist_path(id));
    let list: SelectedListContent = wire::get_proto(session, &url).await?;
    Ok(list.attributes.name().to_string())
}

async fn revision(session: &Session, path: &str) -> std::result::Result<Vec<u8>, Fail> {
    let url = format!("{path}?decorate=revision&from=0&length=1");
    let list: SelectedListContent = wire::get_proto(session, &url).await?;
    Ok(list.revision().to_vec())
}

/// Applies one operation on top of a revision.
async fn change(
    session: &Session,
    path: &str,
    base_revision: Vec<u8>,
    op: Op,
) -> std::result::Result<(), Fail> {
    let mut info = ChangeInfo::new();
    info.set_user(session.username());
    info.set_timestamp(now().as_millis() as i64);
    let mut delta = Delta::new();
    delta.ops.push(op);
    delta.info = MessageField::some(info);
    let mut changes = ListChanges::new();
    changes.set_base_revision(base_revision);
    changes.deltas.push(delta);
    wire::post_proto(
        session,
        &format!("{path}/changes"),
        &changes.write_to_bytes()?,
    )
    .await?;
    Ok(())
}

fn now() -> std::time::Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn item(uri: &str) -> Item {
    let mut item = Item::new();
    item.set_uri(uri.to_string());
    item
}

fn add_op(uris: &[String], first: bool) -> Op {
    let mut add = Add::new();
    add.items = uris.iter().map(|u| item(u)).collect();
    if first {
        add.set_from_index(0);
        add.set_add_first(true);
    } else {
        add.set_add_last(true);
    }
    let mut op = Op::new();
    op.set_kind(Kind::ADD);
    op.add = MessageField::some(add);
    op
}

/// Removes the one item at index. Naming the item as a key instead would
/// take all its duplicates along.
fn rem_op(index: usize, uri: &str) -> Op {
    let mut rem = Rem::new();
    rem.set_from_index(index as i32);
    rem.set_length(1);
    rem.items.push(item(uri));
    let mut op = Op::new();
    op.set_kind(Kind::REM);
    op.rem = MessageField::some(rem);
    op
}

/// Lays the rootlist out flat: every playlist with the folders it is in.
fn flatten(list: &SelectedListContent, into: &mut Vec<LibraryPlaylist>, folders: &mut Vec<String>) {
    let metas = &list.contents.meta_items;
    for (i, entry) in list.contents.items.iter().enumerate() {
        let uri = entry.uri();
        if let Some(group) = uri.strip_prefix("spotify:start-group:") {
            let name = group.split_once(':').map(|(_, name)| name).unwrap_or("");
            folders.push(form_unescape(name));
        } else if uri.starts_with("spotify:end-group:") {
            folders.pop();
        } else if uri.starts_with("spotify:playlist:") {
            let meta = metas.get(i);
            into.push(LibraryPlaylist {
                uri: uri.to_string(),
                name: meta
                    .map(|m| m.attributes.name().to_string())
                    .unwrap_or_default(),
                owner_username: meta
                    .map(|m| m.owner_username().to_string())
                    .unwrap_or_default(),
                length: meta.map(|m| m.length().max(0) as usize).unwrap_or(0),
                can_edit: meta.is_some_and(|m| m.capabilities.can_edit_items()),
                folder: folders.clone(),
            });
        }
    }
}

/// Decodes a form-encoded folder name.
fn form_unescape(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[i], hex) {
            (b'+', _) => out.push(b' '),
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 2;
            }
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads a whole set of the collection, newest first.
///
/// The collection service's messages are written and read by hand:
/// `PageRequest{username = 1, set = 2, pagination_token = 3, limit = 4}` and
/// `PageResponse{items = 1, next_page_token = 2}`, an item being
/// `CollectionItem{uri = 1, added_at = 2, is_removed = 3}`.
async fn collection(
    session: &Session,
    set: &str,
    prefix: &str,
) -> std::result::Result<Vec<String>, Fail> {
    let mut items: Vec<(u64, String)> = Vec::new();
    let mut token = String::new();
    for _ in 0..COLLECTION_MAX_PAGES {
        let request = Writer::default()
            .bytes(1, session.username().as_bytes())
            .bytes(2, set.as_bytes())
            .bytes(3, token.as_bytes())
            .number(4, COLLECTION_PAGE)
            .finish();
        let body = wire::post_collection(session, "/collection/v2/paging", &request).await?;
        token = read_page(&body, prefix, &mut items)
            .ok_or_else(|| Fail::Other("unreadable collection page".into()))?;
        if token.is_empty() {
            break;
        }
    }
    items.sort_by_key(|(added_at, _)| std::cmp::Reverse(*added_at));
    Ok(items.into_iter().map(|(_, uri)| uri).collect())
}

/// Adds a page's kept items, those under prefix that are not removed, and
/// returns the token of the next page.
fn read_page(body: &[u8], prefix: &str, items: &mut Vec<(u64, String)>) -> Option<String> {
    let mut token = String::new();
    for (field, value) in fields(body)? {
        match (field, value) {
            (1, Field::Bytes(item)) => {
                let (mut uri, mut added_at, mut removed) = ("", 0, false);
                for (field, value) in fields(item)? {
                    match (field, value) {
                        (1, Field::Bytes(b)) => uri = std::str::from_utf8(b).ok()?,
                        (2, Field::Number(n)) => added_at = n,
                        (3, Field::Number(n)) => removed = n != 0,
                        _ => {}
                    }
                }
                if !removed && uri.starts_with(prefix) {
                    items.push((added_at, uri.to_string()));
                }
            }
            (2, Field::Bytes(b)) => token = std::str::from_utf8(b).ok()?.to_string(),
            _ => {}
        }
    }
    Some(token)
}

/// Fetches one kind of metadata for uris, by uri.
async fn details<M: Message>(
    session: &Session,
    uris: &[String],
    kind: ExtensionKind,
) -> std::result::Result<HashMap<String, M>, Fail> {
    let mut found = HashMap::new();
    for batch in uris.chunks(DETAILS_BATCH) {
        let request = BatchedEntityRequest {
            entity_request: batch
                .iter()
                .map(|uri| EntityRequest {
                    entity_uri: uri.clone(),
                    query: vec![ExtensionQuery {
                        extension_kind: EnumOrUnknown::new(kind),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let response = session.spclient().get_extended_metadata(request).await?;
        for array in &response.extended_metadata {
            for data in &array.extension_data {
                if data.header.status_code != 200 {
                    continue;
                }
                if let Some(msg) = data
                    .extension_data
                    .as_ref()
                    .and_then(|any| M::parse_from_bytes(&any.value).ok())
                {
                    found.insert(data.entity_uri.clone(), msg);
                }
            }
        }
    }
    Ok(found)
}

/// Encodes `ContainsRequest{username = 1, set = 2, items = 3}`.
fn contains_request(username: &str, set: &str, uris: &[String]) -> Vec<u8> {
    let mut request = Writer::default()
        .bytes(1, username.as_bytes())
        .bytes(2, set.as_bytes());
    for uri in uris {
        let item = Writer::default().bytes(1, uri.as_bytes()).finish();
        request = request.bytes(3, &item);
    }
    request.finish()
}

/// Decodes `ContainsResponse{repeated bool found = 1}`, packed or not.
fn contains_response(body: &[u8]) -> Option<Vec<bool>> {
    let mut found = Vec::new();
    for (field, value) in fields(body)? {
        match (field, value) {
            (1, Field::Number(n)) => found.push(n != 0),
            (1, Field::Bytes(packed)) => found.extend(packed.iter().map(|b| *b != 0)),
            _ => return None,
        }
    }
    Some(found)
}

impl Engine {
    pub fn library_playlists(&self) -> Result<Vec<LibraryPlaylist>> {
        self.with_live(|_, live| async move {
            let path = rootlist_path(&live.session);
            let mut playlists = Vec::new();
            let mut folders = Vec::new();
            let mut from = 0;
            for _ in 0..ROOTLIST_MAX_PAGES {
                let url = format!(
                    "{path}?decorate=revision,attributes,length,owner,capabilities\
                     &from={from}&length={ROOTLIST_PAGE}"
                );
                let list: SelectedListContent = wire::get_proto(&live.session, &url)
                    .await
                    .map_err(|f| f.into_api("listing the playlists"))?;
                flatten(&list, &mut playlists, &mut folders);
                from += list.contents.items.len();
                if !list.contents.truncated() || list.contents.items.is_empty() {
                    break;
                }
            }
            Ok(playlists)
        })
    }

    pub fn library_albums(&self) -> Result<Vec<LibraryAlbum>> {
        self.with_live(|_, live| async move {
            let fail = |f: Fail| f.into_api("listing the albums");
            let uris = collection(&live.session, SET_COLLECTION, "spotify:album:")
                .await
                .map_err(fail)?;
            let known: HashMap<String, proto::Album> =
                details(&live.session, &uris, ExtensionKind::ALBUM_V4)
                    .await
                    .map_err(fail)?;
            Ok(uris
                .into_iter()
                .map(|uri| {
                    let album = known.get(&uri);
                    LibraryAlbum {
                        name: album.map(|a| a.name().to_string()).unwrap_or_default(),
                        artist_names: album
                            .map(|a| a.artist.iter().map(|x| x.name().to_string()).collect())
                            .unwrap_or_default(),
                        year: album.map(|a| i64::from(a.date.year())).unwrap_or(0),
                        uri,
                    }
                })
                .collect())
        })
    }

    pub fn library_artists(&self) -> Result<Vec<LibraryArtist>> {
        self.with_live(|_, live| async move {
            let fail = |f: Fail| f.into_api("listing the artists");
            let uris = collection(&live.session, SET_ARTIST, "spotify:artist:")
                .await
                .map_err(fail)?;
            let known: HashMap<String, proto::Artist> =
                details(&live.session, &uris, ExtensionKind::ARTIST_V4)
                    .await
                    .map_err(fail)?;
            Ok(uris
                .into_iter()
                .map(|uri| LibraryArtist {
                    name: known
                        .get(&uri)
                        .map(|a| a.name().to_string())
                        .unwrap_or_default(),
                    uri,
                })
                .collect())
        })
    }

    pub fn liked(&self, uris: &[String]) -> Result<HashMap<String, bool>> {
        let uris = uris.to_vec();
        self.with_live(|_, live| async move {
            let fail = |f: Fail| f.into_api("the liked state");
            let request = contains_request(&live.session.username(), SET_COLLECTION, &uris);
            let body = wire::post_collection(&live.session, "/collection/v2/contains", &request)
                .await
                .map_err(fail)?;
            let found = contains_response(&body)
                .filter(|found| found.len() == uris.len())
                .ok_or_else(|| ApiError::Other("the liked state: unreadable answer".into()))?;
            Ok(uris.into_iter().zip(found).collect())
        })
    }

    pub fn set_liked(&self, uris: &[String], liked: bool) -> Result<()> {
        let uris = uris.to_vec();
        self.with_live(|inner, live| async move {
            // `WriteRequest{username = 1, set = 2, items = 3}`; a removal
            // carries no time.
            let added_at = now().as_secs();
            let mut request = Writer::default()
                .bytes(1, live.session.username().as_bytes())
                .bytes(2, SET_COLLECTION.as_bytes());
            for uri in &uris {
                let item = Writer::default()
                    .bytes(1, uri.as_bytes())
                    .number(2, if liked { added_at } else { 0 })
                    .number(3, u64::from(!liked))
                    .finish();
                request = request.bytes(3, &item);
            }
            let body = request.finish();
            wire::post_collection(&live.session, "/collection/v2/write", &body)
                .await
                .map_err(|f| f.into_api("changing the liked songs"))?;
            inner.invalidate_liked(&live);
            Ok(())
        })
    }

    pub fn playlist_contains(
        &self,
        playlist_uri: &str,
        uris: &[String],
    ) -> Result<HashMap<String, bool>> {
        let id = playlist_id(playlist_uri)
            .ok_or(ApiError::ContainsUnavailable)?
            .to_string();
        let uris = uris.to_vec();
        self.with_live(|_, live| async move {
            let contents = playlist_contents(&live.session, &playlist_path(&id), false)
                .await
                .map_err(|f| f.into_api("reading the playlist"))?;
            Ok(uris
                .into_iter()
                .map(|uri| {
                    let contained = contents.uris.contains(&uri);
                    (uri, contained)
                })
                .collect())
        })
    }

    pub fn add_to_playlist(&self, playlist_uri: &str, uris: &[String]) -> Result<()> {
        let playlist_uri = playlist_uri.to_string();
        let id = playlist_id(&playlist_uri)
            .ok_or(ApiError::LibraryWriteUnavailable)?
            .to_string();
        let uris = uris.to_vec();
        self.with_live(|inner, live| async move {
            let path = playlist_path(&id);
            // A change that meets a newer revision is tried once more.
            let mut attempt = 0;
            loop {
                attempt += 1;
                let result = async {
                    let base = revision(&live.session, &path).await?;
                    change(&live.session, &path, base, add_op(&uris, false)).await
                }
                .await;
                match result {
                    Err(Fail::Conflict) if attempt < 2 => continue,
                    Err(fail) => return Err(fail.into_api("adding to the playlist")),
                    Ok(()) => break,
                }
            }
            inner.contexts.invalidate(&playlist_uri);
            Ok(())
        })
    }

    pub fn remove_from_playlist(
        &self,
        playlist_uri: &str,
        uri: &str,
        position: usize,
    ) -> Result<()> {
        let playlist_uri = playlist_uri.to_string();
        let id = playlist_id(&playlist_uri)
            .ok_or(ApiError::NotInPlaylist)?
            .to_string();
        let uri = uri.to_string();
        self.with_live(|inner, live| async move {
            let path = playlist_path(&id);
            let mut attempt = 0;
            loop {
                attempt += 1;
                let contents = playlist_contents(&live.session, &path, false)
                    .await
                    .map_err(|f| f.into_api("reading the playlist"))?;
                if contents.uris.get(position) != Some(&uri) {
                    return Err(if contents.uris.contains(&uri) {
                        ApiError::PlaylistChanged
                    } else {
                        ApiError::NotInPlaylist
                    });
                }
                let op = rem_op(position, &uri);
                match change(&live.session, &path, contents.revision, op).await {
                    Err(Fail::Conflict) if attempt < 2 => continue,
                    Err(Fail::NotFound) => return Err(ApiError::NotInPlaylist),
                    Err(fail) => return Err(fail.into_api("removing from the playlist")),
                    Ok(()) => break,
                }
            }
            inner.contexts.invalidate(&playlist_uri);
            Ok(())
        })
    }

    pub fn create_playlist(&self, name: &str) -> Result<String> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::Other("a playlist needs a name".into()));
        }
        self.with_live(|_, live| async move {
            let fail = |f: Fail| f.into_api("creating the playlist");
            // Naming the playlist takes an operation; attributes sent along
            // with the request leave it nameless.
            let mut values = ListAttributes::new();
            values.set_name(name);
            let mut state = ListAttributesPartialState::new();
            state.values = MessageField::some(values);
            let mut update = UpdateListAttributes::new();
            update.new_attributes = MessageField::some(state);
            let mut op = Op::new();
            op.set_kind(Kind::UPDATE_LIST_ATTRIBUTES);
            op.update_list_attributes = MessageField::some(update);
            let mut ops = OpList::new();
            ops.ops.push(op);
            let body = ops
                .write_to_bytes()
                .map_err(|e| ApiError::Other(e.to_string()))?;
            let reply = wire::post_proto(&live.session, "/playlist/v2/playlist", &body)
                .await
                .map_err(fail)?;
            let uri = created_uri(&reply)
                .ok_or_else(|| ApiError::Other("creating the playlist: no uri came back".into()))?;

            // The new playlist is in nobody's library until the rootlist
            // names it.
            let path = rootlist_path(&live.session);
            let mut attempt = 0;
            loop {
                attempt += 1;
                let result = async {
                    let base = revision(&live.session, &path).await?;
                    change(
                        &live.session,
                        &path,
                        base,
                        add_op(std::slice::from_ref(&uri), true),
                    )
                    .await
                }
                .await;
                match result {
                    Err(Fail::Conflict) if attempt < 2 => continue,
                    Err(f) => return Err(fail(f)),
                    Ok(()) => return Ok(uri),
                }
            }
        })
    }

    pub fn remove_playlist(&self, playlist_uri: &str) -> Result<()> {
        let playlist_uri = playlist_uri.to_string();
        self.with_live(|_, live| async move {
            let path = rootlist_path(&live.session);
            let mut attempt = 0;
            loop {
                attempt += 1;
                let contents = playlist_contents(&live.session, &path, false)
                    .await
                    .map_err(|f| f.into_api("reading the library"))?;
                let Some(index) = contents.uris.iter().position(|u| *u == playlist_uri) else {
                    return Err(ApiError::NotInLibrary);
                };
                let op = rem_op(index, &playlist_uri);
                match change(&live.session, &path, contents.revision, op).await {
                    Err(Fail::Conflict) if attempt < 2 => continue,
                    Err(fail) => return Err(fail.into_api("removing the playlist")),
                    Ok(()) => return Ok(()),
                }
            }
        })
    }
}

/// Reads the uri out of `CreateListReply{uri = 1, revision = 2}`.
fn created_uri(body: &[u8]) -> Option<String> {
    fields(body)?
        .into_iter()
        .find_map(|(field, value)| match (field, value) {
            (1, Field::Bytes(uri)) => std::str::from_utf8(uri)
                .ok()
                .filter(|uri| uri.starts_with("spotify:playlist:"))
                .map(str::to_string),
            _ => None,
        })
}

impl Inner {
    /// Makes the liked songs be read again; they are known under two uris.
    fn invalidate_liked(&self, live: &Live) {
        self.contexts.invalidate("spotify:collection:tracks");
        self.contexts.invalidate(&format!(
            "spotify:user:{}:collection",
            live.session.username()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use librespot_protocol::playlist4_external::{ListItems, MetaItem};

    #[test]
    fn playlist_ids_come_from_playlist_uris_only() {
        assert_eq!(playlist_id("spotify:playlist:abc123"), Some("abc123"));
        assert_eq!(playlist_id("spotify:album:abc123"), None);
        assert_eq!(playlist_id("spotify:playlist:"), None);
        assert_eq!(playlist_id("spotify:playlist:a/b"), None);
    }

    #[test]
    fn folder_names_are_form_encoded() {
        assert_eq!(form_unescape("Road+Trip"), "Road Trip");
        assert_eq!(form_unescape("50%25+off"), "50% off");
        assert_eq!(form_unescape("b%C3%A4r"), "bär");
        assert_eq!(form_unescape("odd%"), "odd%");
        assert_eq!(form_unescape("odd%zz"), "odd%zz");
    }

    #[test]
    fn the_rootlist_is_flattened_with_its_folders() {
        let mut list = SelectedListContent::new();
        let mut contents = ListItems::new();
        let mut push = |uri: &str, name: &str, len: i32| {
            contents.items.push(item(uri));
            let mut meta = MetaItem::new();
            if !name.is_empty() {
                let mut attributes = ListAttributes::new();
                attributes.set_name(name.to_string());
                meta.attributes = MessageField::some(attributes);
                meta.set_length(len);
                meta.set_owner_username("me".into());
            }
            contents.meta_items.push(meta);
        };
        push("spotify:playlist:top", "Top", 3);
        push("spotify:start-group:1:Outer+One", "", 0);
        push("spotify:start-group:2:Inner", "", 0);
        push("spotify:playlist:deep", "Deep", 7);
        push("spotify:end-group:2", "", 0);
        push("spotify:playlist:mid", "Mid", 1);
        push("spotify:end-group:1", "", 0);
        push("spotify:playlist:last", "Last", 0);
        list.contents = MessageField::some(contents);

        let mut got = Vec::new();
        let mut folders = Vec::new();
        flatten(&list, &mut got, &mut folders);
        let shape: Vec<(&str, Vec<String>)> = got
            .iter()
            .map(|p| (p.name.as_str(), p.folder.clone()))
            .collect();
        assert_eq!(
            shape,
            [
                ("Top", vec![]),
                ("Deep", vec!["Outer One".to_string(), "Inner".to_string()]),
                ("Mid", vec!["Outer One".to_string()]),
                ("Last", vec![]),
            ]
        );
        assert_eq!(got[1].length, 7);
        assert_eq!(got[1].owner_username, "me");
        assert!(folders.is_empty());
    }

    #[test]
    fn a_removal_names_one_position() {
        let op = rem_op(4, "spotify:track:x");
        assert_eq!(op.kind(), Kind::REM);
        assert_eq!(op.rem.from_index(), 4);
        assert_eq!(op.rem.length(), 1);
        assert!(!op.rem.items_as_key());
        assert_eq!(op.rem.items[0].uri(), "spotify:track:x");
    }

    #[test]
    fn additions_go_last_and_new_playlists_first() {
        let uris = vec!["spotify:track:a".to_string()];
        let last = add_op(&uris, false);
        assert!(last.add.add_last() && !last.add.add_first());
        let first = add_op(&uris, true);
        assert!(first.add.add_first() && !first.add.add_last());
        assert_eq!(first.add.from_index(), 0);
    }

    #[test]
    fn the_contains_messages_match_the_wire_format() {
        let request = contains_request("me", "collection", &["u1".to_string(), "u2".to_string()]);
        assert_eq!(
            request,
            b"\x0a\x02me\x12\x0acollection\x1a\x04\x0a\x02u1\x1a\x04\x0a\x02u2"
        );
        assert_eq!(
            contains_response(b"\x0a\x03\x01\x00\x01"),
            Some(vec![true, false, true])
        );
        assert_eq!(
            contains_response(b"\x08\x01\x08\x00"),
            Some(vec![true, false])
        );
        assert_eq!(contains_response(b""), Some(vec![]));
        assert_eq!(contains_response(b"\x12\x00"), None);
    }

    #[test]
    fn a_collection_page_keeps_what_is_there_and_of_the_kind() {
        let entry = |uri: &str, added_at: u64, removed: bool| {
            Writer::default()
                .bytes(1, uri.as_bytes())
                .number(2, added_at)
                .number(3, u64::from(removed))
                .finish()
        };
        let page = Writer::default()
            .bytes(1, &entry("spotify:album:old", 10, false))
            .bytes(1, &entry("spotify:track:liked", 20, false))
            .bytes(1, &entry("spotify:album:gone", 30, true))
            .bytes(1, &entry("spotify:album:new", 40, false))
            .bytes(2, b"next")
            .finish();
        let mut items = Vec::new();
        assert_eq!(
            read_page(&page, "spotify:album:", &mut items).as_deref(),
            Some("next")
        );
        assert_eq!(
            items,
            [
                (10, "spotify:album:old".to_string()),
                (40, "spotify:album:new".to_string())
            ]
        );
        assert_eq!(read_page(b"\x0a\x09", "", &mut items), None);
    }

    #[test]
    fn the_new_playlist_uri_is_read_from_the_reply() {
        let mut reply = vec![0x0a, 20];
        reply.extend_from_slice(b"spotify:playlist:abc");
        reply.extend_from_slice(&[0x12, 2, 1, 2]);
        assert_eq!(created_uri(&reply).as_deref(), Some("spotify:playlist:abc"));
        assert_eq!(created_uri(&[0x12, 0]), None);
    }
}

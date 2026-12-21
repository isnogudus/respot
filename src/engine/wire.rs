//! Requests to Spotify's services, and what their failures mean.

use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use http::{Method, Request, StatusCode};
use librespot_core::Session;
use librespot_core::error::ErrorKind;
use librespot_core::http_client::HttpClientError;
use protobuf::Message;

use crate::api::ApiError;

/// The content type of the collection service's messages.
pub const COLLECTION_TYPE: &str = "application/vnd.collection-v2.spotify.proto";
const PATHFINDER_URL: &str = "https://api-partner.spotify.com/pathfinder/v2/query";

/// Why a request to Spotify failed.
#[derive(Debug)]
pub enum Fail {
    NotFound,
    Forbidden,
    /// The thing changed underneath the request.
    Conflict,
    RateLimited,
    /// A persisted query Spotify no longer knows.
    Outdated,
    Other(String),
}

impl Fail {
    /// Words a failure for which the caller has no better ones.
    pub fn into_api(self, what: &str) -> ApiError {
        match self {
            Fail::NotFound => ApiError::Other(format!("{what}: not found")),
            Fail::Forbidden => ApiError::Other(format!("{what}: Spotify does not allow it")),
            Fail::Conflict => ApiError::PlaylistChanged,
            Fail::RateLimited => ApiError::Other(format!("{what}: Spotify is throttling")),
            Fail::Outdated => ApiError::Other(format!("{what}: Spotify changed the request")),
            Fail::Other(e) => ApiError::Other(format!("{what}: {e}")),
        }
    }
}

impl From<librespot_core::Error> for Fail {
    fn from(e: librespot_core::Error) -> Self {
        let status = e
            .error
            .downcast_ref::<HttpClientError>()
            .map(|HttpClientError::StatusCode(code)| *code);
        match (status, e.kind) {
            (Some(StatusCode::CONFLICT), _) => Fail::Conflict,
            (Some(StatusCode::PRECONDITION_FAILED), _) => Fail::Outdated,
            (_, ErrorKind::NotFound) => Fail::NotFound,
            (_, ErrorKind::PermissionDenied) => Fail::Forbidden,
            (_, ErrorKind::ResourceExhausted) => Fail::RateLimited,
            _ => Fail::Other(e.to_string()),
        }
    }
}

impl From<protobuf::Error> for Fail {
    fn from(e: protobuf::Error) -> Self {
        Fail::Other(format!("unreadable answer: {e}"))
    }
}

pub async fn get(session: &Session, path: &str) -> Result<Bytes, Fail> {
    Ok(session
        .spclient()
        .request(&Method::GET, path, None, None)
        .await?)
}

/// Fetches and decodes a protobuf message.
pub async fn get_proto<M: Message>(session: &Session, path: &str) -> Result<M, Fail> {
    Ok(M::parse_from_bytes(&get(session, path).await?)?)
}

/// Posts a protobuf message under the default content type.
pub async fn post_proto(session: &Session, path: &str, body: &[u8]) -> Result<Bytes, Fail> {
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-protobuf"),
    );
    Ok(session
        .spclient()
        .request(&Method::POST, path, Some(headers), Some(body))
        .await?)
}

/// Posts a message to the collection service, which insists on its own
/// content type.
pub async fn post_collection(session: &Session, path: &str, body: &[u8]) -> Result<Bytes, Fail> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(COLLECTION_TYPE));
    headers.insert(ACCEPT, HeaderValue::from_static(COLLECTION_TYPE));
    Ok(session
        .spclient()
        .request(&Method::POST, path, Some(headers), Some(body))
        .await?)
}

/// Runs a persisted GraphQL query on Spotify's pathfinder service.
pub async fn pathfinder(session: &Session, body: &serde_json::Value) -> Result<Bytes, Fail> {
    let token = session.login5().auth_token().await?;
    let client_token = session.spclient().client_token().await?;
    let invalid = |e: http::header::InvalidHeaderValue| Fail::Other(e.to_string());
    let request = Request::builder()
        .method(Method::POST)
        .uri(PATHFINDER_URL)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .header(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", token.access_token)).map_err(invalid)?,
        )
        .header(
            HeaderName::from_static("client-token"),
            HeaderValue::from_str(&client_token).map_err(invalid)?,
        )
        .body(Bytes::from(body.to_string()))
        .map_err(|e| Fail::Other(e.to_string()))?;
    Ok(session.http_client().request_body(request).await?)
}

/// Builds a protobuf message field by field, for the few messages the
/// protocol crate does not know.
#[derive(Default)]
pub struct Writer(Vec<u8>);

impl Writer {
    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    /// Writes a string, bytes or an embedded message.
    pub fn bytes(mut self, field: u32, data: &[u8]) -> Self {
        self.varint(u64::from(field) << 3 | 2);
        self.varint(data.len() as u64);
        self.0.extend_from_slice(data);
        self
    }

    /// Writes an integer or a bool; zero is left out, as proto3 does.
    pub fn number(mut self, field: u32, value: u64) -> Self {
        if value != 0 {
            self.varint(u64::from(field) << 3);
            self.varint(value);
        }
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.0
    }
}

/// A field's value as it is on the wire.
#[derive(Debug, PartialEq)]
pub enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// Splits a protobuf message into its fields. None if it is malformed.
pub fn fields(mut data: &[u8]) -> Option<Vec<(u32, Field<'_>)>> {
    fn varint(data: &mut &[u8]) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = data.split_first()?;
            *data = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }
    let mut out = Vec::new();
    while !data.is_empty() {
        let tag = varint(&mut data)?;
        let field = u32::try_from(tag >> 3).ok()?;
        let value = match tag & 7 {
            0 => Field::Number(varint(&mut data)?),
            2 => {
                let len = usize::try_from(varint(&mut data)?).ok()?;
                let (bytes, rest) = data.split_at_checked(len)?;
                data = rest;
                Field::Bytes(bytes)
            }
            1 => {
                data = data.split_at_checked(8)?.1;
                continue;
            }
            5 => {
                data = data.split_at_checked(4)?.1;
                continue;
            }
            _ => return None,
        };
        out.push((field, value));
    }
    Some(out)
}

/// Escapes a path segment.
pub fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_keep_their_meaning() {
        let fail = |code| {
            Fail::from(librespot_core::Error::from(HttpClientError::StatusCode(
                code,
            )))
        };
        assert!(matches!(fail(StatusCode::CONFLICT), Fail::Conflict));
        assert!(matches!(fail(StatusCode::NOT_FOUND), Fail::NotFound));
        assert!(matches!(fail(StatusCode::FORBIDDEN), Fail::Forbidden));
        assert!(matches!(
            fail(StatusCode::TOO_MANY_REQUESTS),
            Fail::RateLimited
        ));
        assert!(matches!(
            fail(StatusCode::PRECONDITION_FAILED),
            Fail::Outdated
        ));
        assert!(matches!(fail(StatusCode::BAD_GATEWAY), Fail::Other(_)));
    }

    #[test]
    fn messages_are_written_and_split_again() {
        let inner = Writer::default().bytes(1, b"uri").number(2, 300).finish();
        let msg = Writer::default()
            .bytes(1, b"me")
            .number(4, 0)
            .bytes(3, &inner)
            .number(5, 1)
            .finish();
        assert_eq!(msg, b"\x0a\x02me\x1a\x08\x0a\x03uri\x10\xac\x02\x28\x01");
        let got = fields(&msg).unwrap();
        assert_eq!(got[0], (1, Field::Bytes(b"me")));
        assert_eq!(got[2], (5, Field::Number(1)));
        let (3, Field::Bytes(embedded)) = &got[1] else {
            panic!("{got:?}")
        };
        assert_eq!(
            fields(embedded).unwrap(),
            [(1, Field::Bytes(b"uri")), (2, Field::Number(300))]
        );
        assert_eq!(fields(b"\x0a\x05ab"), None);
        assert_eq!(fields(b"\x80"), None);
    }

    #[test]
    fn user_names_are_escaped_in_paths() {
        assert_eq!(path_escape("a b/ü"), "a%20b%2F%C3%BC");
        assert_eq!(path_escape("plain-name_1.x"), "plain-name_1.x");
    }
}

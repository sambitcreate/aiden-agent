//! Pure `aiden-asset:` protocol request handler (`main/services/studio-assets/request-handler.ts`).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::contract::{
    StudioAssetErrorCode, StudioAssetRendition, StudioAssetThumbnailEdge, is_studio_asset_media_type,
};
use crate::delivery::{StudioAssetGrantResolver, studio_asset_grant_token};
use crate::store::{StudioAssetStore, StudioAssetStoreError};

/// Minimal HTTP-like request accepted by [`StudioAssetRequestHandler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioAssetRequest {
    /// HTTP method (`"GET"`, `"HEAD"`, `"POST"`, ...).
    pub method: String,
    /// Full request URL (e.g. `aiden-asset://grant/<token>`).
    pub url: String,
}

impl StudioAssetRequest {
    /// Create a `GET` request for `url`.
    pub fn get(url: impl Into<String>) -> Self {
        Self { method: "GET".to_owned(), url: url.into() }
    }

    /// Create a request with an explicit HTTP method and URL.
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> Self {
        Self { method: method.into(), url: url.into() }
    }
}

/// HTTP-like response produced by [`StudioAssetRequestHandler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioAssetResponse {
    /// HTTP status code (`200`, `404`, `405`, `500`, `503`).
    pub status: u16,
    /// Lowercase header map.
    pub headers: BTreeMap<String, String>,
    /// Response payload bytes (empty for `HEAD`).
    pub body: Vec<u8>,
}

impl StudioAssetResponse {
    /// Look up a header value case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    /// Decode response body as UTF-8 text (lossy).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Asset body read from a [`StudioAssetStoreReader`].
/// `media_type` is kept as a `String` so the handler can enforce the allowlist as defense in depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioAssetStoredBody {
    /// Stored or rendered MIME type string.
    pub media_type: String,
    /// Raw payload bytes.
    pub bytes: Vec<u8>,
}

/// Read-only store seam consumed by [`create_studio_asset_request_handler`].
pub trait StudioAssetStoreReader: Send + Sync {
    /// Read the original asset bytes and stored media type.
    fn read_original(&self, asset_id: &str) -> Result<StudioAssetStoredBody, StudioAssetStoreError>;
    /// Read or render a thumbnail rendition.
    fn read_thumbnail(
        &self,
        asset_id: &str,
        edge: StudioAssetThumbnailEdge,
    ) -> Result<StudioAssetStoredBody, StudioAssetStoreError>;
}

impl StudioAssetStoreReader for StudioAssetStore {
    fn read_original(&self, asset_id: &str) -> Result<StudioAssetStoredBody, StudioAssetStoreError> {
        let output = self.read(asset_id)?;
        Ok(StudioAssetStoredBody { media_type: output.record.media_type.as_str().to_owned(), bytes: output.bytes })
    }

    fn read_thumbnail(
        &self,
        asset_id: &str,
        edge: StudioAssetThumbnailEdge,
    ) -> Result<StudioAssetStoredBody, StudioAssetStoreError> {
        let output = self.thumbnail(asset_id, edge)?;
        Ok(StudioAssetStoredBody { media_type: output.media_type.as_str().to_owned(), bytes: output.bytes })
    }
}

/// Handler closure for `aiden-asset:` requests.
pub type StudioAssetRequestHandler = Arc<dyn Fn(&StudioAssetRequest) -> StudioAssetResponse + Send + Sync>;

fn failure(status: u16) -> StudioAssetResponse {
    let text = match status {
        404 => "Not found",
        405 => "Method not allowed",
        503 => "Unavailable",
        _ => "Internal error",
    };
    let mut headers = BTreeMap::new();
    headers.insert("content-type".to_owned(), "text/plain; charset=utf-8".to_owned());
    headers.insert("cache-control".to_owned(), "no-store".to_owned());
    StudioAssetResponse { status, headers, body: text.as_bytes().to_vec() }
}

fn failure_for_error(error: &StudioAssetStoreError) -> StudioAssetResponse {
    match error.code() {
        Some(StudioAssetErrorCode::NotFound) => failure(404),
        Some(StudioAssetErrorCode::Unavailable) => failure(503),
        // Never echo paths or driver messages to the renderer.
        _ => failure(500),
    }
}

/// Pure `aiden-asset:` request handler (`createStudioAssetRequestHandler`).
pub fn create_studio_asset_request_handler(
    store: Arc<dyn StudioAssetStoreReader>,
    grants: Arc<dyn StudioAssetGrantResolver>,
) -> StudioAssetRequestHandler {
    Arc::new(move |request: &StudioAssetRequest| {
        if request.method != "GET" && request.method != "HEAD" {
            return failure(405);
        }
        let Some(token) = studio_asset_grant_token(&request.url) else {
            return failure(404);
        };
        let Some(grant) = grants.resolve(&token) else {
            return failure(404);
        };
        let body = match grant.rendition {
            StudioAssetRendition::Original => store.read_original(&grant.asset_id),
            StudioAssetRendition::Thumb256 => store.read_thumbnail(&grant.asset_id, StudioAssetThumbnailEdge::Edge256),
            StudioAssetRendition::Thumb512 => store.read_thumbnail(&grant.asset_id, StudioAssetThumbnailEdge::Edge512),
        };
        let body = match body {
            Ok(body) => body,
            Err(error) => return failure_for_error(&error),
        };
        // Defense in depth: only the image types the validator produces are ever served.
        if !is_studio_asset_media_type(&body.media_type) {
            return failure(500);
        }
        let mut headers = BTreeMap::new();
        headers.insert("content-type".to_owned(), body.media_type);
        headers.insert("content-length".to_owned(), body.bytes.len().to_string());
        headers.insert("cache-control".to_owned(), "no-store".to_owned());
        headers.insert("content-disposition".to_owned(), "inline".to_owned());
        headers.insert("x-content-type-options".to_owned(), "nosniff".to_owned());
        let payload = if request.method == "HEAD" { Vec::new() } else { body.bytes };
        StudioAssetResponse { status: 200, headers, body: payload }
    })
}

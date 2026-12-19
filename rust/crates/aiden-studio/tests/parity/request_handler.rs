//! port-of: main/services/studio-assets/request-handler.test.ts

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_studio::{
    InvalidationUnsubscribe, PutStudioAssetInput, ResolvedStudioAssetGrant, StudioAssetError, StudioAssetErrorCode,
    StudioAssetGrantOwner, StudioAssetGrantResolver, StudioAssetGrants, StudioAssetRendition, StudioAssetRequest,
    StudioAssetRequestHandler, StudioAssetStore, StudioAssetStoreError, StudioAssetStoreOptions,
    StudioAssetStoreReader, StudioAssetStoredBody, StudioAssetThumbnailEdge, create_studio_asset_request_handler,
};
use tempfile::TempDir;

use crate::fixture::{FakeThumbnailer, png_bytes};

type ListenerCallback = Arc<dyn Fn() + Send + Sync>;

struct HandlerOwner {
    destroyed: AtomicBool,
    next_id: AtomicU64,
    listeners: Arc<Mutex<HashMap<u64, ListenerCallback>>>,
}

impl HandlerOwner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            destroyed: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            listeners: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn navigate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let cbs: Vec<Arc<dyn Fn() + Send + Sync>> = self.listeners.lock().unwrap().values().cloned().collect();
        for cb in cbs {
            cb();
        }
    }
}

impl StudioAssetGrantOwner for HandlerOwner {
    fn id(&self) -> u64 {
        3
    }

    fn document_id(&self) -> &str {
        "3:1:main"
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> InvalidationUnsubscribe {
        let key = self.next_id.fetch_add(1, Ordering::SeqCst);
        let shared: Arc<dyn Fn() + Send + Sync> = Arc::from(listener);
        self.listeners.lock().unwrap().insert(key, shared);
        let map = Arc::clone(&self.listeners);
        Box::new(move || {
            map.lock().unwrap().remove(&key);
        })
    }
}

struct HandlerFixture {
    _dir: TempDir,
    clock: FakeClock,
    store: StudioAssetStore,
    grants: StudioAssetGrants,
    owner: Arc<HandlerOwner>,
    handle: StudioAssetRequestHandler,
}

impl HandlerFixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("aiden-studio-protocol-").tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let clock = FakeClock::new(1_000_000);
        let mut opts = StudioAssetStoreOptions::new(move || root.clone(), Arc::new(FakeThumbnailer::new()));
        opts.clock = Arc::new(clock.clone());
        let store = StudioAssetStore::new(opts);
        store.initialize().unwrap();
        let grants = StudioAssetGrants::new();
        let owner = HandlerOwner::new();
        let handle = create_studio_asset_request_handler(Arc::new(store.clone()), Arc::new(grants.clone()));
        Self { _dir: dir, clock, store, grants, owner, handle }
    }

    fn advance(&self, ms: u64) {
        self.clock.advance(ms);
    }

    fn navigate(&self) {
        self.owner.navigate();
    }
}

impl Drop for HandlerFixture {
    fn drop(&mut self) {
        self.store.close();
    }
}

/// ts: a granted original is served with safe headers
#[test]
fn a_granted_original_is_served_with_safe_headers() {
    let f = HandlerFixture::new();
    let bytes = png_bytes(64, 32, 1);
    let asset = f.store.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: None }).unwrap();
    let url = f
        .grants
        .issue(Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>, &asset.asset_id, StudioAssetRendition::Original)
        .unwrap();
    let response = (f.handle)(&StudioAssetRequest::get(url));
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("image/png"));
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.body, bytes);
}

/// ts: thumbnail renditions serve PNG thumbnails
#[test]
fn thumbnail_renditions_serve_png_thumbnails() {
    let f = HandlerFixture::new();
    let asset =
        f.store.put(PutStudioAssetInput { bytes: &png_bytes(1_024, 768, 2), declared_mime_type: None }).unwrap();
    let url = f
        .grants
        .issue(Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>, &asset.asset_id, StudioAssetRendition::Thumb256)
        .unwrap();
    let response = (f.handle)(&StudioAssetRequest::get(url));
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some("image/png"));
}

/// ts: unknown, malformed and revoked URLs are not found
#[test]
fn unknown_malformed_and_revoked_urls_are_not_found() {
    let f = HandlerFixture::new();
    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(8, 8, 3), declared_mime_type: None }).unwrap();
    let url = f
        .grants
        .issue(Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>, &asset.asset_id, StudioAssetRendition::Original)
        .unwrap();
    for candidate in
        [format!("aiden-asset://grant/{}", "Z".repeat(43)), format!("{url}?download=1"), url.replace("grant", "other")]
    {
        assert_eq!((f.handle)(&StudioAssetRequest::get(&candidate)).status, 404, "{candidate}");
    }
    f.navigate();
    assert_eq!((f.handle)(&StudioAssetRequest::get(&url)).status, 404);
}

/// ts: only GET and HEAD are served
#[test]
fn only_get_and_head_are_served() {
    let f = HandlerFixture::new();
    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(8, 8, 4), declared_mime_type: None }).unwrap();
    let url = f
        .grants
        .issue(Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>, &asset.asset_id, StudioAssetRendition::Original)
        .unwrap();
    assert_eq!((f.handle)(&StudioAssetRequest::new("POST", &url)).status, 405);
    let head = (f.handle)(&StudioAssetRequest::new("HEAD", &url));
    assert_eq!(head.status, 200);
    assert_eq!(head.body.len(), 0);
}

/// ts: a collected asset is not found and a closed store is unavailable
#[test]
fn a_collected_asset_is_not_found_and_a_closed_store_is_unavailable() {
    let f = HandlerFixture::new();
    let collected = f.store.put(PutStudioAssetInput { bytes: &png_bytes(8, 8, 5), declared_mime_type: None }).unwrap();
    let collected_url = f
        .grants
        .issue(
            Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>,
            &collected.asset_id,
            StudioAssetRendition::Original,
        )
        .unwrap();
    f.advance(2 * 60 * 60 * 1000);
    assert_eq!(f.store.collect_garbage().unwrap().deleted_assets, 1);
    assert_eq!((f.handle)(&StudioAssetRequest::get(&collected_url)).status, 404);

    let kept = f.store.put(PutStudioAssetInput { bytes: &png_bytes(8, 8, 6), declared_mime_type: None }).unwrap();
    let kept_url = f
        .grants
        .issue(Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>, &kept.asset_id, StudioAssetRendition::Original)
        .unwrap();
    f.store.close();
    assert_eq!((f.handle)(&StudioAssetRequest::get(&kept_url)).status, 503);
}

/// ts: HEAD reports the exact content length with no body
#[test]
fn head_reports_the_exact_content_length_with_no_body() {
    let f = HandlerFixture::new();
    let bytes = png_bytes(64, 32, 7);
    let asset = f.store.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: None }).unwrap();
    let url = f
        .grants
        .issue(Arc::clone(&f.owner) as Arc<dyn StudioAssetGrantOwner>, &asset.asset_id, StudioAssetRendition::Original)
        .unwrap();
    let head = (f.handle)(&StudioAssetRequest::new("HEAD", &url));
    assert_eq!(head.header("content-length"), Some(bytes.len().to_string().as_str()));
    assert_eq!(head.body.len(), 0);
    let get = (f.handle)(&StudioAssetRequest::get(&url));
    assert_eq!(get.header("content-length"), Some(bytes.len().to_string().as_str()));
}

struct StubResolver {
    rendition: StudioAssetRendition,
}

impl StudioAssetGrantResolver for StubResolver {
    fn resolve(&self, _token: &str) -> Option<ResolvedStudioAssetGrant> {
        Some(ResolvedStudioAssetGrant { asset_id: "a".repeat(64), rendition: self.rendition })
    }
}

struct StubStore {
    read_original_fn: Box<dyn Fn() -> Result<StudioAssetStoredBody, StudioAssetStoreError> + Send + Sync>,
    read_thumbnail_fn: Box<dyn Fn() -> Result<StudioAssetStoredBody, StudioAssetStoreError> + Send + Sync>,
}

impl StudioAssetStoreReader for StubStore {
    fn read_original(&self, _asset_id: &str) -> Result<StudioAssetStoredBody, StudioAssetStoreError> {
        (self.read_original_fn)()
    }

    fn read_thumbnail(
        &self,
        _asset_id: &str,
        _edge: StudioAssetThumbnailEdge,
    ) -> Result<StudioAssetStoredBody, StudioAssetStoreError> {
        (self.read_thumbnail_fn)()
    }
}

fn stub_grant_url() -> String {
    format!("aiden-asset://grant/{}", "A".repeat(43))
}

/// ts: a stored media type outside the image allowlist is never served
#[test]
fn a_stored_media_type_outside_the_image_allowlist_is_never_served() {
    let handle = create_studio_asset_request_handler(
        Arc::new(StubStore {
            read_original_fn: Box::new(|| {
                Ok(StudioAssetStoredBody {
                    media_type: "text/html".to_owned(),
                    bytes: b"<script>alert(1)</script>".to_vec(),
                })
            }),
            read_thumbnail_fn: Box::new(|| Err(StudioAssetStoreError::Other("unused".to_owned()))),
        }),
        Arc::new(StubResolver { rendition: StudioAssetRendition::Original }),
    );
    let response = handle(&StudioAssetRequest::get(stub_grant_url()));
    assert_eq!(response.status, 500);
    assert_ne!(response.header("content-type"), Some("text/html"));
    let text = response.text().to_ascii_lowercase();
    assert!(!text.contains("script") && !text.contains("html"));
}

/// ts: unexpected store failures answer 500 without leaking internals
#[test]
fn unexpected_store_failures_answer_500_without_leaking_internals() {
    let handle = create_studio_asset_request_handler(
        Arc::new(StubStore {
            read_original_fn: Box::new(|| {
                Err(StudioAssetStoreError::Io(io::Error::other(
                    "EIO: /Users/someone/Library/Application Support/studio-assets/blobs/secret",
                )))
            }),
            read_thumbnail_fn: Box::new(|| Err(StudioAssetStoreError::Other("unused".to_owned()))),
        }),
        Arc::new(StubResolver { rendition: StudioAssetRendition::Original }),
    );
    let failed = handle(&StudioAssetRequest::get(stub_grant_url()));
    assert_eq!(failed.status, 500);
    let text = failed.text();
    assert!(!text.contains("Users") && !text.contains("secret") && !text.contains("EIO"));
}

/// ts: store errors other than not_found and unavailable answer 500
#[test]
fn store_errors_other_than_not_found_and_unavailable_answer_500() {
    let handle = create_studio_asset_request_handler(
        Arc::new(StubStore {
            read_original_fn: Box::new(|| Err(StudioAssetStoreError::Other("unused".to_owned()))),
            read_thumbnail_fn: Box::new(|| {
                Err(StudioAssetError::new(StudioAssetErrorCode::InvalidImage, "bad pixels at /private/path").into())
            }),
        }),
        Arc::new(StubResolver { rendition: StudioAssetRendition::Thumb256 }),
    );
    let failed = handle(&StudioAssetRequest::get(stub_grant_url()));
    assert_eq!(failed.status, 500);
    let text = failed.text();
    assert!(!text.contains("bad pixels") && !text.contains("private"));
}

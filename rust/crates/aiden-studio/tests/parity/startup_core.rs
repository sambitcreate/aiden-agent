//! port-of: main/services/studio-assets/startup-core.test.ts

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_studio::{
    InvalidationUnsubscribe, PutStudioAssetInput, StudioAssetGrantOwner, StudioAssetGrants, StudioAssetRendition,
    StudioAssetRequest, StudioAssetRequestHandler, StudioAssetStore, StudioAssetStoreOptions, StudioAssetStoreStatus,
    install_studio_asset_protocol, start_studio_assets,
};
use tempfile::TempDir;

use crate::fixture::{FakeThumbnailer, png_bytes};

struct StaticOwner;

impl StudioAssetGrantOwner for StaticOwner {
    fn id(&self) -> u64 {
        1
    }

    fn document_id(&self) -> &str {
        "1:1:main"
    }

    fn is_destroyed(&self) -> bool {
        false
    }

    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> InvalidationUnsubscribe {
        Box::new(|| {})
    }
}

struct StartupFixture {
    parent_dir: TempDir,
    root: PathBuf,
    root_resolved: Arc<AtomicBool>,
    store: StudioAssetStore,
    grants: StudioAssetGrants,
    owner: Arc<dyn StudioAssetGrantOwner>,
    handlers: Vec<StudioAssetRequestHandler>,
    errors: Arc<Mutex<Vec<String>>>,
}

impl StartupFixture {
    fn new() -> Self {
        let parent_dir = tempfile::Builder::new().prefix("aiden-studio-startup-").tempdir().unwrap();
        let root = parent_dir.path().join("studio-assets");
        let root_resolved = Arc::new(AtomicBool::new(false));
        let root_for_store = root.clone();
        let resolved_flag = Arc::clone(&root_resolved);
        let opts = StudioAssetStoreOptions::new(
            move || {
                resolved_flag.store(true, Ordering::SeqCst);
                root_for_store.clone()
            },
            Arc::new(FakeThumbnailer::new()),
        );
        let store = StudioAssetStore::new(opts);
        let grants = StudioAssetGrants::new();
        Self {
            parent_dir,
            root,
            root_resolved,
            store,
            grants,
            owner: Arc::new(StaticOwner),
            handlers: Vec::new(),
            errors: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn install(&mut self, enabled: bool) -> bool {
        let mut captured: Option<StudioAssetRequestHandler> = None;
        let ok = install_studio_asset_protocol(
            enabled,
            Arc::new(self.store.clone()),
            Arc::new(self.grants.clone()),
            |handler| {
                captured = Some(handler);
            },
        );
        if let Some(handler) = captured {
            self.handlers.push(handler);
        }
        ok
    }

    fn start(&self, enabled: bool) -> bool {
        let errors = Arc::clone(&self.errors);
        start_studio_assets(enabled, &self.store, |error| {
            errors.lock().unwrap().push(error.to_string());
        })
    }

    fn root_was_resolved(&self) -> bool {
        self.root_resolved.load(Ordering::SeqCst)
    }
}

impl Drop for StartupFixture {
    fn drop(&mut self) {
        self.store.close();
    }
}

/// ts: with the studio flags off nothing is registered and no files are created
#[test]
fn with_the_studio_flags_off_nothing_is_registered_and_no_files_are_created() {
    let mut f = StartupFixture::new();
    assert!(!f.install(false));
    assert!(!f.start(false));
    assert_eq!(f.handlers.len(), 0);
    assert!(!f.root_was_resolved());
    let entries: Vec<_> = fs::read_dir(f.parent_dir.path()).unwrap().collect();
    assert!(entries.is_empty());
    // Shutdown of a never-opened store is a no-op.
    f.store.close();
}

/// ts: the handler installs before the store opens and serves granted assets once it has
#[test]
fn the_handler_installs_before_the_store_opens_and_serves_granted_assets_once_it_has() {
    let mut f = StartupFixture::new();
    assert!(f.install(true));
    assert_eq!(f.handlers.len(), 1);
    assert!(!f.root_was_resolved());
    let early = (f.handlers[0])(&StudioAssetRequest::get(format!("aiden-asset://grant/{}", "A".repeat(43))));
    assert_eq!(early.status, 404);

    assert!(f.start(true));
    let db = fs::metadata(f.root.join("assets-v1.sqlite")).unwrap();
    assert!(db.is_file());

    let asset = f.store.put(PutStudioAssetInput { bytes: &png_bytes(8, 8, 9), declared_mime_type: None }).unwrap();
    let original_url = f.grants.issue(Arc::clone(&f.owner), &asset.asset_id, StudioAssetRendition::Original).unwrap();
    let original = (f.handlers[0])(&StudioAssetRequest::get(original_url));
    assert_eq!(original.status, 200);
    assert_eq!(original.header("content-type"), Some("image/png"));

    let thumb_url = f.grants.issue(Arc::clone(&f.owner), &asset.asset_id, StudioAssetRendition::Thumb512).unwrap();
    let thumb = (f.handlers[0])(&StudioAssetRequest::get(thumb_url));
    assert_eq!(thumb.status, 200);
    assert!(!thumb.body.is_empty());
}

/// ts: when the store cannot open the installed handler answers 503
#[test]
fn when_the_store_cannot_open_the_installed_handler_answers_503() {
    let mut f = StartupFixture::new();
    assert!(f.install(true));
    // A file where the store root belongs makes the directory creation fail.
    fs::write(&f.root, "not a directory").unwrap();
    assert!(!f.start(true));
    assert_eq!(f.errors.lock().unwrap().len(), 1);
    assert_eq!(f.store.status(), StudioAssetStoreStatus::Failed);
    let url = f.grants.issue(Arc::clone(&f.owner), &"a".repeat(64), StudioAssetRendition::Original).unwrap();
    let response = (f.handlers[0])(&StudioAssetRequest::get(url));
    assert_eq!(response.status, 503);
    assert_eq!(response.header("cache-control"), Some("no-store"));
}

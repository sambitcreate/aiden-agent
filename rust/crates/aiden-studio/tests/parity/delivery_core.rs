//! port-of: main/services/studio-assets/delivery-core.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_studio::{
    InvalidationUnsubscribe, ResolvedStudioAssetGrant, StudioAssetErrorCode, StudioAssetGrantOwner, StudioAssetGrants,
    StudioAssetGrantsOptions, StudioAssetRendition, studio_asset_grant_token,
};

fn asset_a() -> String {
    "b".repeat(64)
}

fn asset_other() -> String {
    "c".repeat(64)
}

type ListenerCallback = Arc<dyn Fn() + Send + Sync>;

struct TestOwner {
    id: u64,
    document_id: String,
    destroyed: AtomicBool,
    next_listener_id: AtomicU64,
    listeners: Arc<Mutex<HashMap<u64, ListenerCallback>>>,
}

impl TestOwner {
    fn new(id: u64, document_id: &str) -> Arc<Self> {
        Arc::new(Self {
            id,
            document_id: document_id.to_owned(),
            destroyed: AtomicBool::new(false),
            next_listener_id: AtomicU64::new(1),
            listeners: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn default_owner() -> Arc<Self> {
        Self::new(1, "7:1:token-a")
    }

    fn navigate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let callbacks: Vec<Arc<dyn Fn() + Send + Sync>> = self.listeners.lock().unwrap().values().cloned().collect();
        for cb in callbacks {
            cb();
        }
    }

    fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
}

impl StudioAssetGrantOwner for TestOwner {
    fn id(&self) -> u64 {
        self.id
    }

    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> InvalidationUnsubscribe {
        let key = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        let shared: Arc<dyn Fn() + Send + Sync> = Arc::from(listener);
        self.listeners.lock().unwrap().insert(key, shared);
        let map = Arc::clone(&self.listeners);
        Box::new(move || {
            map.lock().unwrap().remove(&key);
        })
    }
}

/// ts: issued URLs carry only an opaque token that resolves to the asset
#[test]
fn issued_urls_carry_only_an_opaque_token_that_resolves_to_the_asset() {
    let grants = StudioAssetGrants::new();
    let asset = asset_a();
    let url = grants.issue(TestOwner::default_owner(), &asset, StudioAssetRendition::Original).unwrap();
    let token = url.strip_prefix("aiden-asset://grant/").expect("grant url prefix");
    assert_eq!(token.len(), 43);
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert!(!url.contains(&asset));
    assert_eq!(
        grants.resolve(&studio_asset_grant_token(&url).unwrap()),
        Some(ResolvedStudioAssetGrant { asset_id: asset, rendition: StudioAssetRendition::Original })
    );
}

/// ts: grants deduplicate per document, asset and rendition
#[test]
fn grants_deduplicate_per_document_asset_and_rendition() {
    let grants = StudioAssetGrants::new();
    let asset = asset_a();
    let a = TestOwner::new(1, "doc-a");
    let b = TestOwner::new(1, "doc-b");
    assert_eq!(
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Thumb256).unwrap(),
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Thumb256).unwrap()
    );
    assert_eq!(grants.size(), 1, "the repeated issue created no second grant");
    assert_ne!(
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Thumb256).unwrap(),
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Thumb512).unwrap()
    );
    assert_ne!(
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap(),
        grants.issue(Arc::clone(&b) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap()
    );
    assert_eq!(grants.size(), 4);
}

/// ts: navigation revokes every grant of that document and only that document
#[test]
fn navigation_revokes_every_grant_of_that_document_and_only_that_document() {
    let grants = StudioAssetGrants::new();
    let asset = asset_a();
    let other = asset_other();
    let a = TestOwner::new(1, "doc-a");
    let b = TestOwner::new(2, "doc-b");
    let a_urls = [
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap(),
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &other, StudioAssetRendition::Thumb256).unwrap(),
    ];
    let b_url =
        grants.issue(Arc::clone(&b) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap();
    assert_eq!(a.listener_count(), 1, "one invalidation listener per document");

    a.navigate();
    for url in &a_urls {
        assert_eq!(grants.resolve(&studio_asset_grant_token(url).unwrap()), None);
    }
    assert_eq!(
        grants.resolve(&studio_asset_grant_token(&b_url).unwrap()),
        Some(ResolvedStudioAssetGrant { asset_id: asset, rendition: StudioAssetRendition::Original })
    );
    assert_eq!(a.listener_count(), 0);
    assert_eq!(grants.size(), 1);
}

/// ts: a destroyed document can neither receive nor use grants
#[test]
fn a_destroyed_document_can_neither_receive_nor_use_grants() {
    let grants = StudioAssetGrants::new();
    let asset = asset_a();
    let a = TestOwner::default_owner();
    let url =
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap();
    a.navigate();
    assert_eq!(grants.resolve(&studio_asset_grant_token(&url).unwrap()), None);
    let err = grants
        .issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original)
        .unwrap_err();
    assert_eq!(err.code, StudioAssetErrorCode::Unavailable);
    let bad = grants.issue(TestOwner::default_owner(), "../etc/passwd", StudioAssetRendition::Original).unwrap_err();
    assert_eq!(bad.code, StudioAssetErrorCode::NotFound);
}

struct SilentOwner {
    destroyed: Arc<AtomicBool>,
}

impl StudioAssetGrantOwner for SilentOwner {
    fn id(&self) -> u64 {
        3
    }

    fn document_id(&self) -> &str {
        "doc-silent"
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> InvalidationUnsubscribe {
        Box::new(|| {})
    }
}

/// ts: a document that is destroyed without notifying listeners is revoked on resolve
#[test]
fn a_document_that_is_destroyed_without_notifying_listeners_is_revoked_on_resolve() {
    let grants = StudioAssetGrants::new();
    let destroyed = Arc::new(AtomicBool::new(false));
    let silent = Arc::new(SilentOwner { destroyed: Arc::clone(&destroyed) });
    let url = grants.issue(silent, &asset_a(), StudioAssetRendition::Original).unwrap();
    destroyed.store(true, Ordering::SeqCst);
    assert_eq!(grants.resolve(&studio_asset_grant_token(&url).unwrap()), None);
    assert_eq!(grants.size(), 0);
}

/// ts: capacity evicts the oldest grant first
#[test]
fn capacity_evicts_the_oldest_grant_first() {
    let grants = StudioAssetGrants::with_options(StudioAssetGrantsOptions { max_grants: Some(2), token: None });
    let asset = asset_a();
    let other = asset_other();
    let a = TestOwner::default_owner();
    let first =
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap();
    let second =
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Thumb256).unwrap();
    // Refreshes `first`.
    grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &asset, StudioAssetRendition::Original).unwrap();
    let third =
        grants.issue(Arc::clone(&a) as Arc<dyn StudioAssetGrantOwner>, &other, StudioAssetRendition::Original).unwrap();
    assert_eq!(grants.resolve(&studio_asset_grant_token(&second).unwrap()), None);
    assert!(grants.resolve(&studio_asset_grant_token(&first).unwrap()).is_some());
    assert!(grants.resolve(&studio_asset_grant_token(&third).unwrap()).is_some());
}

/// ts: only exact grant URLs yield a token
#[test]
fn only_exact_grant_urls_yield_a_token() {
    let token = "A".repeat(43);
    assert_eq!(studio_asset_grant_token(&format!("aiden-asset://grant/{token}")), Some(token.clone()));
    for candidate in [
        format!("aiden-asset://grant/{token}?x=1"),
        format!("aiden-asset://grant/{token}#f"),
        format!("aiden-asset://other/{token}"),
        format!("aiden-asset://grant/{token}/extra"),
        format!("aiden-genui://grant/{token}"),
        "aiden-asset://grant/short".to_owned(),
        "not a url".to_owned(),
    ] {
        assert_eq!(studio_asset_grant_token(&candidate), None, "{candidate}");
    }
}

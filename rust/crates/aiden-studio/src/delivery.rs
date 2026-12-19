//! Opaque, document-bound capability grants for `aiden-asset:` URLs
//! (`main/services/studio-assets/delivery-core.ts`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::contract::{
    STUDIO_ASSET_SCHEME, StudioAssetError, StudioAssetErrorCode, StudioAssetRendition, is_studio_asset_id,
};

const GRANT_HOST: &str = "grant";
const DEFAULT_MAX_GRANTS: usize = 8_192;

/// Unsubscribe handle returned by [`StudioAssetGrantOwner::on_invalidated`].
pub type InvalidationUnsubscribe = Box<dyn FnOnce() + Send + Sync>;

/// Renderer document owner bound to a set of grants (`StudioAssetGrantOwner`).
pub trait StudioAssetGrantOwner: Send + Sync {
    /// Renderer webContents/view numeric identifier.
    fn id(&self) -> u64;
    /// Document instance identifier (changes on navigation/reload).
    fn document_id(&self) -> &str;
    /// Whether the renderer document has already navigated, crashed, or closed.
    fn is_destroyed(&self) -> bool;
    /// Register an invalidation listener; returns a closure that removes the listener.
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> InvalidationUnsubscribe;
}

/// Asset + rendition resolved from a live capability token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStudioAssetGrant {
    /// Content-addressed asset id.
    pub asset_id: String,
    /// Granted rendition.
    pub rendition: StudioAssetRendition,
}

/// Lookup seam consumed by the `aiden-asset:` request handler.
pub trait StudioAssetGrantResolver: Send + Sync {
    /// Resolve an opaque grant token to its asset and rendition, if still valid.
    fn resolve(&self, token: &str) -> Option<ResolvedStudioAssetGrant>;
}

/// Configuration for [`StudioAssetGrants`].
#[derive(Default)]
pub struct StudioAssetGrantsOptions {
    /// Maximum number of concurrent grants before LRU eviction (default: 8,192).
    pub max_grants: Option<usize>,
    /// Custom token generator for deterministic tests.
    pub token: Option<Arc<dyn Fn() -> String + Send + Sync>>,
}

fn is_valid_grant_token(token: &str) -> bool {
    token.len() == 43 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn grant_url(token: &str) -> String {
    format!("{STUDIO_ASSET_SCHEME}://{GRANT_HOST}/{token}")
}

fn default_token() -> String {
    let mut hasher = Sha256::new();
    hasher.update(Uuid::new_v4().as_bytes());
    hasher.update(Uuid::new_v4().as_bytes());
    hasher.update(Uuid::new_v4().as_bytes());
    let digest = hasher.finalize();
    URL_SAFE_NO_PAD.encode(digest.as_slice())
}

/// The token of an exact `aiden-asset://grant/<token>` URL, or `None` (`studioAssetGrantToken`).
pub fn studio_asset_grant_token(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url).ok()?;
    if parsed.scheme() != STUDIO_ASSET_SCHEME
        || parsed.host_str() != Some(GRANT_HOST)
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let token = parsed.path().strip_prefix('/')?;
    is_valid_grant_token(token).then(|| token.to_owned())
}

struct Grant {
    asset_id: String,
    rendition: StudioAssetRendition,
    document_key: String,
    dedupe_key: String,
    owner: Arc<dyn StudioAssetGrantOwner>,
    seq: u64,
}

enum ListenerSlot {
    Registering,
    Registered(InvalidationUnsubscribe),
}

struct GrantsState {
    grants: HashMap<String, Grant>,
    order: BTreeMap<u64, String>,
    tokens_by_key: HashMap<String, String>,
    document_listeners: HashMap<String, ListenerSlot>,
    next_seq: u64,
}

impl GrantsState {
    fn new() -> Self {
        Self {
            grants: HashMap::new(),
            order: BTreeMap::new(),
            tokens_by_key: HashMap::new(),
            document_listeners: HashMap::new(),
            next_seq: 0,
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        seq
    }

    fn remove(&mut self, token: &str) {
        if let Some(grant) = self.grants.remove(token) {
            self.order.remove(&grant.seq);
            self.tokens_by_key.remove(&grant.dedupe_key);
        }
    }
}

struct GrantsInner {
    state: Mutex<GrantsState>,
    max_grants: usize,
    token: Arc<dyn Fn() -> String + Send + Sync>,
}

/// Opaque, document-bound capabilities for `aiden-asset:` URLs (`StudioAssetGrants`).
#[derive(Clone)]
pub struct StudioAssetGrants {
    inner: Arc<GrantsInner>,
}

impl Default for StudioAssetGrants {
    fn default() -> Self {
        Self::new()
    }
}

impl StudioAssetGrants {
    /// Create a grant registry with default limits and random 256-bit base64url tokens.
    pub fn new() -> Self {
        Self::with_options(StudioAssetGrantsOptions::default())
    }

    /// Create a grant registry with custom options.
    pub fn with_options(options: StudioAssetGrantsOptions) -> Self {
        Self {
            inner: Arc::new(GrantsInner {
                state: Mutex::new(GrantsState::new()),
                max_grants: options.max_grants.unwrap_or(DEFAULT_MAX_GRANTS),
                token: options.token.unwrap_or_else(|| Arc::new(default_token)),
            }),
        }
    }

    /// Issue (or refresh and return) a grant URL bound to `owner`, `asset_id`, and `rendition`.
    pub fn issue(
        &self,
        owner: Arc<dyn StudioAssetGrantOwner>,
        asset_id: &str,
        rendition: StudioAssetRendition,
    ) -> Result<String, StudioAssetError> {
        if !is_studio_asset_id(asset_id) {
            return Err(StudioAssetError::new(
                StudioAssetErrorCode::NotFound,
                "This studio asset is no longer available.",
            ));
        }
        if owner.is_destroyed() {
            return Err(StudioAssetError::new(
                StudioAssetErrorCode::Unavailable,
                "The renderer document is no longer active.",
            ));
        }
        let document_key = format!("{}:{}", owner.id(), owner.document_id());
        let dedupe_key = format!("{document_key}|{asset_id}|{}", rendition.as_str());

        let (need_listener, issued_url) = {
            let mut state = self.lock_state();
            if let Some(existing) = state.tokens_by_key.get(&dedupe_key).cloned() {
                let next_seq = state.alloc_seq();
                if let Some(grant) = state.grants.get_mut(&existing) {
                    let old_seq = grant.seq;
                    grant.seq = next_seq;
                    state.order.remove(&old_seq);
                    state.order.insert(next_seq, existing.clone());
                }
                return Ok(grant_url(&existing));
            }

            let need_listener = !state.document_listeners.contains_key(&document_key);
            if need_listener {
                state.document_listeners.insert(document_key.clone(), ListenerSlot::Registering);
            }

            let token = (self.inner.token)();
            let seq = state.alloc_seq();
            state.order.insert(seq, token.clone());
            state.tokens_by_key.insert(dedupe_key.clone(), token.clone());
            state.grants.insert(
                token.clone(),
                Grant {
                    asset_id: asset_id.to_owned(),
                    rendition,
                    document_key: document_key.clone(),
                    dedupe_key,
                    owner: Arc::clone(&owner),
                    seq,
                },
            );
            while state.grants.len() > self.inner.max_grants {
                let oldest = state.order.values().next().cloned();
                match oldest {
                    Some(oldest_token) => state.remove(&oldest_token),
                    None => break,
                }
            }
            (need_listener, grant_url(&token))
        };

        if need_listener {
            let grants_clone = self.clone();
            let doc_key_for_cb = document_key.clone();
            let unsubscribe = owner.on_invalidated(Box::new(move || {
                let _ = grants_clone.revoke_document(&doc_key_for_cb);
            }));
            let mut drop_unsub: Option<InvalidationUnsubscribe> = None;
            {
                let mut state = self.lock_state();
                match state.document_listeners.get(&document_key) {
                    Some(ListenerSlot::Registering) => {
                        state.document_listeners.insert(document_key, ListenerSlot::Registered(unsubscribe));
                    }
                    _ => {
                        // Document was already revoked while registering.
                        drop_unsub = Some(unsubscribe);
                    }
                }
            }
            if let Some(unsub) = drop_unsub {
                unsub();
            }
        }

        Ok(issued_url)
    }

    /// Resolve a token to its asset and rendition, revoking the document if it was destroyed silently.
    pub fn resolve(&self, token: &str) -> Option<ResolvedStudioAssetGrant> {
        let (asset_id, rendition, document_key, owner) = {
            let state = self.lock_state();
            let grant = state.grants.get(token)?;
            (grant.asset_id.clone(), grant.rendition, grant.document_key.clone(), Arc::clone(&grant.owner))
        };
        if owner.is_destroyed() {
            let _ = self.revoke_document(&document_key);
            return None;
        }
        Some(ResolvedStudioAssetGrant { asset_id, rendition })
    }

    /// Revoke every grant belonging to `document_key` and detach its invalidation listener.
    pub fn revoke_document(&self, document_key: &str) -> usize {
        let (revoked, unsubscribe) = {
            let mut state = self.lock_state();
            let matching: Vec<String> = state
                .grants
                .iter()
                .filter(|(_, grant)| grant.document_key == document_key)
                .map(|(token, _)| token.clone())
                .collect();
            let revoked = matching.len();
            for token in matching {
                state.remove(&token);
            }
            let unsubscribe = match state.document_listeners.remove(document_key) {
                Some(ListenerSlot::Registered(unsub)) => Some(unsub),
                _ => None,
            };
            (revoked, unsubscribe)
        };
        if let Some(unsub) = unsubscribe {
            unsub();
        }
        revoked
    }

    /// Number of currently active grants.
    pub fn size(&self) -> usize {
        self.lock_state().grants.len()
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, GrantsState> {
        self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl StudioAssetGrantResolver for StudioAssetGrants {
    fn resolve(&self, token: &str) -> Option<ResolvedStudioAssetGrant> {
        StudioAssetGrants::resolve(self, token)
    }
}

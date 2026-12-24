//! Port of `main/services/peer-get-etag-cache.ts`: bounded per-host LRU cache for conditional
//! `GET` JSON responses (`If-None-Match` / `ETag` / `304 Not Modified`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use indexmap::IndexMap;

use crate::registry::{PeerClient, PeerRegistryError, PeerRegistryResponse};
use crate::transport::{PeerRequest, PeerTransportError, PeerTransportErrorCode};
use crate::transport_codec::PeerJsonResponse;

/// Maximum cached GET entries per paired host (`PEER_GET_CACHE_MAX_ENTRIES_PER_HOST`).
pub const PEER_GET_CACHE_MAX_ENTRIES_PER_HOST: usize = 64;
/// Maximum cached GET response bytes per paired host (`PEER_GET_CACHE_MAX_BYTES_PER_HOST`, 4 MiB).
pub const PEER_GET_CACHE_MAX_BYTES_PER_HOST: usize = 4 * 1024 * 1024;

/// One cached conditional-GET response (`PeerGetEtagCacheEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct PeerGetEtagCacheEntry {
    /// Validator received from the peer (`ETag`).
    pub etag: String,
    /// Credential identity (`deviceId`) that owned this response so re-pairing can never reuse it.
    pub credential_scope: String,
    /// Deep-cloned JSON response payload.
    pub payload: Value,
    /// Accounted payload size in UTF-8 bytes.
    pub bytes: usize,
}

/// Construction options for [`PeerGetEtagCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerGetEtagCacheOptions {
    pub max_entries_per_host: usize,
    pub max_bytes_per_host: usize,
}

impl Default for PeerGetEtagCacheOptions {
    fn default() -> Self {
        Self {
            max_entries_per_host: PEER_GET_CACHE_MAX_ENTRIES_PER_HOST,
            max_bytes_per_host: PEER_GET_CACHE_MAX_BYTES_PER_HOST,
        }
    }
}

#[derive(Default)]
struct HostCache {
    entries: IndexMap<String, PeerGetEtagCacheEntry>,
    bytes: usize,
}

fn estimate_bytes(payload: &Value) -> usize {
    aiden_json::to_string(payload).len()
}

/// Bounded per-host LRU cache for conditional GET JSON responses (`PeerGetEtagCache`).
///
/// Each host has an isolated entry and byte budget, and every lookup validates `credential_scope`
/// so re-pairing or credential rotation can never reuse a prior pairing's `304` payload.
#[derive(Default)]
pub struct PeerGetEtagCache {
    hosts: HashMap<String, HostCache>,
    max_entries_per_host: usize,
    max_bytes_per_host: usize,
}

impl PeerGetEtagCache {
    /// Creates a cache with default per-host budgets (64 entries / 4 MiB).
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(PeerGetEtagCacheOptions::default())
    }

    /// Creates a cache with custom per-host entry and byte budgets.
    #[must_use]
    pub fn with_options(options: PeerGetEtagCacheOptions) -> Self {
        Self {
            hosts: HashMap::new(),
            max_entries_per_host: options.max_entries_per_host,
            max_bytes_per_host: options.max_bytes_per_host,
        }
    }

    /// Looks up `(host_id, path)` for `credential_scope`, refreshing LRU recency on hit.
    ///
    /// A credential mismatch evicts the stale entry and returns `None`.
    pub fn get(&mut self, host_id: &str, credential_scope: &str, path: &str) -> Option<PeerGetEtagCacheEntry> {
        let host = self.hosts.get_mut(host_id)?;
        let entry = host.entries.shift_remove(path)?;
        if entry.credential_scope != credential_scope {
            host.bytes = host.bytes.saturating_sub(entry.bytes);
            if host.entries.is_empty() {
                self.hosts.remove(host_id);
            }
            return None;
        }
        let cloned = entry.clone();
        host.entries.insert(path.to_owned(), entry);
        Some(cloned)
    }

    /// Inserts or updates `(host_id, path)` with `etag` and `payload`, enforcing per-host limits.
    pub fn set(
        &mut self,
        host_id: &str,
        credential_scope: &str,
        path: &str,
        etag: String,
        payload: Value,
        raw_bytes: Option<usize>,
    ) {
        let bytes = raw_bytes.unwrap_or_else(|| estimate_bytes(&payload));
        if bytes > self.max_bytes_per_host || self.max_entries_per_host == 0 {
            self.delete(host_id, path);
            return;
        }
        let host = self.hosts.entry(host_id.to_owned()).or_default();
        if let Some(existing) = host.entries.shift_remove(path) {
            host.bytes = host.bytes.saturating_sub(existing.bytes);
        }
        host.entries.insert(
            path.to_owned(),
            PeerGetEtagCacheEntry { etag, credential_scope: credential_scope.to_owned(), payload, bytes },
        );
        host.bytes = host.bytes.saturating_add(bytes);
        while host.entries.len() > self.max_entries_per_host || host.bytes > self.max_bytes_per_host {
            let Some((_, oldest)) = host.entries.shift_remove_index(0) else {
                break;
            };
            host.bytes = host.bytes.saturating_sub(oldest.bytes);
        }
        if host.entries.is_empty() {
            self.hosts.remove(host_id);
        }
    }

    /// Deletes one cached path for `host_id`.
    pub fn delete(&mut self, host_id: &str, path: &str) {
        let Some(host) = self.hosts.get_mut(host_id) else {
            return;
        };
        if let Some(existing) = host.entries.shift_remove(path) {
            host.bytes = host.bytes.saturating_sub(existing.bytes);
        }
        if host.entries.is_empty() {
            self.hosts.remove(host_id);
        }
    }

    /// Evicts every cached response for `host_id`.
    pub fn clear_host(&mut self, host_id: &str) {
        self.hosts.remove(host_id);
    }

    /// Evicts every cached response across all hosts.
    pub fn clear_all(&mut self) {
        self.hosts.clear();
    }

    /// Current entry count for `host_id` (observability / tests).
    #[must_use]
    pub fn host_entry_count(&self, host_id: &str) -> usize {
        self.hosts.get(host_id).map_or(0, |h| h.entries.len())
    }

    /// Current accounted bytes for `host_id` (observability / tests).
    #[must_use]
    pub fn host_bytes(&self, host_id: &str) -> usize {
        self.hosts.get(host_id).map_or(0, |h| h.bytes)
    }
}

/// Executes a JSON request on `client`, using `cache` for cacheable conditional `GET` calls.
pub(crate) async fn execute_json_with_etag_cache(
    cache: &Mutex<PeerGetEtagCache>,
    host_id: &str,
    credential_scope: &str,
    client: &Arc<dyn PeerClient>,
    mut req: PeerRequest,
    current: &Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<PeerRegistryResponse, PeerRegistryError> {
    let cacheable_get = req.method.as_deref().unwrap_or("GET") == "GET"
        && req.body.is_none()
        && req.raw_body.is_none()
        && req.if_none_match.is_none()
        && client.supports_json_response();
    if !cacheable_get {
        let val = client.json(req).await?;
        return Ok(PeerRegistryResponse::Json(val));
    }
    let path = req.path.clone();
    let cached = cache.lock().unwrap_or_else(PoisonError::into_inner).get(host_id, credential_scope, &path);
    if let Some(entry) = &cached {
        req.if_none_match = Some(entry.etag.clone());
    }
    match client.json_response(req).await? {
        PeerJsonResponse::NotModified { etag } => {
            let Some(entry) = cached else {
                return Err(PeerRegistryError::Transport(PeerTransportError::new(
                    PeerTransportErrorCode::InvalidResponse,
                    Some(304),
                    None,
                    None,
                    None,
                    None,
                )));
            };
            if current() {
                cache.lock().unwrap_or_else(PoisonError::into_inner).set(
                    host_id,
                    credential_scope,
                    &path,
                    etag.unwrap_or(entry.etag),
                    entry.payload.clone(),
                    Some(entry.bytes),
                );
            }
            Ok(PeerRegistryResponse::Json(entry.payload))
        }
        PeerJsonResponse::Modified { value, etag, bytes } => {
            if current() {
                let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(tag) = etag
                    && !value.is_null()
                {
                    guard.set(host_id, credential_scope, &path, tag, value.clone(), Some(bytes));
                } else {
                    guard.delete(host_id, &path);
                }
            }
            Ok(PeerRegistryResponse::Json(value))
        }
    }
}

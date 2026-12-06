//! port-of: main/services/web-search-credential-core.test.ts
//!
//! Web Search credential names (`main/services/web-search-credential-core.ts`) and the extraction
//! key pool the extract-mode model needs.
//!
//! Web Search credentials live in the encrypted key store under their own prefix, never in a chat
//! provider's slot: `web-search:<provider>:api-key` for a search provider and
//! `web-extract:cloudflare-workers-ai:api-key` for extraction (`webSearchCredentialReference`).
//! Every read is bound (`getProviderKey(secretId, binding)`) to the credential's fixed origin, so
//! a value stored under the same id for another endpoint is never used. A pooled entry beyond
//! `primary` is `<base>:pool:<entry id>`, and the pool index is `<base>:pool-index`
//! (`web-search-key-pool-core.ts`); a key saved before pools existed (no index) is the single
//! primary entry.

use crate::search::key_pool::{KeyPool, KeyPoolStrategy, PooledKey};
use crate::search::registry::{ProviderConfig, web_search_provider_definition};

/// `WEB_SEARCH_CREDENTIAL_PREFIX`.
pub const WEB_SEARCH_CREDENTIAL_PREFIX: &str = "web-search:";
/// `WEB_EXTRACT_CREDENTIAL_PREFIX`.
pub const WEB_EXTRACT_CREDENTIAL_PREFIX: &str = "web-extract:";
/// `WEB_SEARCH_API_KEY_SLOT`.
pub const WEB_SEARCH_API_KEY_SLOT: &str = "api-key";
/// The only extraction pool (`WebExtractKeyPoolId`).
pub const WEB_EXTRACT_POOL_ID: &str = "cloudflare-workers-ai";
/// The fixed origin every extraction credential is bound to (`WEB_EXTRACT_CREDENTIAL_ORIGINS`).
pub const WEB_EXTRACT_ORIGIN: &str = "https://api.cloudflare.com";
/// `WEB_SEARCH_KEY_POOL_PRIMARY_ENTRY_ID`.
pub const WEB_SEARCH_POOL_PRIMARY_ENTRY_ID: &str = "primary";
/// `MAX_WEB_SEARCH_KEY_POOL_ENTRIES`.
pub const MAX_WEB_SEARCH_KEY_POOL_ENTRIES: usize = 8;
/// `MAX_WEB_SEARCH_PROVIDER_ENDPOINT_CHARS` (UTF-16 code units).
pub const MAX_WEB_SEARCH_PROVIDER_ENDPOINT_CHARS: usize = 2_048;

/// The search provider's own secret id (`web-search:<provider>:api-key`).
pub fn web_search_secret_id(provider_id: &str) -> String {
    format!("{WEB_SEARCH_CREDENTIAL_PREFIX}{provider_id}:{WEB_SEARCH_API_KEY_SLOT}")
}

/// The extraction pool's base secret id (`web-extract:<pool>:api-key`).
pub fn web_extract_secret_id(pool_id: &str) -> String {
    format!("{WEB_EXTRACT_CREDENTIAL_PREFIX}{pool_id}:{WEB_SEARCH_API_KEY_SLOT}")
}

/// The extraction credential's binding (`webSearchCredentialReference(...).binding`): the exact
/// `JSON.stringify` text TS stores beside the key, bound to the fixed API origin only.
pub fn web_extract_binding(pool_id: &str) -> String {
    serde_json::json!({
        "version": 1,
        "providerId": pool_id,
        "credentialSlot": WEB_SEARCH_API_KEY_SLOT,
        "endpoint": WEB_EXTRACT_ORIGIN,
    })
    .to_string()
}

/// `webSearchKeyPoolEntrySecretId` for a search provider's base secret id.
pub fn web_search_entry_secret_id(base_secret_id: &str, entry_id: &str) -> Option<String> {
    if !is_entry_id(entry_id) {
        return None;
    }
    Some(if entry_id == WEB_SEARCH_POOL_PRIMARY_ENTRY_ID {
        base_secret_id.to_owned()
    } else {
        format!("{base_secret_id}:pool:{entry_id}")
    })
}

/// `webSearchKeyPoolIndexSecretId`.
pub fn web_search_index_secret_id(base_secret_id: &str) -> String {
    format!("{base_secret_id}:pool-index")
}

/// `credentialOrigin`: Exa's keyed credential binds to its direct API origin (never the
/// anonymous MCP one); any other provider binds to its configured endpoint or fixed origin.
fn credential_origin(provider_id: &str, config: Option<&ProviderConfig>) -> Result<String, String> {
    let definition =
        web_search_provider_definition(provider_id).ok_or_else(|| "Unknown Web Search provider.".to_owned())?;
    if provider_id == "exa" {
        return definition
            .fixed_origins
            .get(1)
            .or_else(|| definition.fixed_origins.first())
            .map(|origin| (*origin).to_owned())
            .ok_or_else(|| "Web Search exa requires an explicit endpoint.".to_owned());
    }
    if let Some(endpoint) = config.and_then(|c| c.endpoint.as_deref()) {
        return normalized_endpoint(provider_id, endpoint);
    }
    definition
        .fixed_origins
        .first()
        .map(|origin| (*origin).to_owned())
        .ok_or_else(|| format!("Web Search {provider_id} requires an explicit endpoint."))
}

/// `normalizedEndpoint`: a credential-free HTTP(S) URL without trailing slashes on its path.
fn normalized_endpoint(provider_id: &str, endpoint: &str) -> Result<String, String> {
    let trimmed = crate::js_trim(endpoint);
    // TS checks the raw value: its UTF-16 length and any control character, even at the ends.
    if trimmed.is_empty()
        || endpoint.encode_utf16().count() > MAX_WEB_SEARCH_PROVIDER_ENDPOINT_CHARS
        || endpoint.chars().any(|c| (c as u32) <= 0x1f || (0x7f..=0x9f).contains(&(c as u32)))
    {
        return Err(format!("Web Search {provider_id} endpoint is invalid."));
    }
    let mut parsed = url::Url::parse(trimmed).map_err(|_| format!("Web Search {provider_id} endpoint is invalid."))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some_and(|q| !q.is_empty())
        || parsed.fragment().is_some_and(|f| !f.is_empty())
    {
        return Err(format!("Web Search {provider_id} endpoint is invalid."));
    }
    let keep_root = parsed.path() == "/";
    let trimmed_path = if keep_root { "/".to_owned() } else { parsed.path().trim_end_matches('/').to_owned() };
    parsed.set_path(&trimmed_path);
    Ok(parsed.to_string().trim_end_matches('/').to_owned() + if keep_root { "/" } else { "" })
}

/// `webSearchCredentialReference(...).binding`: the exact `JSON.stringify` text TS stores
/// beside the key, bound to the provider's fixed origin (or its configured endpoint).
pub fn web_search_binding(provider_id: &str, config: Option<&ProviderConfig>) -> Result<String, String> {
    let endpoint = credential_origin(provider_id, config)?;
    let mut o = aiden_json::Object::new();
    o.insert("version", aiden_json::Value::Number(1.0));
    o.insert("providerId", aiden_json::Value::from(provider_id));
    o.insert("credentialSlot", aiden_json::Value::from(WEB_SEARCH_API_KEY_SLOT));
    o.insert("endpoint", aiden_json::Value::from(endpoint.as_str()));
    if let Some(zone) = config.and_then(|c| c.zone.as_deref()) {
        o.insert("zone", aiden_json::Value::from(zone));
    }
    Ok(aiden_json::to_string(&aiden_json::Value::Object(o)))
}

/// `isWebSearchKeyPoolEntryId`: `^[A-Za-z0-9_-]{1,64}$`.
fn is_entry_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `webSearchKeyPoolEntrySecretId`: the primary entry keeps the base id. `None` for an entry id
/// TS would refuse.
pub fn web_extract_entry_secret_id(pool_id: &str, entry_id: &str) -> Option<String> {
    if !is_entry_id(entry_id) {
        return None;
    }
    let base = web_extract_secret_id(pool_id);
    Some(if entry_id == WEB_SEARCH_POOL_PRIMARY_ENTRY_ID { base } else { format!("{base}:pool:{entry_id}") })
}

/// `webSearchKeyPoolIndexSecretId`.
pub fn web_extract_index_secret_id(pool_id: &str) -> String {
    format!("{}:pool-index", web_extract_secret_id(pool_id))
}

/// `parseWebSearchKeyPoolDocument`, keeping what loading needs: the strategy and the entry ids in
/// order. Anything malformed, duplicated, oversized or future-versioned is `None` ("no index").
fn parse_pool_index(raw: &str) -> Option<(KeyPoolStrategy, Vec<String>)> {
    if raw.is_empty() || raw.len() > 64 * 1_024 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let object = value.as_object()?;
    if object.get("version").and_then(serde_json::Value::as_f64) != Some(1.0) {
        return None;
    }
    let strategy = match object.get("strategy").and_then(serde_json::Value::as_str)? {
        "ordered" => KeyPoolStrategy::Ordered,
        "round-robin" => KeyPoolStrategy::RoundRobin,
        _ => return None,
    };
    let entries = object.get("entries")?.as_array()?;
    if entries.len() > MAX_WEB_SEARCH_KEY_POOL_ENTRIES {
        return None;
    }
    let mut ids: Vec<String> = Vec::with_capacity(entries.len());
    for candidate in entries {
        let candidate = candidate.as_object()?;
        let id = candidate.get("id")?.as_str()?;
        if !is_entry_id(id) || ids.iter().any(|seen| seen == id) {
            return None;
        }
        let added_at = candidate.get("addedAt")?.as_f64()?;
        if added_at.fract() != 0.0 || !(0.0..=9_007_199_254_740_991.0).contains(&added_at) {
            return None;
        }
        ids.push(id.to_owned());
    }
    Some((strategy, ids))
}

/// `loadPool` for a pool-capable search provider (`tavily` today): the index, or the lone
/// primary entry, then each entry's key in index order, keeping only keys that exist.
pub fn web_search_key_pool(provider_id: &str, read: impl Fn(&str) -> Option<String>) -> KeyPool {
    let base = web_search_secret_id(provider_id);
    let (strategy, entries) = read(&web_search_index_secret_id(&base))
        .as_deref()
        .and_then(parse_pool_index)
        .unwrap_or_else(|| (KeyPoolStrategy::Ordered, vec![WEB_SEARCH_POOL_PRIMARY_ENTRY_ID.to_owned()]));
    let keys = entries
        .into_iter()
        .filter_map(|id| {
            let secret_id = web_search_entry_secret_id(&base, &id)?;
            read(&secret_id).map(|key| PooledKey { id, key })
        })
        .collect();
    KeyPool { strategy, keys }
}

/// `loadPool` for the extraction credential: the index (or the lone primary entry when there is
/// none), then each entry's key, keeping only the keys that exist. `read` looks one secret id up
/// in the encrypted store bound to [`web_extract_binding`]; it is only ever handed `web-extract:`
/// ids, never a chat provider's. Without a key the pool is empty and extract mode stays off.
pub fn web_extract_key_pool(read: impl Fn(&str) -> Option<String>) -> KeyPool {
    let (strategy, entries) = read(&web_extract_index_secret_id(WEB_EXTRACT_POOL_ID))
        .as_deref()
        .and_then(parse_pool_index)
        .unwrap_or_else(|| (KeyPoolStrategy::Ordered, vec![WEB_SEARCH_POOL_PRIMARY_ENTRY_ID.to_owned()]));
    let keys = entries
        .into_iter()
        .filter_map(|id| {
            let secret_id = web_extract_entry_secret_id(WEB_EXTRACT_POOL_ID, &id)?;
            read(&secret_id).map(|key| PooledKey { id, key })
        })
        .collect();
    KeyPool { strategy, keys }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Extraction ids and bindings (the TS reference case is ported in tests/parity).
    #[test]
    fn extraction_keys_live_in_their_own_namespace_and_never_a_chat_provider_slot() {
        assert_eq!(
            web_extract_entry_secret_id(WEB_EXTRACT_POOL_ID, "primary").as_deref(),
            Some("web-extract:cloudflare-workers-ai:api-key")
        );
        assert_eq!(
            web_extract_entry_secret_id(WEB_EXTRACT_POOL_ID, "k2").as_deref(),
            Some("web-extract:cloudflare-workers-ai:api-key:pool:k2")
        );
        assert_eq!(web_extract_entry_secret_id(WEB_EXTRACT_POOL_ID, "../x"), None);
        assert_eq!(
            web_extract_index_secret_id(WEB_EXTRACT_POOL_ID),
            "web-extract:cloudflare-workers-ai:api-key:pool-index"
        );
        assert_eq!(web_search_secret_id("brave"), "web-search:brave:api-key");
        // Byte-equal to TS `JSON.stringify` of the reference binding.
        assert_eq!(
            web_extract_binding(WEB_EXTRACT_POOL_ID),
            r#"{"version":1,"providerId":"cloudflare-workers-ai","credentialSlot":"api-key","endpoint":"https://api.cloudflare.com"}"#
        );
        let asked = std::cell::RefCell::new(Vec::new());
        let pool = web_extract_key_pool(|id| {
            asked.borrow_mut().push(id.to_owned());
            (id == "web-extract:cloudflare-workers-ai:api-key").then(|| "cf-key".to_owned())
        });
        assert_eq!(pool.keys.len(), 1);
        assert_eq!(pool.keys[0].id, "primary");
        assert_eq!(pool.strategy, KeyPoolStrategy::Ordered);
        assert!(!format!("{pool:?}").contains("cf-key"));
        assert!(asked.borrow().iter().all(|id| id.starts_with(WEB_EXTRACT_CREDENTIAL_PREFIX)), "{:?}", asked.borrow());
        assert!(web_extract_key_pool(|_| None).keys.is_empty());
    }

    #[test]
    fn a_saved_pool_index_orders_the_extraction_keys_and_drops_missing_ones() {
        let index = r#"{"version":1,"strategy":"round-robin","entries":[{"id":"k2","label":"Second","addedAt":5},{"id":"primary","label":"Key 1","addedAt":0},{"id":"gone","label":"x","addedAt":1}]}"#;
        let pool = web_extract_key_pool(|id| match id {
            "web-extract:cloudflare-workers-ai:api-key:pool-index" => Some(index.to_owned()),
            "web-extract:cloudflare-workers-ai:api-key" => Some("first".to_owned()),
            "web-extract:cloudflare-workers-ai:api-key:pool:k2" => Some("second".to_owned()),
            _ => None,
        });
        assert_eq!(pool.strategy, KeyPoolStrategy::RoundRobin);
        assert_eq!(pool.keys.iter().map(|key| key.id.as_str()).collect::<Vec<_>>(), ["k2", "primary"]);
        assert_eq!(pool.keys[0].key, "second");
        // A malformed index is no index: the primary key alone.
        let pool = web_extract_key_pool(|id| match id {
            "web-extract:cloudflare-workers-ai:api-key:pool-index" => Some(r#"{"version":2}"#.to_owned()),
            "web-extract:cloudflare-workers-ai:api-key" => Some("first".to_owned()),
            _ => None,
        });
        assert_eq!(pool.keys.iter().map(|key| key.id.as_str()).collect::<Vec<_>>(), ["primary"]);
    }
}

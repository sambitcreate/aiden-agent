//! Authenticated owner-authored URL watch bindings for Bot event routines
//! (`main/services/bot-routine-events/url-watch-authority.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_bots::capability::shared::CapabilityError;
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::routine_trigger::parse_bot_watch_url;
use aiden_bots::types::is_path_safe_bot_capability_id;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::runtime_scope::run_blocking_scoped;
use crate::util::BoxFuture;

pub const BOT_URL_WATCH_AUTHORITY_MAX_ENTRIES: usize = 4_096;
pub const BOT_URL_WATCH_AUTHORITY_MAX_BYTES: usize = 1024 * 1024;
/// `BOT_LIMITS.idChars`.
const BOT_ID_MAX_CHARS: usize = 160;
const ROUTINE_ID_MAX_CHARS: usize = 128;

/// `BotUrlWatchOwnerGrant`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotUrlWatchOwnerGrant {
    pub bot_id: String,
    pub routine_id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotUrlWatchAuthorityState {
    version: u32,
    owner_sources: Vec<BotUrlWatchOwnerGrant>,
}

/// `BotUrlWatchAuthorityPersistence`.
#[async_trait]
pub trait BotUrlWatchAuthorityPersistence: Send + Sync {
    async fn read(&self) -> Result<Option<String>, String>;
    async fn write(
        &self,
        previous: Option<String>,
        next: String,
        assert_current: Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), String>;
}

/// `BotUrlWatchAuthority`.
#[async_trait]
pub trait BotUrlWatchAuthority: Send + Sync {
    async fn is_owner_approved(&self, bot_id: &str, routine_id: &str, url: &str) -> bool;
    async fn owner_sources_for_bot(&self, bot_id: &str) -> HashMap<String, String>;
    async fn approve_owner_source(&self, bot_id: &str, routine_id: &str, url: &str) -> Result<(), String>;
    async fn revoke(&self, bot_id: &str, routine_id: &str) -> Result<(), String>;
    async fn forget_bot(&self, bot_id: &str) -> Result<(), String>;
}

fn invalid_authority() -> String {
    "Invalid URL watch authority storage.".to_owned()
}

fn parse_grant(value: &serde_json::Value) -> Result<BotUrlWatchOwnerGrant, String> {
    let Some(obj) = value.as_object() else {
        return Err(invalid_authority());
    };
    if obj.len() != 3 || !obj.contains_key("botId") || !obj.contains_key("routineId") || !obj.contains_key("url") {
        return Err(invalid_authority());
    }
    let Some(bot_id) = obj.get("botId").and_then(serde_json::Value::as_str) else {
        return Err(invalid_authority());
    };
    let Some(routine_id) = obj.get("routineId").and_then(serde_json::Value::as_str) else {
        return Err(invalid_authority());
    };
    let Some(url) = obj.get("url").and_then(serde_json::Value::as_str) else {
        return Err(invalid_authority());
    };
    if !is_path_safe_bot_capability_id(bot_id, BOT_ID_MAX_CHARS)
        || !is_path_safe_bot_capability_id(routine_id, ROUTINE_ID_MAX_CHARS)
        || parse_bot_watch_url(url).as_deref() != Some(url)
    {
        return Err(invalid_authority());
    }
    Ok(BotUrlWatchOwnerGrant { bot_id: bot_id.to_owned(), routine_id: routine_id.to_owned(), url: url.to_owned() })
}

fn parse_authority_state(raw: Option<&str>) -> Result<BotUrlWatchAuthorityState, String> {
    let Some(raw) = raw else {
        return Ok(BotUrlWatchAuthorityState { version: 1, owner_sources: Vec::new() });
    };
    if raw.len() > BOT_URL_WATCH_AUTHORITY_MAX_BYTES {
        return Err(invalid_authority());
    }
    let parsed: serde_json::Value = serde_json::from_str(raw).map_err(|_| invalid_authority())?;
    let Some(obj) = parsed.as_object() else {
        return Err(invalid_authority());
    };
    if obj.len() != 2 || !obj.contains_key("version") || !obj.contains_key("ownerSources") {
        return Err(invalid_authority());
    }
    if obj.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Err(invalid_authority());
    }
    let Some(entries) = obj.get("ownerSources").and_then(serde_json::Value::as_array) else {
        return Err(invalid_authority());
    };
    if entries.len() > BOT_URL_WATCH_AUTHORITY_MAX_ENTRIES {
        return Err(invalid_authority());
    }
    let mut seen = HashSet::new();
    let mut owner_sources = Vec::with_capacity(entries.len());
    for entry in entries {
        let grant = parse_grant(entry)?;
        let key = format!("{}\0{}", grant.bot_id, grant.routine_id);
        if !seen.insert(key) {
            return Err(invalid_authority());
        }
        owner_sources.push(grant);
    }
    Ok(BotUrlWatchAuthorityState { version: 1, owner_sources })
}

struct UrlWatchAuthorityImpl {
    persistence: Arc<dyn BotUrlWatchAuthorityPersistence>,
    serial: AsyncMutex<()>,
}

#[async_trait]
impl BotUrlWatchAuthority for UrlWatchAuthorityImpl {
    async fn owner_sources_for_bot(&self, bot_id: &str) -> HashMap<String, String> {
        let Ok(raw) = self.persistence.read().await else {
            return HashMap::new();
        };
        let Ok(state) = parse_authority_state(raw.as_deref()) else {
            return HashMap::new();
        };
        let mut grants = HashMap::new();
        for entry in state.owner_sources {
            if entry.bot_id == bot_id {
                grants.insert(entry.routine_id, entry.url);
            }
        }
        grants
    }

    async fn is_owner_approved(&self, bot_id: &str, routine_id: &str, url: &str) -> bool {
        let Some(normalized) = parse_bot_watch_url(url) else {
            return false;
        };
        self.owner_sources_for_bot(bot_id).await.get(routine_id).is_some_and(|u| u == &normalized)
    }

    async fn approve_owner_source(&self, bot_id: &str, routine_id: &str, url: &str) -> Result<(), String> {
        if !is_path_safe_bot_capability_id(bot_id, BOT_ID_MAX_CHARS)
            || !is_path_safe_bot_capability_id(routine_id, ROUTINE_ID_MAX_CHARS)
        {
            return Err("Invalid URL watch authority identity.".to_owned());
        }
        let Some(normalized) = parse_bot_watch_url(url) else {
            return Err("Invalid URL watch authority address.".to_owned());
        };
        let _guard = self.serial.lock().await;
        let previous = self.persistence.read().await?;
        let mut state = parse_authority_state(previous.as_deref())?;
        if let Some(existing) =
            state.owner_sources.iter_mut().find(|e| e.bot_id == bot_id && e.routine_id == routine_id)
        {
            if existing.url == normalized {
                return Ok(());
            }
            existing.url = normalized;
        } else {
            if state.owner_sources.len() >= BOT_URL_WATCH_AUTHORITY_MAX_ENTRIES {
                return Err("Protected URL watch authority storage is full.".to_owned());
            }
            state.owner_sources.push(BotUrlWatchOwnerGrant {
                bot_id: bot_id.to_owned(),
                routine_id: routine_id.to_owned(),
                url: normalized,
            });
        }
        let next = serde_json::to_string(&state).map_err(|e| e.to_string())?;
        if next.len() > BOT_URL_WATCH_AUTHORITY_MAX_BYTES {
            return Err("Protected URL watch authority storage is full.".to_owned());
        }
        self.persistence.write(previous, next, Arc::new(|| Box::pin(async { Ok(()) })), Arc::new(|| true)).await
    }

    async fn revoke(&self, bot_id: &str, routine_id: &str) -> Result<(), String> {
        let _guard = self.serial.lock().await;
        let previous = self.persistence.read().await?;
        let state = parse_authority_state(previous.as_deref())?;
        let kept: Vec<BotUrlWatchOwnerGrant> = state
            .owner_sources
            .iter()
            .filter(|e| !(e.bot_id == bot_id && e.routine_id == routine_id))
            .cloned()
            .collect();
        if kept.len() == state.owner_sources.len() {
            return Ok(());
        }
        let next = serde_json::to_string(&BotUrlWatchAuthorityState { version: 1, owner_sources: kept })
            .map_err(|e| e.to_string())?;
        self.persistence.write(previous, next, Arc::new(|| Box::pin(async { Ok(()) })), Arc::new(|| true)).await
    }

    async fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        let _guard = self.serial.lock().await;
        let previous = self.persistence.read().await?;
        let state = parse_authority_state(previous.as_deref())?;
        let kept: Vec<BotUrlWatchOwnerGrant> =
            state.owner_sources.iter().filter(|e| e.bot_id != bot_id).cloned().collect();
        if kept.len() == state.owner_sources.len() {
            return Ok(());
        }
        let next = serde_json::to_string(&BotUrlWatchAuthorityState { version: 1, owner_sources: kept })
            .map_err(|e| e.to_string())?;
        self.persistence.write(previous, next, Arc::new(|| Box::pin(async { Ok(()) })), Arc::new(|| true)).await
    }
}

/// `createBotUrlWatchAuthority`.
pub fn create_bot_url_watch_authority(
    persistence: Arc<dyn BotUrlWatchAuthorityPersistence>,
) -> Arc<dyn BotUrlWatchAuthority> {
    Arc::new(UrlWatchAuthorityImpl { persistence, serial: AsyncMutex::new(()) })
}

/// Keeps the approvals in the Bots' authenticated capability document, where a Bot's own file
/// access cannot change them.
pub struct CapabilityUrlWatchPersistence(pub Arc<BotCapabilityStore>);

#[async_trait]
impl BotUrlWatchAuthorityPersistence for CapabilityUrlWatchPersistence {
    async fn read(&self) -> Result<Option<String>, String> {
        let store = self.0.clone();
        run_blocking_scoped(move |_| store.get_url_watch_authority_state().map_err(|error| error.to_string())).await?
    }

    async fn write(
        &self,
        previous: Option<String>,
        next: String,
        assert_current: Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), String> {
        let store = self.0.clone();
        run_blocking_scoped(move |runtime| {
            let assert_current = || runtime.block_on(assert_current()).map_err(CapabilityError::Unavailable);
            store
                .save_url_watch_authority_state(previous.as_deref(), &next, &assert_current, &|| is_current())
                .map_err(|error| error.to_string())
        })
        .await?
    }
}

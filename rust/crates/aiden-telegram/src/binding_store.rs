//! Durable Telegram-to-Bot binding store with v1/v2->v3 migration and
//! rollback-protected authority checkpointing.
//! Port of `main/services/telegram/telegram-bot-binding-store.ts`.

use aiden_core::{Clock, SystemClock};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::Value as JsonValue;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

pub use crate::types::TelegramBotBinding;

/// Input for creating or re-enabling a Telegram Bot binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramBotBindingInput {
    pub bot_id: String,
    pub profile: String,
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub workspace_id: String,
    pub backing_workspace_id: String,
}

/// Hard bounds on binding fields and count.
pub const MAX_PROFILE_CHARS: usize = 32;
pub const MAX_BOT_ID_CHARS: usize = 160;
pub const MAX_WORKSPACE_ID_CHARS: usize = 160;
pub const MAX_BACKING_CHAT_ID_CHARS: usize = 64;
pub const MAX_BINDINGS: usize = 256;

const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const CONSUMED_BOOTSTRAP: &str = "consumed";

/// Platform-appropriate computer noun ("Mac" on macOS, "computer" elsewhere).
pub fn local_computer_noun() -> &'static str {
    if cfg!(target_os = "macos") { "Mac" } else { "computer" }
}

/// Fixed product-safe message when Telegram routing data is unavailable or tampered with.
pub fn telegram_bot_binding_store_unavailable_message() -> String {
    format!("Telegram routing data is unavailable. Open Aiden on your {} to repair it.", local_computer_noun())
}

/// Fail-closed error returned when binding storage is corrupt, unsupported, or rolled back.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct TelegramBotBindingStoreUnavailableError(pub String);

impl Default for TelegramBotBindingStoreUnavailableError {
    fn default() -> Self {
        Self(telegram_bot_binding_store_unavailable_message())
    }
}

/// Rollback-authority persistence seam (Keychain / Secret Service in production, in-memory in tests).
#[async_trait]
pub trait TelegramBotBindingRollbackAuthority: Send + Sync {
    async fn load(&self) -> Result<Option<String>, String>;
    async fn store(&self, value: &str, expected: Option<&str>) -> Result<(), String>;
}

/// Pair of rollback-authority checkpoints (`head` + one-way `bootstrap` marker).
#[derive(Clone)]
pub struct TelegramBotBindingAuthorityPair {
    pub head: Arc<dyn TelegramBotBindingRollbackAuthority>,
    pub bootstrap: Arc<dyn TelegramBotBindingRollbackAuthority>,
}

/// Test seams fired around each stage of a protected authority transition.
#[async_trait]
pub trait TelegramBotBindingTransitionHooks: Send + Sync {
    async fn before_pending(&self) -> Result<(), String> {
        Ok(())
    }
    async fn after_pending(&self) -> Result<(), String> {
        Ok(())
    }
    async fn after_file(&self) -> Result<(), String> {
        Ok(())
    }
    async fn after_commit(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TelegramBotBindingState {
    version: u32,
    generation: i64,
    bindings: Vec<TelegramBotBinding>,
}

impl Default for TelegramBotBindingState {
    fn default() -> Self {
        Self { version: 3, generation: 0, bindings: Vec::new() }
    }
}

/// Stable JSON key for an exact Telegram route; omitted thread means a DM.
pub fn telegram_bot_binding_target_key(profile: &str, chat_id: i64, thread_id: Option<i64>) -> String {
    match thread_id {
        Some(tid) => serde_json::json!([profile, chat_id, tid]).to_string(),
        None => serde_json::json!([profile, chat_id, "dm"]).to_string(),
    }
}

fn valid_timestamp(v: i64) -> bool {
    (0..=MAX_SAFE_INT).contains(&v)
}

fn valid_chat_id(v: i64) -> bool {
    v != 0 && v.abs() <= MAX_SAFE_INT
}

fn valid_positive_id(v: i64) -> bool {
    v > 0 && v <= MAX_SAFE_INT
}

fn valid_id_chars(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn valid_bot_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_BOT_ID_CHARS && valid_id_chars(s)
}

fn valid_workspace_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_WORKSPACE_ID_CHARS && valid_id_chars(s)
}

fn valid_profile(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_PROFILE_CHARS && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn valid_backing_chat_id(s: &str) -> bool {
    if s.len() > MAX_BACKING_CHAT_ID_CHARS {
        return false;
    }
    let Some(rest) = s.strip_prefix("telegram-bot-") else {
        return false;
    };
    let groups: Vec<&str> = rest.split('-').collect();
    let hex = |g: &str| g.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    groups.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&groups).all(|(n, g)| g.len() == *n && hex(g))
        && groups[2].starts_with('4')
        && groups[3].starts_with(['8', '9', 'a', 'b'])
}

fn normalize_bot_id(value: &str) -> Result<String, String> {
    let bot_id = value.trim();
    if !valid_bot_id(bot_id) {
        return Err("The bot id is invalid or too long.".to_owned());
    }
    Ok(bot_id.to_owned())
}

fn normalize_profile(value: &str) -> Result<String, String> {
    let profile = value.trim().to_ascii_lowercase();
    if !valid_profile(&profile) || profile == "main" || profile == "active" {
        return Err("The Telegram profile is invalid or reserved.".to_owned());
    }
    Ok(profile)
}

fn normalize_chat_id(value: i64) -> Result<i64, String> {
    if !valid_chat_id(value) {
        return Err("A valid Telegram chat id is required.".to_owned());
    }
    Ok(value)
}

fn normalize_thread_id(value: Option<i64>) -> Result<Option<i64>, String> {
    match value {
        None => Ok(None),
        Some(v) if valid_positive_id(v) => Ok(Some(v)),
        Some(_) => Err("A Telegram thread id must be a positive integer.".to_owned()),
    }
}

fn normalize_owner_user_id(value: i64) -> Result<i64, String> {
    if !valid_positive_id(value) {
        return Err("A valid Telegram owner id is required.".to_owned());
    }
    Ok(value)
}

fn normalize_workspace_id(value: &str) -> Result<String, String> {
    let ws = value.trim();
    if !valid_workspace_id(ws) {
        return Err("The workspace id is invalid or too long.".to_owned());
    }
    Ok(ws.to_owned())
}

fn normalize_input(input: TelegramBotBindingInput) -> Result<TelegramBotBindingInput, String> {
    Ok(TelegramBotBindingInput {
        bot_id: normalize_bot_id(&input.bot_id)?,
        profile: normalize_profile(&input.profile)?,
        chat_id: normalize_chat_id(input.chat_id)?,
        thread_id: normalize_thread_id(input.thread_id)?,
        owner_user_id: normalize_owner_user_id(input.owner_user_id)?,
        workspace_id: normalize_workspace_id(&input.workspace_id)?,
        backing_workspace_id: normalize_workspace_id(&input.backing_workspace_id)?,
    })
}

fn project_binding(value: &JsonValue, migrate_v1: bool) -> Option<TelegramBotBinding> {
    let obj = value.as_object()?;
    let bot_id = obj.get("botId")?.as_str()?;
    let profile = obj.get("profile")?.as_str()?;
    let chat_id = obj.get("chatId")?.as_i64()?;
    let thread_id = match obj.get("threadId") {
        None => None,
        Some(v) => {
            let tid = v.as_i64()?;
            if !valid_positive_id(tid) {
                return None;
            }
            Some(tid)
        }
    };
    let owner_user_id = obj.get("ownerUserId")?.as_i64()?;
    let workspace_id = obj.get("workspaceId")?.as_str()?;
    let backing_workspace_id = if migrate_v1 { workspace_id } else { obj.get("backingWorkspaceId")?.as_str()? };
    let backing_chat_id = obj.get("backingChatId")?.as_str()?;
    let created_at = obj.get("createdAt")?.as_i64()?;
    let updated_at = obj.get("updatedAt")?.as_i64()?;
    let enabled = obj.get("enabled")?.as_bool()?;

    if !valid_bot_id(bot_id)
        || !valid_profile(profile)
        || !valid_chat_id(chat_id)
        || !valid_positive_id(owner_user_id)
        || !valid_workspace_id(workspace_id)
        || !valid_workspace_id(backing_workspace_id)
        || !valid_backing_chat_id(backing_chat_id)
        || !valid_timestamp(created_at)
        || !valid_timestamp(updated_at)
    {
        return None;
    }

    Some(TelegramBotBinding {
        bot_id: bot_id.to_owned(),
        profile: profile.to_owned(),
        chat_id,
        thread_id,
        owner_user_id,
        workspace_id: workspace_id.to_owned(),
        backing_workspace_id: backing_workspace_id.to_owned(),
        backing_chat_id: backing_chat_id.to_owned(),
        created_at,
        updated_at,
        enabled,
    })
}

fn has_exact_binding_keys(value: &JsonValue, allow_backing_workspace: bool) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.keys().all(|k| {
        matches!(
            k.as_str(),
            "botId"
                | "profile"
                | "chatId"
                | "threadId"
                | "ownerUserId"
                | "workspaceId"
                | "backingChatId"
                | "createdAt"
                | "updatedAt"
                | "enabled"
        ) || (allow_backing_workspace && k == "backingWorkspaceId")
    })
}

fn canonicalize_state(state: TelegramBotBindingState) -> TelegramBotBindingState {
    let mut projected = state.bindings;
    projected.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
    let mut bots = HashSet::new();
    let mut targets = HashSet::new();
    let mut bindings = Vec::new();
    for binding in projected {
        if bots.contains(&binding.bot_id) {
            continue;
        }
        let target = telegram_bot_binding_target_key(&binding.profile, binding.chat_id, binding.thread_id);
        if binding.enabled && targets.contains(&target) {
            continue;
        }
        bots.insert(binding.bot_id.clone());
        if binding.enabled {
            targets.insert(target);
        }
        bindings.push(binding);
        if bindings.len() >= MAX_BINDINGS {
            break;
        }
    }
    TelegramBotBindingState { version: 3, generation: state.generation, bindings }
}

fn normalize_state_value(value: &JsonValue) -> TelegramBotBindingState {
    let Some(obj) = value.as_object() else {
        return TelegramBotBindingState::default();
    };
    let version = obj.get("version").and_then(JsonValue::as_i64);
    if !matches!(version, Some(1..=3)) {
        return TelegramBotBindingState::default();
    }
    let Some(raw_bindings) = obj.get("bindings").and_then(JsonValue::as_array) else {
        return TelegramBotBindingState::default();
    };
    let migrate_v1 = version == Some(1);
    let generation = if version == Some(3) {
        obj.get("generation").and_then(JsonValue::as_i64).filter(|&g| valid_timestamp(g)).unwrap_or(0)
    } else {
        0
    };
    let projected: Vec<TelegramBotBinding> =
        raw_bindings.iter().filter_map(|item| project_binding(item, migrate_v1)).collect();
    canonicalize_state(TelegramBotBindingState { version: 3, generation, bindings: projected })
}

fn supported_state(value: &JsonValue) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let version = obj.get("version").and_then(JsonValue::as_i64);
    if !matches!(version, Some(1..=3)) {
        return false;
    }
    let Some(raw_bindings) = obj.get("bindings").and_then(JsonValue::as_array) else {
        return false;
    };
    if raw_bindings.len() > MAX_BINDINGS {
        return false;
    }
    if !obj.keys().all(|k| k == "version" || k == "bindings" || (version == Some(3) && k == "generation")) {
        return false;
    }
    if version == Some(3) && !obj.get("generation").and_then(JsonValue::as_i64).is_some_and(valid_timestamp) {
        return false;
    }

    let allow_backing_workspace = version != Some(1);
    let migrate_v1 = version == Some(1);
    let mut bots = HashSet::new();
    let mut targets = HashSet::new();
    for candidate in raw_bindings {
        if !has_exact_binding_keys(candidate, allow_backing_workspace) {
            return false;
        }
        let Some(binding) = project_binding(candidate, migrate_v1) else {
            return false;
        };
        if !bots.insert(binding.bot_id.clone()) {
            return false;
        }
        if !binding.enabled {
            continue;
        }
        let target = telegram_bot_binding_target_key(&binding.profile, binding.chat_id, binding.thread_id);
        if !targets.insert(target) {
            return false;
        }
    }
    true
}

fn authority_head(state: &TelegramBotBindingState) -> String {
    let canonical = canonicalize_state(state.clone());
    let json = serde_json::to_string(&canonical).unwrap_or_default();
    let digest = Sha256::digest(json.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}:{hex}", canonical.generation)
}

fn committed_authority(head: &str) -> String {
    format!("committed|{head}")
}

fn pending_authority(previous: &str, next: &str) -> String {
    format!("pending|{previous}|{next}")
}

fn pending_bootstrap(head: &str) -> String {
    format!("pending|{head}")
}

fn is_valid_head_token(token: &str) -> bool {
    let Some((gen_str, hash)) = token.split_once(':') else {
        return false;
    };
    !gen_str.is_empty()
        && gen_str.bytes().all(|b| b.is_ascii_digit())
        && hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

enum ParsedAuthority {
    Committed(String),
    Pending { previous: String, next: String },
}

fn parse_authority(value: &str) -> Result<ParsedAuthority, String> {
    let parts: Vec<&str> = value.split('|').collect();
    match parts.as_slice() {
        ["committed", head] if is_valid_head_token(head) => Ok(ParsedAuthority::Committed((*head).to_owned())),
        ["pending", previous, next] if is_valid_head_token(previous) && is_valid_head_token(next) => {
            Ok(ParsedAuthority::Pending { previous: (*previous).to_owned(), next: (*next).to_owned() })
        }
        _ => Err(telegram_bot_binding_store_unavailable_message()),
    }
}

/// Trait implemented by both the durable [`TelegramBotBindingStore`] and the
/// Linux-unsupported fail-closed store in `binding_platform`.
#[async_trait]
pub trait TelegramBotBindingStorePort: Send + Sync {
    async fn assert_healthy(&self) -> Result<(), String>;
    async fn list(&self, include_disabled: bool) -> Result<Vec<TelegramBotBinding>, String>;
    async fn get(&self, bot_id: &str, include_disabled: bool) -> Result<Option<TelegramBotBinding>, String>;
    async fn resolve(
        &self,
        profile: &str,
        chat_id: i64,
        thread_id: Option<i64>,
    ) -> Result<Option<TelegramBotBinding>, String>;
    async fn resolve_exact(
        &self,
        profile: &str,
        chat_id: i64,
        thread_id: Option<i64>,
    ) -> Result<Option<TelegramBotBinding>, String> {
        self.resolve(profile, chat_id, thread_id).await
    }
    async fn bind(&self, input: TelegramBotBindingInput) -> Result<TelegramBotBinding, String>;
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String>;
    async fn unbind_profile(&self, profile: &str) -> Result<usize, String>;
}

/// Options for [`TelegramBotBindingStore`].
pub struct TelegramBotBindingStoreOptions {
    pub root: PathBuf,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub authority: Option<TelegramBotBindingAuthorityPair>,
    pub transition_hooks: Option<Arc<dyn TelegramBotBindingTransitionHooks>>,
    pub create_backing_chat_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
}

impl TelegramBotBindingStoreOptions {
    pub fn new(root: PathBuf) -> Self {
        Self { root, now: None, authority: None, transition_hooks: None, create_backing_chat_id: None }
    }
}

fn system_now_ms() -> i64 {
    SystemClock::new().now_ms()
}

/// Durable, rollback-protected store for Telegram Bot bindings.
pub struct TelegramBotBindingStore {
    store: DataStore<TelegramBotBindingState>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    authority: Option<TelegramBotBindingAuthorityPair>,
    transition_hooks: Option<Arc<dyn TelegramBotBindingTransitionHooks>>,
    create_backing_chat_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    migrated: AsyncMutex<bool>,
    mutation_lock: AsyncMutex<()>,
}

impl TelegramBotBindingStore {
    pub fn new(options: TelegramBotBindingStoreOptions) -> Self {
        let root = options.root;
        let ds_opts = DataStoreOptions {
            max_bytes: Some(512 * 1024),
            file_mode: Some(0o600),
            preserve_corrupt_file: true,
            normalize: Some(Arc::new(normalize_state_value)),
            is_safe: Some(Arc::new(supported_state)),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..Default::default()
        };
        let store = DataStore::new(
            "telegram-bot-bindings.json",
            TelegramBotBindingState::default(),
            Arc::new(move || root.clone()),
            ds_opts,
        );
        Self {
            store,
            now: options.now.unwrap_or_else(|| Arc::new(system_now_ms)),
            authority: options.authority,
            transition_hooks: options.transition_hooks,
            create_backing_chat_id: options.create_backing_chat_id,
            migrated: AsyncMutex::new(false),
            mutation_lock: AsyncMutex::new(()),
        }
    }

    async fn bootstrap_authority(&self, file_head: &str) -> Result<(), String> {
        let Some(ref auth) = self.authority else {
            return Ok(());
        };
        let anchor = auth.head.load().await.map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        let marker = auth.bootstrap.load().await.map_err(|_| telegram_bot_binding_store_unavailable_message())?;

        if marker.as_deref() == Some(CONSUMED_BOOTSTRAP) {
            if anchor.is_none() {
                return Err(telegram_bot_binding_store_unavailable_message());
            }
            return Ok(());
        }
        let expected_pending = pending_bootstrap(file_head);
        let pending = match &marker {
            None => expected_pending.clone(),
            Some(m) if m == &expected_pending => m.clone(),
            Some(_) => return Err(telegram_bot_binding_store_unavailable_message()),
        };
        if marker.is_none() {
            auth.bootstrap.store(&pending, None).await.map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        }
        match anchor {
            None => {
                auth.head
                    .store(&committed_authority(file_head), None)
                    .await
                    .map_err(|_| telegram_bot_binding_store_unavailable_message())?;
            }
            Some(ref val) => match parse_authority(val)? {
                ParsedAuthority::Committed(h) if h == file_head => {}
                _ => return Err(telegram_bot_binding_store_unavailable_message()),
            },
        }
        auth.bootstrap
            .store(CONSUMED_BOOTSTRAP, Some(&pending))
            .await
            .map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        Ok(())
    }

    async fn reconcile_authority(&self, file_head: &str) -> Result<(), String> {
        let Some(ref auth) = self.authority else {
            return Ok(());
        };
        let marker = auth.bootstrap.load().await.map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        if marker.as_deref() != Some(CONSUMED_BOOTSTRAP) {
            return Err(telegram_bot_binding_store_unavailable_message());
        }
        let value = auth
            .head
            .load()
            .await
            .map_err(|_| telegram_bot_binding_store_unavailable_message())?
            .ok_or_else(telegram_bot_binding_store_unavailable_message)?;
        match parse_authority(&value)? {
            ParsedAuthority::Committed(head) => {
                if head != file_head {
                    return Err(telegram_bot_binding_store_unavailable_message());
                }
                Ok(())
            }
            ParsedAuthority::Pending { previous, next } => {
                if file_head == previous {
                    auth.head
                        .store(&committed_authority(&previous), Some(&value))
                        .await
                        .map_err(|_| telegram_bot_binding_store_unavailable_message())?;
                    Ok(())
                } else if file_head == next {
                    auth.head
                        .store(&committed_authority(&next), Some(&value))
                        .await
                        .map_err(|_| telegram_bot_binding_store_unavailable_message())?;
                    Ok(())
                } else {
                    Err(telegram_bot_binding_store_unavailable_message())
                }
            }
        }
    }

    fn assert_data_healthy(&self) -> Result<(), String> {
        self.store.load().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        let corrupt =
            self.store.loaded_from_corrupt_file().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        let unsafe_file =
            self.store.loaded_from_unsafe_file().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        if corrupt || unsafe_file {
            return Err(telegram_bot_binding_store_unavailable_message());
        }
        Ok(())
    }

    async fn ensure_v3(&self) -> Result<(), String> {
        let mut migrated = self.migrated.lock().await;
        if *migrated {
            return Ok(());
        }
        self.assert_data_healthy()?;
        let state = self.store.load().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        let mut legacy = false;
        let disk_contents =
            self.store.loaded_disk_contents().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        if let Some(disk_bytes) = disk_contents {
            let raw: serde_json::Value =
                serde_json::from_slice(&disk_bytes).map_err(|_| telegram_bot_binding_store_unavailable_message())?;
            let ver = raw.get("version").and_then(serde_json::Value::as_u64);
            legacy = matches!(ver, Some(1 | 2));
        }
        let head = authority_head(&state);
        self.bootstrap_authority(&head).await?;
        self.reconcile_authority(&head).await?;
        if legacy {
            self.store.save(state, &|| true).map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        }
        *migrated = true;
        Ok(())
    }

    async fn assert_healthy_inner(&self) -> Result<(), String> {
        self.ensure_v3().await?;
        let current = self.store.load().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        self.reconcile_authority(&authority_head(&current)).await
    }

    /// The checked state. It waits for a running mutation: between that mutation's pending and
    /// committed heads the file and the anchor disagree, and settling them from here would make the
    /// mutation's own commit fail.
    async fn healthy_state(&self) -> Result<TelegramBotBindingState, String> {
        let _guard = self.mutation_lock.lock().await;
        self.assert_healthy_inner().await?;
        self.store.load().map_err(|_| telegram_bot_binding_store_unavailable_message())
    }

    fn make_backing_chat_id(&self, existing: &HashSet<String>) -> Result<String, String> {
        for _ in 0..8 {
            let candidate = match &self.create_backing_chat_id {
                Some(f) => f(),
                None => format!("telegram-bot-{}", Uuid::new_v4()),
            };
            if valid_backing_chat_id(&candidate) && !existing.contains(&candidate) {
                return Ok(candidate);
            }
        }
        Err("Unable to allocate a unique Telegram backing chat id.".to_owned())
    }

    async fn mutate<R, F>(&self, operation: F) -> Result<R, String>
    where
        F: FnOnce(&mut TelegramBotBindingState) -> Result<R, String>,
    {
        let _guard = self.mutation_lock.lock().await;
        self.assert_healthy_inner().await?;
        let current = self.store.load().map_err(|_| telegram_bot_binding_store_unavailable_message())?;
        let current_head = authority_head(&current);
        let mut next = current.clone();
        let value = operation(&mut next)?;
        next.generation = current.generation + 1;
        if next.generation > MAX_SAFE_INT {
            return Err(telegram_bot_binding_store_unavailable_message());
        }
        let canonical_next = canonicalize_state(next);
        let next_head = authority_head(&canonical_next);

        if let Some(ref hooks) = self.transition_hooks {
            hooks.before_pending().await?;
        }
        if let Some(ref auth) = self.authority {
            auth.head
                .store(&pending_authority(&current_head, &next_head), Some(&committed_authority(&current_head)))
                .await?;
        }
        if let Some(ref hooks) = self.transition_hooks {
            hooks.after_pending().await?;
        }
        self.store.save(canonical_next, &|| true).map_err(|e| e.to_string())?;
        if let Some(ref hooks) = self.transition_hooks {
            hooks.after_file().await?;
        }
        if let Some(ref auth) = self.authority {
            auth.head
                .store(&committed_authority(&next_head), Some(&pending_authority(&current_head, &next_head)))
                .await?;
        }
        if let Some(ref hooks) = self.transition_hooks {
            hooks.after_commit().await?;
        }
        Ok(value)
    }
}

#[async_trait]
impl TelegramBotBindingStorePort for TelegramBotBindingStore {
    async fn assert_healthy(&self) -> Result<(), String> {
        self.healthy_state().await.map(|_| ())
    }

    async fn list(&self, include_disabled: bool) -> Result<Vec<TelegramBotBinding>, String> {
        let state = self.healthy_state().await?;
        let mut bindings: Vec<TelegramBotBinding> =
            state.bindings.into_iter().filter(|b| include_disabled || b.enabled).collect();
        bindings.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
        Ok(bindings)
    }

    async fn get(&self, bot_id: &str, include_disabled: bool) -> Result<Option<TelegramBotBinding>, String> {
        let state = self.healthy_state().await?;
        let id = normalize_bot_id(bot_id)?;
        Ok(state.bindings.into_iter().find(|b| b.bot_id == id && (include_disabled || b.enabled)))
    }

    async fn resolve(
        &self,
        profile: &str,
        chat_id: i64,
        thread_id: Option<i64>,
    ) -> Result<Option<TelegramBotBinding>, String> {
        let state = self.healthy_state().await?;
        let p = normalize_profile(profile)?;
        let c = normalize_chat_id(chat_id)?;
        let t = normalize_thread_id(thread_id)?;
        let key = telegram_bot_binding_target_key(&p, c, t);
        Ok(state
            .bindings
            .into_iter()
            .find(|b| b.enabled && telegram_bot_binding_target_key(&b.profile, b.chat_id, b.thread_id) == key))
    }

    async fn bind(&self, input: TelegramBotBindingInput) -> Result<TelegramBotBinding, String> {
        self.assert_healthy().await?;
        let normalized = normalize_input(input)?;
        let now_fn = Arc::clone(&self.now);
        self.mutate(|draft| {
            if draft.bindings.iter().any(|b| b.bot_id == normalized.bot_id && b.enabled) {
                return Err("This bot already has an active Telegram binding.".to_owned());
            }
            let target_key =
                telegram_bot_binding_target_key(&normalized.profile, normalized.chat_id, normalized.thread_id);
            if draft
                .bindings
                .iter()
                .any(|b| b.enabled && telegram_bot_binding_target_key(&b.profile, b.chat_id, b.thread_id) == target_key)
            {
                return Err("This Telegram chat is already bound to another bot.".to_owned());
            }

            let timestamp = (now_fn)();
            if let Some(previous) = draft.bindings.iter_mut().find(|b| b.bot_id == normalized.bot_id) {
                previous.profile = normalized.profile;
                previous.chat_id = normalized.chat_id;
                previous.thread_id = normalized.thread_id;
                previous.owner_user_id = normalized.owner_user_id;
                previous.workspace_id = normalized.workspace_id;
                previous.backing_workspace_id = normalized.backing_workspace_id;
                previous.enabled = true;
                previous.updated_at = timestamp;
                return Ok(previous.clone());
            }

            if draft.bindings.len() >= MAX_BINDINGS {
                return Err("Aiden supports up to 256 Telegram bot bindings.".to_owned());
            }
            let existing: HashSet<String> = draft.bindings.iter().map(|b| b.backing_chat_id.clone()).collect();
            let backing_chat_id = self.make_backing_chat_id(&existing)?;
            let binding = TelegramBotBinding {
                bot_id: normalized.bot_id,
                profile: normalized.profile,
                chat_id: normalized.chat_id,
                thread_id: normalized.thread_id,
                owner_user_id: normalized.owner_user_id,
                workspace_id: normalized.workspace_id,
                backing_workspace_id: normalized.backing_workspace_id,
                backing_chat_id,
                created_at: timestamp,
                updated_at: timestamp,
                enabled: true,
            };
            draft.bindings.push(binding.clone());
            Ok(binding)
        })
        .await
    }

    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        self.assert_healthy().await?;
        let id = normalize_bot_id(bot_id)?;
        let now_fn = Arc::clone(&self.now);
        self.mutate(|draft| {
            let Some(binding) = draft.bindings.iter_mut().find(|b| b.bot_id == id && b.enabled) else {
                return Err("This bot has no active Telegram binding.".to_owned());
            };
            binding.enabled = false;
            binding.updated_at = (now_fn)();
            Ok(binding.clone())
        })
        .await
    }

    async fn unbind_profile(&self, profile: &str) -> Result<usize, String> {
        self.assert_healthy().await?;
        let normalized_profile = normalize_profile(profile)?;
        let now_fn = Arc::clone(&self.now);
        self.mutate(|draft| {
            let timestamp = (now_fn)();
            let mut count = 0;
            for binding in &mut draft.bindings {
                if binding.profile != normalized_profile || !binding.enabled {
                    continue;
                }
                binding.enabled = false;
                binding.updated_at = timestamp;
                count += 1;
            }
            Ok(count)
        })
        .await
    }
}

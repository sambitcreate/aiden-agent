//! Bot managed-workspace core and file persistence:
//! `main/services/bot-managed-workspace-core.ts`,
//! `main/services/bot-managed-workspace.ts`.

#![allow(clippy::type_complexity)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, Metadata};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use icu_normalizer::ComposingNormalizer;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::private_files::{
    DurabilityWarning, PRIVATE_DIRECTORY_MODE, PRIVATE_FILE_MODE, SyncDirectory, assert_owned_by_current_user,
    assert_safe_root, is_private_regular_file, lstat_optional, read_json, repair_mode, replace_json, set_mode,
    sync_directories, write_new_json,
};

/// Current managed-workspace metadata version.
pub const BOT_MANAGED_WORKSPACE_VERSION: u32 = 2;
/// Maximum number of managed Bot homes.
pub const BOT_MANAGED_WORKSPACE_LIMIT: usize = 256;
/// Maximum length of a path-safe Bot identifier.
pub const BOT_MANAGED_IDENTIFIER_CHARS: usize = 160;
/// Manifest filename inside the private root.
pub const BOT_MANAGED_WORKSPACE_MANIFEST: &str = "bot-managed-workspaces.json";
/// Homes subdirectory name.
pub const BOT_MANAGED_HOMES_DIRECTORY: &str = "homes";
/// Receipts subdirectory name.
pub const BOT_MANAGED_HOME_RECEIPTS_DIRECTORY: &str = "receipts";
/// Removed-homes staging directory name.
pub const BOT_MANAGED_REMOVED_DIRECTORY: &str = "removed";
/// Receipt filename suffix.
pub const BOT_MANAGED_HOME_RECEIPT_SUFFIX: &str = ".json";

/// Directory identity (`dev`/`ino` as decimal strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotManagedWorkspaceIncarnation {
    /// Device id.
    pub device: String,
    /// Inode id.
    pub inode: String,
}

/// Safe main-process handle containing no filesystem path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotManagedWorkspaceHandle {
    /// Bot id.
    pub bot_id: String,
    /// Canonical UUIDv4 workspace id.
    pub workspace_id: String,
    /// Creation timestamp (ms).
    pub created_at: i64,
}

/// Durable reservation written into the lifecycle journal before provisioning.
pub type BotManagedWorkspaceReservation = BotManagedWorkspaceHandle;

/// Main-only runtime resolution for a Bot's managed home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotManagedWorkspaceResolution {
    /// The Bot id.
    pub bot_id: String,
    /// The workspace id.
    pub workspace_id: String,
    /// Absolute home path.
    pub home_path: String,
    /// Creation time.
    pub created_at: i64,
    /// Directory incarnation.
    pub incarnation: BotManagedWorkspaceIncarnation,
}

/// Stored binding inside the manifest document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredBotManagedWorkspaceBinding {
    /// Bot id.
    pub bot_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Directory name (`home-<workspaceId>`).
    pub directory_name: String,
    /// Creation time.
    pub created_at: i64,
    /// Persisted incarnation.
    pub incarnation: BotManagedWorkspaceIncarnation,
}

/// Manifest JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotManagedWorkspaceDocument {
    /// Schema version (2).
    pub version: u32,
    /// Active bindings.
    pub bindings: Vec<StoredBotManagedWorkspaceBinding>,
}

/// Ownership receipt written alongside a managed home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotManagedHomeReceipt {
    /// Schema version (2).
    pub version: u32,
    /// Bot id.
    pub bot_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Directory name.
    pub directory_name: String,
    /// Creation time.
    pub created_at: i64,
    /// Incarnation recorded when created.
    pub incarnation: BotManagedWorkspaceIncarnation,
}

/// Receipt fields known before the filesystem creates and identifies the home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotManagedHomeProvisioningReceipt {
    /// Schema version (2).
    pub version: u32,
    /// Bot id.
    pub bot_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Directory name.
    pub directory_name: String,
    /// Creation time.
    pub created_at: i64,
}

/// Result of inspecting a home directory on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotManagedHomeInspection {
    /// Canonical absolute path.
    pub home_path: String,
    /// Live directory incarnation.
    pub incarnation: BotManagedWorkspaceIncarnation,
    /// Raw JSON receipt value.
    pub receipt: Value,
}

/// Errors from the managed workspace service.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotManagedWorkspaceError {
    /// Corrupt, tampered, or invalid state.
    #[error("{0}")]
    State(String),
    /// Bot does not have a provisioned managed home.
    #[error("{0}")]
    NotProvisioned(String),
    /// Binding or reservation conflict.
    #[error("{0}")]
    Conflict(String),
    /// Rollback refused or failed.
    #[error("{0}")]
    Rollback(String),
    /// Underlying IO/storage error.
    #[error("{0}")]
    Storage(String),
}

impl From<String> for BotManagedWorkspaceError {
    fn from(message: String) -> Self {
        Self::Storage(message)
    }
}

/// Storage port for [`BotManagedWorkspaceCore`].
pub trait BotManagedWorkspaceStorage: Send + Sync {
    /// Read manifest JSON value (or `None` if absent).
    fn read_manifest(&self) -> Result<Option<Value>, BotManagedWorkspaceError>;
    /// Atomically write manifest document.
    fn write_manifest(&self, document: &BotManagedWorkspaceDocument) -> Result<(), BotManagedWorkspaceError>;
    /// List directory names inside the homes directory.
    fn list_home_directory_names(&self) -> Result<Vec<String>, BotManagedWorkspaceError>;
    /// Inspect one home directory and its ownership receipt.
    fn inspect_home(&self, directory_name: &str) -> Result<Option<BotManagedHomeInspection>, BotManagedWorkspaceError>;
    /// Exclusively create (or reconcile an exact empty partial) home and its receipt.
    fn create_home(
        &self,
        directory_name: &str,
        receipt: &BotManagedHomeProvisioningReceipt,
    ) -> Result<BotManagedHomeInspection, BotManagedWorkspaceError>;
    /// Remove an empty owned home + receipt if it matches `receipt`. Returns `false` if non-empty.
    fn remove_owned_empty_home(
        &self,
        directory_name: &str,
        receipt: &BotManagedHomeReceipt,
    ) -> Result<bool, BotManagedWorkspaceError>;
    /// Move a (possibly non-empty) owned home aside and drop its receipt.
    fn remove_owned_home(
        &self,
        directory_name: &str,
        receipt: &BotManagedHomeReceipt,
    ) -> Result<(), BotManagedWorkspaceError>;
    /// Erase any homes previously moved aside.
    fn purge_removed_homes(&self) -> Result<(), BotManagedWorkspaceError>;
}

/// Validate a path-safe Bot identifier.
pub fn is_path_safe_bot_managed_identifier(value: &str) -> bool {
    if value.is_empty() || value.len() > BOT_MANAGED_IDENTIFIER_CHARS || value == "." || value == ".." {
        return false;
    }
    let norm = ComposingNormalizer::new_nfkc();
    if norm.normalize(value) != value {
        return false;
    }
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

/// Validate a canonical UUIDv4 workspace identifier.
#[allow(clippy::expect_used, reason = "compile-time constant regex")]
pub fn is_bot_managed_workspace_id(value: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").expect("valid regex")
    });
    re.is_match(value)
}

/// Directory name for a managed home (`home-<workspaceId>`).
pub fn bot_managed_home_directory_name(workspace_id: &str) -> Result<String, BotManagedWorkspaceError> {
    if !is_bot_managed_workspace_id(workspace_id) {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace identifier is invalid.".to_owned()));
    }
    Ok(format!("home-{workspace_id}"))
}

fn is_stat_identity(value: &str, allow_zero: bool) -> bool {
    if value.is_empty() {
        return false;
    }
    if value == "0" {
        return allow_zero;
    }
    let b = value.as_bytes();
    matches!(b[0], b'1'..=b'9') && b[1..].iter().all(u8::is_ascii_digit)
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(*k))
}

/// Strictly parse a `BotManagedWorkspaceIncarnation`.
pub fn parse_bot_managed_workspace_incarnation(
    value: &Value,
) -> Result<BotManagedWorkspaceIncarnation, BotManagedWorkspaceError> {
    let Some(obj) = value.as_object() else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace incarnation is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["device", "inode"]) {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace incarnation is corrupt.".to_owned()));
    }
    let Some(device) = obj.get("device").and_then(Value::as_str).filter(|s| is_stat_identity(s, true)) else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace incarnation is corrupt.".to_owned()));
    };
    let Some(inode) = obj.get("inode").and_then(Value::as_str).filter(|s| is_stat_identity(s, false)) else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace incarnation is corrupt.".to_owned()));
    };
    Ok(BotManagedWorkspaceIncarnation { device: device.to_owned(), inode: inode.to_owned() })
}

fn parse_binding(value: &Value) -> Result<StoredBotManagedWorkspaceBinding, BotManagedWorkspaceError> {
    let Some(obj) = value.as_object() else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["botId", "workspaceId", "directoryName", "createdAt", "incarnation"]) {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    }
    let Some(bot_id) = obj.get("botId").and_then(Value::as_str).filter(|s| is_path_safe_bot_managed_identifier(s))
    else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    };
    let Some(ws_id) = obj.get("workspaceId").and_then(Value::as_str).filter(|s| is_bot_managed_workspace_id(s)) else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    };
    let expected_dir = bot_managed_home_directory_name(ws_id)?;
    if obj.get("directoryName").and_then(Value::as_str) != Some(expected_dir.as_str()) {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    }
    let Some(created_at) = obj.get("createdAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    };
    let incarnation_val = obj
        .get("incarnation")
        .ok_or_else(|| BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()))?;
    let incarnation = parse_bot_managed_workspace_incarnation(incarnation_val)?;
    Ok(StoredBotManagedWorkspaceBinding {
        bot_id: bot_id.to_owned(),
        workspace_id: ws_id.to_owned(),
        directory_name: expected_dir,
        created_at,
        incarnation,
    })
}

/// Strictly parse a `BotManagedWorkspaceDocument`.
pub fn parse_bot_managed_workspace_document(
    value: &Value,
) -> Result<BotManagedWorkspaceDocument, BotManagedWorkspaceError> {
    let Some(obj) = value.as_object() else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["version", "bindings"]) {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    }
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(BOT_MANAGED_WORKSPACE_VERSION)) {
        return Err(BotManagedWorkspaceError::State(
            "Bot managed workspace metadata version is unsupported.".to_owned(),
        ));
    }
    let Some(arr) = obj.get("bindings").and_then(Value::as_array) else {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    };
    if arr.len() > BOT_MANAGED_WORKSPACE_LIMIT {
        return Err(BotManagedWorkspaceError::State("Bot managed workspace metadata is corrupt.".to_owned()));
    }
    let bindings: Vec<StoredBotManagedWorkspaceBinding> = arr.iter().map(parse_binding).collect::<Result<_, _>>()?;
    let mut bots = HashSet::new();
    let mut workspaces = HashSet::new();
    let mut dirs = HashSet::new();
    for b in &bindings {
        if !bots.insert(b.bot_id.as_str())
            || !workspaces.insert(b.workspace_id.as_str())
            || !dirs.insert(b.directory_name.as_str())
        {
            return Err(BotManagedWorkspaceError::State(
                "Bot managed workspace metadata contains duplicate homes.".to_owned(),
            ));
        }
    }
    Ok(BotManagedWorkspaceDocument { version: BOT_MANAGED_WORKSPACE_VERSION, bindings })
}

/// Strictly parse a `BotManagedHomeReceipt`.
pub fn parse_bot_managed_home_receipt(value: &Value) -> Result<BotManagedHomeReceipt, BotManagedWorkspaceError> {
    let Some(obj) = value.as_object() else {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["version", "botId", "workspaceId", "directoryName", "createdAt", "incarnation"]) {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    }
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(BOT_MANAGED_WORKSPACE_VERSION)) {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    }
    let Some(bot_id) = obj.get("botId").and_then(Value::as_str).filter(|s| is_path_safe_bot_managed_identifier(s))
    else {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    };
    let Some(ws_id) = obj.get("workspaceId").and_then(Value::as_str).filter(|s| is_bot_managed_workspace_id(s)) else {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    };
    let expected_dir = bot_managed_home_directory_name(ws_id)?;
    if obj.get("directoryName").and_then(Value::as_str) != Some(expected_dir.as_str()) {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    }
    let Some(created_at) = obj.get("createdAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
        return Err(BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()));
    };
    let incarnation_val = obj
        .get("incarnation")
        .ok_or_else(|| BotManagedWorkspaceError::State("Bot managed home ownership receipt is corrupt.".to_owned()))?;
    let incarnation = parse_bot_managed_workspace_incarnation(incarnation_val)?;
    Ok(BotManagedHomeReceipt {
        version: BOT_MANAGED_WORKSPACE_VERSION,
        bot_id: bot_id.to_owned(),
        workspace_id: ws_id.to_owned(),
        directory_name: expected_dir,
        created_at,
        incarnation,
    })
}

/// The shape checks of `parseBotManagedHomeProvisioningReceipt` a typed receipt can still fail.
fn assert_provisioning_receipt(receipt: &BotManagedHomeProvisioningReceipt) -> Result<(), BotManagedWorkspaceError> {
    if receipt.version == BOT_MANAGED_WORKSPACE_VERSION
        && is_path_safe_bot_managed_identifier(&receipt.bot_id)
        && bot_managed_home_directory_name(&receipt.workspace_id).is_ok_and(|name| name == receipt.directory_name)
        && receipt.created_at >= 0
    {
        return Ok(());
    }
    Err(BotManagedWorkspaceError::State("Bot managed home provisioning receipt is corrupt.".to_owned()))
}

fn receipt_for(binding: &StoredBotManagedWorkspaceBinding) -> BotManagedHomeReceipt {
    BotManagedHomeReceipt {
        version: BOT_MANAGED_WORKSPACE_VERSION,
        bot_id: binding.bot_id.clone(),
        workspace_id: binding.workspace_id.clone(),
        directory_name: binding.directory_name.clone(),
        created_at: binding.created_at,
        incarnation: binding.incarnation.clone(),
    }
}

fn same_home_across_remount(left: &BotManagedWorkspaceIncarnation, right: &BotManagedWorkspaceIncarnation) -> bool {
    left.inode == right.inode
}

fn same_provisioning_receipt(receipt: &BotManagedHomeReceipt, expected: &BotManagedHomeProvisioningReceipt) -> bool {
    receipt.version == expected.version
        && receipt.bot_id == expected.bot_id
        && receipt.workspace_id == expected.workspace_id
        && receipt.directory_name == expected.directory_name
        && receipt.created_at == expected.created_at
}

// Fair FIFO read-write lock matching TS `withReadLock` / `withWriteLock`.
#[derive(Default)]
struct FairRwState {
    active_readers: usize,
    active_writer: bool,
    next_ticket: u64,
    queue: VecDeque<(u64, bool)>, // (ticket, is_write)
}

struct FairRwLock {
    state: Mutex<FairRwState>,
    cvar: Condvar,
}

impl FairRwLock {
    fn new() -> Self {
        Self { state: Mutex::new(FairRwState::default()), cvar: Condvar::new() }
    }

    fn with_read<T>(&self, f: impl FnOnce() -> T) -> T {
        let ticket = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.active_writer && st.queue.is_empty() {
                st.active_readers += 1;
                None
            } else {
                let t = st.next_ticket;
                st.next_ticket += 1;
                st.queue.push_back((t, false));
                Some(t)
            }
        };
        if let Some(t) = ticket {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while !(!st.active_writer && st.queue.front().is_some_and(|&(front_t, is_w)| !is_w && front_t == t)) {
                // Also allow batching if all ahead of us in queue are readers and no active writer.
                if !st.active_writer {
                    let all_readers_ahead = st.queue.iter().take_while(|&&(qt, _)| qt != t).all(|&(_, is_w)| !is_w);
                    if all_readers_ahead {
                        break;
                    }
                }
                st = self.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if let Some(pos) = st.queue.iter().position(|&(qt, _)| qt == t) {
                st.queue.remove(pos);
            }
            st.active_readers += 1;
            self.cvar.notify_all();
        }
        let result = f();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_readers -= 1;
            self.cvar.notify_all();
        }
        result
    }

    fn with_write<T>(&self, f: impl FnOnce() -> T) -> T {
        let ticket = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.active_writer && st.active_readers == 0 && st.queue.is_empty() {
                st.active_writer = true;
                None
            } else {
                let t = st.next_ticket;
                st.next_ticket += 1;
                st.queue.push_back((t, true));
                Some(t)
            }
        };
        if let Some(t) = ticket {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while st.active_writer || st.active_readers > 0 || st.queue.front() != Some(&(t, true)) {
                st = self.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            st.queue.pop_front();
            st.active_writer = true;
        }
        let result = f();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_writer = false;
            self.cvar.notify_all();
        }
        result
    }
}

/// Core managed workspace service (`createBotManagedWorkspaceCore`).
pub struct BotManagedWorkspaceCore {
    storage: Box<dyn BotManagedWorkspaceStorage>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    mint_workspace_id: Box<dyn Fn() -> String + Send + Sync>,
    rwlock: FairRwLock,
}

impl BotManagedWorkspaceCore {
    /// Construct a new managed workspace core.
    pub fn new(
        storage: Box<dyn BotManagedWorkspaceStorage>,
        now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
        mint_workspace_id: Option<Box<dyn Fn() -> String + Send + Sync>>,
    ) -> Self {
        Self {
            storage,
            now: now.unwrap_or_else(|| Box::new(|| SystemClock::new().now_ms())),
            mint_workspace_id: mint_workspace_id.unwrap_or_else(|| Box::new(|| RandomIds.uuid())),
            rwlock: FairRwLock::new(),
        }
    }

    fn load_document(&self) -> Result<BotManagedWorkspaceDocument, BotManagedWorkspaceError> {
        match self.storage.read_manifest()? {
            None => Ok(BotManagedWorkspaceDocument { version: BOT_MANAGED_WORKSPACE_VERSION, bindings: Vec::new() }),
            Some(raw) => parse_bot_managed_workspace_document(&raw),
        }
    }

    fn verify_binding_inspection(
        binding: &StoredBotManagedWorkspaceBinding,
        inspection: Option<BotManagedHomeInspection>,
    ) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        let Some(inspection) = inspection else {
            return Err(BotManagedWorkspaceError::State("This Bot's managed home is missing.".to_owned()));
        };
        let receipt = parse_bot_managed_home_receipt(&inspection.receipt)?;
        if receipt != receipt_for(binding) || !same_home_across_remount(&inspection.incarnation, &binding.incarnation) {
            return Err(BotManagedWorkspaceError::State(
                "This Bot's managed home does not match its private ownership record.".to_owned(),
            ));
        }
        Ok(BotManagedWorkspaceResolution {
            bot_id: binding.bot_id.clone(),
            workspace_id: binding.workspace_id.clone(),
            home_path: inspection.home_path,
            created_at: binding.created_at,
            incarnation: inspection.incarnation,
        })
    }

    fn inspect_binding(
        &self,
        binding: &StoredBotManagedWorkspaceBinding,
    ) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        let inspection = self.storage.inspect_home(&binding.directory_name)?;
        Self::verify_binding_inspection(binding, inspection)
    }

    fn assert_no_unbound_homes(
        &self,
        doc: &BotManagedWorkspaceDocument,
        allowed_pending_dir: Option<&str>,
    ) -> Result<(), BotManagedWorkspaceError> {
        let expected: HashSet<&str> = doc.bindings.iter().map(|b| b.directory_name.as_str()).collect();
        for dir_name in self.storage.list_home_directory_names()? {
            if allowed_pending_dir == Some(dir_name.as_str()) {
                continue;
            }
            if !expected.contains(dir_name.as_str()) {
                return Err(BotManagedWorkspaceError::State(
                    "Bot managed workspace storage contains an unbound or foreign home.".to_owned(),
                ));
            }
        }
        Ok(())
    }

    fn audit_document(
        &self,
        doc: &BotManagedWorkspaceDocument,
        allowed_pending_dir: Option<&str>,
    ) -> Result<HashMap<String, BotManagedWorkspaceResolution>, BotManagedWorkspaceError> {
        self.assert_no_unbound_homes(doc, allowed_pending_dir)?;
        let mut resolutions = HashMap::with_capacity(doc.bindings.len());
        for binding in &doc.bindings {
            let res = self.inspect_binding(binding)?;
            resolutions.insert(binding.bot_id.clone(), res);
        }
        Ok(resolutions)
    }

    fn provision_reservation(
        &self,
        reservation: &BotManagedWorkspaceReservation,
        enforce_reservation_match: bool,
        reconciliation: bool,
    ) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        if !is_path_safe_bot_managed_identifier(&reservation.bot_id)
            || !is_bot_managed_workspace_id(&reservation.workspace_id)
            || reservation.created_at < 0
        {
            return Err(BotManagedWorkspaceError::State("Bot managed workspace reservation is invalid.".to_owned()));
        }
        let dir_name = bot_managed_home_directory_name(&reservation.workspace_id)?;
        let doc = self.load_document()?;
        if let Some(existing) = doc.bindings.iter().find(|b| b.bot_id == reservation.bot_id) {
            if enforce_reservation_match
                && (existing.workspace_id != reservation.workspace_id
                    || existing.directory_name != dir_name
                    || existing.created_at != reservation.created_at)
            {
                return Err(BotManagedWorkspaceError::Conflict(
                    "The pending Bot workspace does not match its durable binding.".to_owned(),
                ));
            }
            self.assert_no_unbound_homes(&doc, None)?;
            return self.inspect_binding(existing);
        }
        if doc.bindings.len() >= BOT_MANAGED_WORKSPACE_LIMIT {
            return Err(BotManagedWorkspaceError::State("Aiden supports up to 256 Bot managed homes.".to_owned()));
        }
        if doc.bindings.iter().any(|b| b.workspace_id == reservation.workspace_id) {
            return Err(BotManagedWorkspaceError::Conflict(
                "The pending Bot workspace identifier is already bound to another Bot.".to_owned(),
            ));
        }

        // Another Bot's missing home is its own trouble, not this one's (main audits them all).
        self.assert_no_unbound_homes(&doc, if reconciliation { Some(dir_name.as_str()) } else { None })?;
        let prov_receipt = BotManagedHomeProvisioningReceipt {
            version: BOT_MANAGED_WORKSPACE_VERSION,
            bot_id: reservation.bot_id.clone(),
            workspace_id: reservation.workspace_id.clone(),
            directory_name: dir_name.clone(),
            created_at: reservation.created_at,
        };
        if !reconciliation && self.storage.inspect_home(&dir_name)?.is_some() {
            return Err(BotManagedWorkspaceError::State(
                "Bot managed workspace storage contains an unbound home that requires reconciliation.".to_owned(),
            ));
        }
        let inspection = self.storage.create_home(&dir_name, &prov_receipt)?;
        let actual_receipt = parse_bot_managed_home_receipt(&inspection.receipt)?;
        if !same_provisioning_receipt(&actual_receipt, &prov_receipt)
            || !same_home_across_remount(&actual_receipt.incarnation, &inspection.incarnation)
        {
            return Err(BotManagedWorkspaceError::State(
                "Bot managed home creation returned the wrong ownership receipt.".to_owned(),
            ));
        }

        let mut next = doc.clone();
        let published = StoredBotManagedWorkspaceBinding {
            bot_id: reservation.bot_id.clone(),
            workspace_id: reservation.workspace_id.clone(),
            directory_name: dir_name.clone(),
            created_at: reservation.created_at,
            incarnation: actual_receipt.incarnation.clone(),
        };
        next.bindings.push(published.clone());
        if let Err(err) = self.storage.write_manifest(&next) {
            let removed = self.storage.remove_owned_empty_home(&dir_name, &actual_receipt).unwrap_or(false);
            if !removed {
                return Err(BotManagedWorkspaceError::Rollback(
                    "Aiden could not publish or safely roll back this Bot's managed home.".to_owned(),
                ));
            }
            return Err(err);
        }
        self.assert_no_unbound_homes(&next, None)?;
        self.inspect_binding(&published)
    }

    /// Reserve a new workspace id and timestamp for `bot_id`.
    pub fn reserve(&self, bot_id: &str) -> Result<BotManagedWorkspaceReservation, BotManagedWorkspaceError> {
        if !is_path_safe_bot_managed_identifier(bot_id) {
            return Err(BotManagedWorkspaceError::State("Bot identifier is invalid.".to_owned()));
        }
        let workspace_id = (self.mint_workspace_id)();
        if !is_bot_managed_workspace_id(&workspace_id) {
            return Err(BotManagedWorkspaceError::State(
                "The main process minted an invalid Bot workspace identifier.".to_owned(),
            ));
        }
        let created_at = (self.now)();
        if created_at < 0 {
            return Err(BotManagedWorkspaceError::State("Bot managed workspace timestamp is invalid.".to_owned()));
        }
        Ok(BotManagedWorkspaceReservation { bot_id: bot_id.to_owned(), workspace_id, created_at })
    }

    /// Provision (or return existing) managed home for `bot_id`.
    pub fn provision(
        &self,
        bot_id: &str,
        reservation: Option<&BotManagedWorkspaceReservation>,
    ) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        self.rwlock.with_write(|| {
            if !is_path_safe_bot_managed_identifier(bot_id) {
                return Err(BotManagedWorkspaceError::State("Bot identifier is invalid.".to_owned()));
            }
            let selected = match reservation {
                Some(r) => r.clone(),
                None => self.reserve(bot_id)?,
            };
            if selected.bot_id != bot_id {
                return Err(BotManagedWorkspaceError::Conflict(
                    "Bot managed workspace reservation belongs to another Bot.".to_owned(),
                ));
            }
            self.provision_reservation(&selected, reservation.is_some(), false)
        })
    }

    /// Explicit startup recovery for a journaled reservation.
    pub fn reconcile_provision(
        &self,
        reservation: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        self.rwlock.with_write(|| self.provision_reservation(reservation, true, true))
    }

    /// Resolve a Bot's managed home (inspecting only the target Bot's directory).
    pub fn resolve(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        self.rwlock.with_read(|| {
            if !is_path_safe_bot_managed_identifier(bot_id) {
                return Err(BotManagedWorkspaceError::State("Bot identifier is invalid.".to_owned()));
            }
            let doc = self.load_document()?;
            self.assert_no_unbound_homes(&doc, None)?;
            let Some(binding) = doc.bindings.iter().find(|b| b.bot_id == bot_id) else {
                return Err(BotManagedWorkspaceError::NotProvisioned(
                    "This Bot does not have a valid managed home.".to_owned(),
                ));
            };
            self.inspect_binding(binding)
        })
    }

    /// Re-prove a prior resolution immediately before an effect.
    pub fn revalidate(
        &self,
        expected: &BotManagedWorkspaceResolution,
    ) -> Result<BotManagedWorkspaceResolution, BotManagedWorkspaceError> {
        self.rwlock.with_read(|| {
            if !is_path_safe_bot_managed_identifier(&expected.bot_id)
                || !is_bot_managed_workspace_id(&expected.workspace_id)
                || expected.created_at < 0
                || !is_stat_identity(&expected.incarnation.device, true)
                || !is_stat_identity(&expected.incarnation.inode, false)
            {
                return Err(BotManagedWorkspaceError::State(
                    "Bot managed workspace revalidation token is invalid.".to_owned(),
                ));
            }
            let dir_name = bot_managed_home_directory_name(&expected.workspace_id)?;
            let doc = self.load_document()?;
            let Some(binding) = doc.bindings.iter().find(|b| b.bot_id == expected.bot_id) else {
                return Err(BotManagedWorkspaceError::NotProvisioned(
                    "This Bot does not have a valid managed home.".to_owned(),
                ));
            };
            if binding.workspace_id != expected.workspace_id
                || binding.created_at != expected.created_at
                || !same_home_across_remount(&binding.incarnation, &expected.incarnation)
            {
                return Err(BotManagedWorkspaceError::Conflict(
                    "This Bot's managed home binding changed after it was resolved.".to_owned(),
                ));
            }
            let inspection = self.storage.inspect_home(&dir_name)?;
            let current = Self::verify_binding_inspection(binding, inspection)?;
            if current.home_path != expected.home_path || current.incarnation != expected.incarnation {
                return Err(BotManagedWorkspaceError::State(
                    "This Bot's managed home changed after it was resolved.".to_owned(),
                ));
            }
            Ok(current)
        })
    }

    /// List all bindings after full-fleet audit.
    pub fn list_bindings(&self) -> Result<Vec<BotManagedWorkspaceHandle>, BotManagedWorkspaceError> {
        self.rwlock.with_read(|| {
            let doc = self.load_document()?;
            let _ = self.audit_document(&doc, None)?;
            Ok(doc
                .bindings
                .into_iter()
                .map(|b| BotManagedWorkspaceHandle {
                    bot_id: b.bot_id,
                    workspace_id: b.workspace_id,
                    created_at: b.created_at,
                })
                .collect())
        })
    }

    /// Every binding with what is wrong with its home. One that can't be used holds up no other Bot.
    pub fn inspect_homes(
        &self,
    ) -> Result<Vec<(BotManagedWorkspaceHandle, Option<BotManagedWorkspaceError>)>, BotManagedWorkspaceError> {
        self.rwlock.with_read(|| {
            let doc = self.load_document()?;
            self.assert_no_unbound_homes(&doc, None)?;
            let homes = doc.bindings.into_iter().map(|binding| {
                let problem = self.inspect_binding(&binding).err();
                let StoredBotManagedWorkspaceBinding { bot_id, workspace_id, created_at, .. } = binding;
                (BotManagedWorkspaceHandle { bot_id, workspace_id, created_at }, problem)
            });
            Ok(homes.collect())
        })
    }

    /// Run a full-fleet audit.
    pub fn audit(&self) -> Result<(), BotManagedWorkspaceError> {
        self.rwlock.with_read(|| {
            let doc = self.load_document()?;
            let _ = self.audit_document(&doc, None)?;
            Ok(())
        })
    }

    /// Bot delete: erase the Bot's managed home and its binding. Idempotent and crash-safe.
    pub fn delete_home(&self, bot_id: &str) -> Result<bool, BotManagedWorkspaceError> {
        self.rwlock.with_write(|| {
            if !is_path_safe_bot_managed_identifier(bot_id) {
                return Err(BotManagedWorkspaceError::State("Bot identifier is invalid.".to_owned()));
            }
            let doc = self.load_document()?;
            let binding = doc.bindings.iter().find(|b| b.bot_id == bot_id).cloned();
            if let Some(binding) = &binding {
                self.storage.remove_owned_home(&binding.directory_name, &receipt_for(binding))?;
                let mut next = doc.clone();
                next.bindings.retain(|b| b.bot_id != bot_id);
                self.storage.write_manifest(&next)?;
            }
            self.storage.purge_removed_homes()?;
            Ok(binding.is_some())
        })
    }

    /// Roll back a pre-identity-commit provision, preserving any non-empty home.
    pub fn rollback_provision(
        &self,
        bot_id: &str,
        workspace_id: &str,
        created_at: i64,
        identity_committed: bool,
    ) -> Result<(), BotManagedWorkspaceError> {
        self.rwlock.with_write(|| {
            if identity_committed {
                return Err(BotManagedWorkspaceError::Rollback(
                    "A Bot managed home cannot be rolled back after identity commit.".to_owned(),
                ));
            }
            if !is_path_safe_bot_managed_identifier(bot_id)
                || !is_bot_managed_workspace_id(workspace_id)
                || created_at < 0
            {
                return Err(BotManagedWorkspaceError::State("Bot managed workspace rollback is invalid.".to_owned()));
            }
            let dir_name = bot_managed_home_directory_name(workspace_id)?;
            let doc = self.load_document()?;
            let binding = doc.bindings.iter().find(|b| b.bot_id == bot_id).cloned();
            let filtered = BotManagedWorkspaceDocument {
                version: BOT_MANAGED_WORKSPACE_VERSION,
                bindings: doc.bindings.iter().filter(|b| b.bot_id != bot_id).cloned().collect(),
            };
            self.assert_no_unbound_homes(&filtered, Some(dir_name.as_str()))?;
            if let Some(b) = &binding
                && (b.workspace_id != workspace_id || b.directory_name != dir_name || b.created_at != created_at)
            {
                return Err(BotManagedWorkspaceError::Conflict(
                    "The pending Bot workspace does not match its durable binding.".to_owned(),
                ));
            }
            let prov_receipt = BotManagedHomeProvisioningReceipt {
                version: BOT_MANAGED_WORKSPACE_VERSION,
                bot_id: bot_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                directory_name: dir_name.clone(),
                created_at,
            };
            if let Some(inspection) = self.storage.inspect_home(&dir_name)? {
                let actual_receipt = parse_bot_managed_home_receipt(&inspection.receipt)?;
                if !same_provisioning_receipt(&actual_receipt, &prov_receipt)
                    || !same_home_across_remount(&actual_receipt.incarnation, &inspection.incarnation)
                {
                    return Err(BotManagedWorkspaceError::Rollback(
                        "Aiden preserved this Bot's managed home because its ownership changed.".to_owned(),
                    ));
                }
                if !self.storage.remove_owned_empty_home(&dir_name, &actual_receipt)? {
                    return Err(BotManagedWorkspaceError::Rollback(
                        "Aiden preserved this Bot's managed home because it is no longer empty.".to_owned(),
                    ));
                }
            }
            if binding.is_some() {
                self.storage.write_manifest(&filtered)?;
            }
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// File-backed storage (`main/services/bot-managed-workspace.ts`)
// ---------------------------------------------------------------------------

const MANIFEST_MAX_BYTES: u64 = 256 * 1024;
const RECEIPT_MAX_BYTES: u64 = 8 * 1024;

type StorageResult<T> = Result<T, BotManagedWorkspaceError>;

/// The canonical anchors of the private root (`OwnedRoots`).
#[derive(Clone)]
struct OwnedRoots {
    root: PathBuf,
    homes: PathBuf,
    receipts: PathBuf,
}

/// Anchors re-proven for one operation. `volume` is their shared device, when they share one.
struct VerifiedRoots {
    owned: OwnedRoots,
    volume: Option<u64>,
}

/// Options for [`FileBotManagedWorkspaceStorage`].
pub struct FileBotManagedWorkspaceStorageOptions {
    /// Dedicated private Bot-service root inside the profile. Read once.
    pub root: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Optional custom directory sync function.
    pub sync_directory: Option<Box<dyn Fn(&Path) -> Result<(), String> + Send + Sync>>,
}

/// File-backed storage for [`BotManagedWorkspaceCore`].
pub struct FileBotManagedWorkspaceStorage {
    root: Box<dyn Fn() -> PathBuf + Send + Sync>,
    sync_directory: Option<SyncDirectory>,
    on_durability_warning: Option<DurabilityWarning>,
    roots: Mutex<Option<OwnedRoots>>,
}

fn refused<T>(message: impl Into<String>) -> StorageResult<T> {
    Err(BotManagedWorkspaceError::Storage(message.into()))
}

fn storage_error(error: impl std::fmt::Display) -> BotManagedWorkspaceError {
    BotManagedWorkspaceError::Storage(error.to_string())
}

fn ensure_private_directory(directory: &Path, recursive: bool) -> StorageResult<()> {
    match fs::DirBuilder::new().recursive(recursive).mode(PRIVATE_DIRECTORY_MODE).create(directory) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(storage_error(error)),
        _ => {}
    }
    let info = fs::symlink_metadata(directory).map_err(storage_error)?;
    if !info.file_type().is_dir() {
        return refused("Bot managed workspace storage contains a non-directory or symbolic link.");
    }
    assert_owned_by_current_user(&info, "Bot managed workspace directory")?;
    Ok(set_mode(directory, PRIVATE_DIRECTORY_MODE)?)
}

/// Every path below is one fixed prefix plus a canonical UUID, so a checked name is always a direct
/// child of its anchor.
fn assert_home_directory_name(directory_name: &str) -> StorageResult<()> {
    if directory_name.strip_prefix("home-").is_some_and(is_bot_managed_workspace_id) {
        return Ok(());
    }
    refused("Bot managed home directory name is invalid.")
}

fn capture_home_incarnation(candidate: &Path) -> StorageResult<BotManagedWorkspaceIncarnation> {
    let info = fs::symlink_metadata(candidate).map_err(storage_error)?;
    if !info.file_type().is_dir() {
        return refused("Bot managed home is not an owned directory.");
    }
    assert_owned_by_current_user(&info, "Bot managed home")?;
    if fs::canonicalize(candidate).map_err(storage_error)? != candidate {
        return refused("Bot managed home resolves outside its private root.");
    }
    if info.ino() == 0 {
        return refused("Bot managed home has an invalid filesystem incarnation.");
    }
    Ok(BotManagedWorkspaceIncarnation { device: info.dev().to_string(), inode: info.ino().to_string() })
}

/// The live home, its receipt and the three anchors must share one device. Only then may the
/// persisted inode alone identify the home across a remount (`sameHomeByInode` in the TypeScript
/// documents the accepted boundary).
fn assert_owned_volume(
    volume: Option<u64>,
    incarnation: &BotManagedWorkspaceIncarnation,
    receipt: Option<&Metadata>,
) -> StorageResult<()> {
    let on_volume = volume.is_some_and(|device| device.to_string() == incarnation.device)
        && receipt.is_none_or(|info| info.dev().to_string() == incarnation.device);
    if on_volume { Ok(()) } else { refused("Bot managed home is mounted outside its private volume.") }
}

fn is_empty_directory(directory: &Path) -> StorageResult<bool> {
    Ok(fs::read_dir(directory).map_err(storage_error)?.next().is_none())
}

fn directory_names(directory: &Path) -> StorageResult<Vec<String>> {
    fs::read_dir(directory)
        .map_err(storage_error)?
        .map(|entry| Ok(entry.map_err(storage_error)?.file_name().to_string_lossy().into_owned()))
        .collect()
}

impl FileBotManagedWorkspaceStorage {
    /// Construct a new file-backed storage.
    pub fn new(options: FileBotManagedWorkspaceStorageOptions) -> Self {
        Self {
            root: options.root,
            sync_directory: options.sync_directory,
            on_durability_warning: None,
            roots: Mutex::new(None),
        }
    }

    /// `onDurabilityWarning`: a directory sync failed after publication. Never a rollback.
    #[must_use]
    pub fn on_durability_warning(mut self, report: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.on_durability_warning = Some(Box::new(report));
        self
    }

    fn establish_roots(&self) -> StorageResult<OwnedRoots> {
        let requested = assert_safe_root(&(self.root)(), "Bot managed workspace storage")?;
        ensure_private_directory(&requested, true)?;
        let root = fs::canonicalize(&requested).map_err(storage_error)?;
        let child = |name: &str| {
            let directory = root.join(name);
            ensure_private_directory(&directory, false)?;
            fs::canonicalize(&directory).map_err(storage_error)
        };
        let homes = child(BOT_MANAGED_HOMES_DIRECTORY)?;
        let receipts = child(BOT_MANAGED_HOME_RECEIPTS_DIRECTORY)?;
        Ok(OwnedRoots { root, homes, receipts })
    }

    /// Re-prove the anchors on every operation, so a replacement cannot redirect a cached path
    /// outside the Bot service.
    fn roots(&self) -> StorageResult<VerifiedRoots> {
        let owned = {
            let mut cached = self.roots.lock().unwrap_or_else(|error| error.into_inner());
            match cached.as_ref() {
                Some(owned) => owned.clone(),
                None => cached.insert(self.establish_roots()?).clone(),
            }
        };
        let prove = |directory: &Path| {
            let info = fs::symlink_metadata(directory).map_err(storage_error)?;
            if !info.file_type().is_dir() {
                return refused("Bot managed workspace root changed or became unsafe.");
            }
            assert_owned_by_current_user(&info, "Bot managed workspace directory")?;
            if fs::canonicalize(directory).map_err(storage_error)? != directory {
                return refused("Bot managed workspace root no longer resolves to its owned path.");
            }
            repair_mode(directory, &info, PRIVATE_DIRECTORY_MODE)?;
            Ok(info.dev())
        };
        let (root, homes, receipts) = (prove(&owned.root)?, prove(&owned.homes)?, prove(&owned.receipts)?);
        let volume = (root == homes && root == receipts).then_some(root);
        Ok(VerifiedRoots { owned, volume })
    }

    /// `<root>/removed`, created on first use and re-proven on every call.
    fn removed_homes_directory(owned: &OwnedRoots) -> StorageResult<PathBuf> {
        let removed = owned.root.join(BOT_MANAGED_REMOVED_DIRECTORY);
        ensure_private_directory(&removed, false)?;
        if fs::canonicalize(&removed).map_err(storage_error)? != removed {
            return refused("Bot managed removed-homes directory escaped its private root.");
        }
        Ok(removed)
    }

    fn paths(owned: &OwnedRoots, directory_name: &str) -> (PathBuf, PathBuf) {
        (
            owned.homes.join(directory_name),
            owned.receipts.join(format!("{directory_name}{BOT_MANAGED_HOME_RECEIPT_SUFFIX}")),
        )
    }

    /// Publication already committed, so a failed sync is only reported.
    fn sync(&self, directories: &[&Path]) {
        sync_directories(directories, self.sync_directory.as_ref(), self.on_durability_warning.as_ref());
    }

    fn inspect_home_with_roots(
        roots: &VerifiedRoots,
        directory_name: &str,
    ) -> StorageResult<Option<BotManagedHomeInspection>> {
        let (candidate, receipt_path) = Self::paths(&roots.owned, directory_name);
        let (info, receipt_info) = match (lstat_optional(&candidate)?, lstat_optional(&receipt_path)?) {
            (None, None) => return Ok(None),
            (Some(info), Some(receipt_info)) => (info, receipt_info),
            _ => return refused("Bot managed home provisioning is incomplete and requires reconciliation."),
        };
        if !info.file_type().is_dir() {
            return refused("Bot managed home is not an owned directory.");
        }
        assert_owned_by_current_user(&info, "Bot managed home")?;
        if fs::canonicalize(&candidate).map_err(storage_error)? != candidate {
            return refused("Bot managed home resolves outside its private root.");
        }
        if !is_private_regular_file(&receipt_info) {
            return refused("Bot managed home is missing its private ownership receipt.");
        }
        assert_owned_by_current_user(&receipt_info, "Bot managed home ownership receipt")?;
        repair_mode(&candidate, &info, PRIVATE_DIRECTORY_MODE)?;
        repair_mode(&receipt_path, &receipt_info, PRIVATE_FILE_MODE)?;
        let receipt = read_json(&receipt_path, RECEIPT_MAX_BYTES)?;
        let parsed = parse_bot_managed_home_receipt(&receipt)?;
        // Captured last, so the token describes the pathname as close to handoff as possible.
        // Effect code must still call `revalidate`.
        let incarnation = capture_home_incarnation(&candidate)?;
        assert_owned_volume(roots.volume, &incarnation, Some(&receipt_info))?;
        if !same_home_across_remount(&parsed.incarnation, &incarnation) {
            return refused("Bot managed home was replaced after its ownership receipt was issued.");
        }
        Ok(Some(BotManagedHomeInspection { home_path: candidate.to_string_lossy().into_owned(), incarnation, receipt }))
    }

    /// Prove a home that is about to be removed still belongs to `expected`. `label` is
    /// `rollback` or `delete`.
    fn prove_removable_home(
        roots: &VerifiedRoots,
        candidate: &Path,
        info: &Metadata,
        receipt_info: Option<&Metadata>,
        expected: &BotManagedHomeReceipt,
        label: &str,
    ) -> StorageResult<()> {
        if !info.file_type().is_dir() {
            return refused(format!("Bot managed home {label} target is unsafe."));
        }
        assert_owned_by_current_user(info, &format!("Bot managed home {label} target"))?;
        if fs::canonicalize(candidate).map_err(storage_error)? != candidate {
            return refused(format!("Bot managed home {label} target escaped its private root."));
        }
        let incarnation = capture_home_incarnation(candidate)?;
        assert_owned_volume(roots.volume, &incarnation, receipt_info)?;
        if !same_home_across_remount(&expected.incarnation, &incarnation) {
            return refused(format!("Bot managed home {label} refused a replaced directory."));
        }
        Ok(())
    }

    /// The receipt's metadata when one exists and it is exactly `expected`.
    fn expected_receipt_info(
        receipt_path: &Path,
        expected: &BotManagedHomeReceipt,
        label: &str,
    ) -> StorageResult<Option<Metadata>> {
        let Some(info) = lstat_optional(receipt_path)? else { return Ok(None) };
        if !is_private_regular_file(&info) {
            return refused(format!("Bot managed home {label} receipt is unsafe."));
        }
        let actual = parse_bot_managed_home_receipt(&read_json(receipt_path, RECEIPT_MAX_BYTES)?)?;
        if actual != *expected {
            return refused(format!("Bot managed home {label} refused a mismatched ownership receipt."));
        }
        Ok(Some(info))
    }

    /// The exclusive half of [`BotManagedWorkspaceStorage::create_home`], after the directory and
    /// any earlier receipt were proven.
    fn finish_creation(
        &self,
        owned: &OwnedRoots,
        candidate: &Path,
        receipt_path: &Path,
        new_receipt: Option<&BotManagedHomeReceipt>,
    ) -> StorageResult<()> {
        if let Some(receipt) = new_receipt {
            write_new_json(receipt_path, receipt)?;
        }
        // Covers `.git` too: provisioning itself never creates Git metadata.
        if !is_empty_directory(candidate)? {
            return refused("Bot managed home creation found unexpected content.");
        }
        File::open(candidate).and_then(|handle| handle.sync_all()).map_err(storage_error)?;
        self.sync(&[&owned.homes, &owned.receipts]);
        Ok(())
    }
}

impl BotManagedWorkspaceStorage for FileBotManagedWorkspaceStorage {
    fn read_manifest(&self) -> StorageResult<Option<Value>> {
        let manifest = self.roots()?.owned.root.join(BOT_MANAGED_WORKSPACE_MANIFEST);
        let Some(info) = lstat_optional(&manifest)? else { return Ok(None) };
        if !is_private_regular_file(&info) {
            return refused("Bot managed workspace manifest is not a private regular file.");
        }
        assert_owned_by_current_user(&info, "Bot managed workspace manifest")?;
        repair_mode(&manifest, &info, PRIVATE_FILE_MODE)?;
        Ok(Some(read_json(&manifest, MANIFEST_MAX_BYTES)?))
    }

    fn write_manifest(&self, document: &BotManagedWorkspaceDocument) -> StorageResult<()> {
        let owned = self.roots()?.owned;
        replace_json(&owned.root, BOT_MANAGED_WORKSPACE_MANIFEST, document)?;
        self.sync(&[&owned.root]);
        Ok(())
    }

    fn list_home_directory_names(&self) -> StorageResult<Vec<String>> {
        let owned = self.roots()?.owned;
        let mut names = directory_names(&owned.homes)?;
        for name in &names {
            assert_home_directory_name(name)?;
        }
        for filename in directory_names(&owned.receipts)? {
            let Some(name) = filename.strip_suffix(BOT_MANAGED_HOME_RECEIPT_SUFFIX) else {
                return refused("Bot managed receipt storage contains a foreign entry.");
            };
            assert_home_directory_name(name)?;
            if !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    fn inspect_home(&self, directory_name: &str) -> StorageResult<Option<BotManagedHomeInspection>> {
        assert_home_directory_name(directory_name)?;
        Self::inspect_home_with_roots(&self.roots()?, directory_name)
    }

    fn create_home(
        &self,
        directory_name: &str,
        receipt: &BotManagedHomeProvisioningReceipt,
    ) -> StorageResult<BotManagedHomeInspection> {
        assert_home_directory_name(directory_name)?;
        assert_provisioning_receipt(receipt)?;
        if receipt.directory_name != directory_name {
            return refused("Bot managed home receipt targets another directory.");
        }
        let roots = self.roots()?;
        let (candidate, receipt_path) = Self::paths(&roots.owned, directory_name);
        let created = match fs::DirBuilder::new().mode(PRIVATE_DIRECTORY_MODE).create(&candidate) {
            Ok(()) => true,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => false,
            Err(error) => return Err(storage_error(error)),
        };
        // `remove_dir` only ever removes an empty directory.
        let undo_creation = || {
            if created {
                fs::remove_dir(&candidate).ok();
            }
        };
        ensure_private_directory(&candidate, false)?;
        let receipt_info = lstat_optional(&receipt_path)?;
        let mut existing = None;
        if let Some(info) = &receipt_info {
            if !is_private_regular_file(info) {
                return refused("Bot managed home ownership receipt is unsafe.");
            }
            assert_owned_by_current_user(info, "Bot managed home ownership receipt")?;
            repair_mode(&receipt_path, info, PRIVATE_FILE_MODE)?;
            let actual = parse_bot_managed_home_receipt(&read_json(&receipt_path, RECEIPT_MAX_BYTES)?)?;
            if !same_provisioning_receipt(&actual, receipt) {
                undo_creation();
                return refused("Bot managed home is owned by another lifecycle reservation.");
            }
            existing = Some(actual);
        } else if !is_empty_directory(&candidate)? {
            return refused("Bot managed home recovery refused unexpected content.");
        }

        let incarnation = capture_home_incarnation(&candidate)?;
        assert_owned_volume(roots.volume, &incarnation, receipt_info.as_ref())?;
        if existing.as_ref().is_some_and(|actual| !same_home_across_remount(&actual.incarnation, &incarnation)) {
            undo_creation();
            return refused("Bot managed home was replaced after its ownership receipt was issued.");
        }
        let durable = BotManagedHomeReceipt {
            version: receipt.version,
            bot_id: receipt.bot_id.clone(),
            workspace_id: receipt.workspace_id.clone(),
            directory_name: receipt.directory_name.clone(),
            created_at: receipt.created_at,
            incarnation: incarnation.clone(),
        };
        let new_receipt = existing.is_none().then_some(&durable);
        if let Err(error) = self.finish_creation(&roots.owned, &candidate, &receipt_path, new_receipt) {
            // Undo only what this call made, and only while the empty directory is still the same.
            let still_ours = is_empty_directory(&candidate).unwrap_or(false)
                && capture_home_incarnation(&candidate)
                    .is_ok_and(|current| same_home_across_remount(&current, &incarnation))
                && self
                    .roots()
                    .is_ok_and(|now| assert_owned_volume(now.volume, &incarnation, receipt_info.as_ref()).is_ok());
            if still_ours {
                if existing.is_none() {
                    fs::remove_file(&receipt_path).ok();
                }
                undo_creation();
            }
            return Err(error);
        }
        match Self::inspect_home_with_roots(&roots, directory_name)? {
            Some(inspection) => Ok(inspection),
            None => refused("Bot managed home disappeared during creation."),
        }
    }

    fn remove_owned_empty_home(&self, directory_name: &str, receipt: &BotManagedHomeReceipt) -> StorageResult<bool> {
        if receipt.directory_name != directory_name {
            return refused("Bot managed home rollback receipt targets another directory.");
        }
        assert_home_directory_name(directory_name)?;
        let roots = self.roots()?;
        let (candidate, receipt_path) = Self::paths(&roots.owned, directory_name);
        let home_info = lstat_optional(&candidate)?;
        let receipt_info = Self::expected_receipt_info(&receipt_path, receipt, "rollback")?;
        if let Some(info) = &home_info {
            Self::prove_removable_home(&roots, &candidate, info, receipt_info.as_ref(), receipt, "rollback")?;
            if !is_empty_directory(&candidate)? {
                return Ok(false);
            }
        }
        if receipt_info.is_some() {
            fs::remove_file(&receipt_path).map_err(storage_error)?;
        }
        if home_info.is_some()
            && let Err(error) = fs::remove_dir(&candidate)
        {
            // Preserve the ownership evidence when another writer raced content into the home.
            if receipt_info.is_some() {
                write_new_json(&receipt_path, receipt).ok();
            }
            if error.kind() == ErrorKind::DirectoryNotEmpty {
                return Ok(false);
            }
            return Err(storage_error(error));
        }
        self.sync(&[&roots.owned.homes, &roots.owned.receipts]);
        Ok(true)
    }

    fn remove_owned_home(&self, directory_name: &str, receipt: &BotManagedHomeReceipt) -> StorageResult<()> {
        if receipt.directory_name != directory_name {
            return refused("Bot managed home delete receipt targets another directory.");
        }
        assert_home_directory_name(directory_name)?;
        let roots = self.roots()?;
        let (candidate, receipt_path) = Self::paths(&roots.owned, directory_name);
        let home_info = lstat_optional(&candidate)?;
        let receipt_info = Self::expected_receipt_info(&receipt_path, receipt, "delete")?;
        if let Some(info) = &home_info {
            if receipt_info.is_none() {
                return refused("Bot managed home delete refused a home without its receipt.");
            }
            Self::prove_removable_home(&roots, &candidate, info, receipt_info.as_ref(), receipt, "delete")?;
            let removed = Self::removed_homes_directory(&roots.owned)?;
            // Same private volume (proven above), so this rename is atomic.
            fs::rename(&candidate, removed.join(format!("{directory_name}-{}", RandomIds.uuid())))
                .map_err(storage_error)?;
        }
        if receipt_info.is_some() {
            fs::remove_file(&receipt_path).map_err(storage_error)?;
        }
        if home_info.is_some() || receipt_info.is_some() {
            self.sync(&[&roots.owned.homes, &roots.owned.receipts]);
        }
        Ok(())
    }

    fn purge_removed_homes(&self) -> StorageResult<()> {
        let removed = Self::removed_homes_directory(&self.roots()?.owned)?;
        for entry in fs::read_dir(&removed).map_err(storage_error)? {
            let entry = entry.map_err(storage_error)?;
            // A symbolic link is removed itself, never followed.
            let erased = if entry.file_type().map_err(storage_error)?.is_dir() {
                fs::remove_dir_all(entry.path())
            } else {
                fs::remove_file(entry.path())
            };
            match erased {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(storage_error(error)),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Convenience constructor matching `createBotManagedWorkspaceService`.
pub fn create_bot_managed_workspace_service(
    storage_options: FileBotManagedWorkspaceStorageOptions,
    now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    mint_workspace_id: Option<Box<dyn Fn() -> String + Send + Sync>>,
) -> BotManagedWorkspaceCore {
    BotManagedWorkspaceCore::new(Box::new(FileBotManagedWorkspaceStorage::new(storage_options)), now, mint_workspace_id)
}

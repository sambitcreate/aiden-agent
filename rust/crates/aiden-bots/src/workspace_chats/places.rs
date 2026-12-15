//! Bot workspace chat places store & parsing (`main/services/bot-workspace-chats/places.ts`
//! + `renderer/shared/bot-workspace-chats.ts`).

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_fs::store::{DataStore, DataStoreOptions};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Maximum workspace places per Bot (`BOT_WORKSPACE_CHATS_LIMITS.places`).
pub const BOT_WORKSPACE_CHATS_MAX_PLACES: usize = 50;
/// Chats one Bot has working at once (`BOT_WORKSPACE_CHATS_LIMITS.running`).
pub const BOT_WORKSPACE_CHATS_MAX_RUNNING: usize = 5;

/// Approval mode for a Bot's allowed workspace place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotChatPlaceApproval {
    /// Always allow starting chats in this workspace (including unattended turns).
    Always,
    /// Ask each time on attended turns; refused on unattended turns.
    Ask,
}

/// One workspace place entry in a Bot's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatPlace {
    /// Workspace id.
    pub workspace_id: String,
    /// Approval policy.
    pub approval: BotChatPlaceApproval,
}

/// Persisted places document (`version: 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotChatPlacesDocument {
    /// Schema version (1).
    pub version: u32,
    /// Per-Bot place lists.
    pub bots: BTreeMap<String, Vec<BotChatPlace>>,
}

/// Managed worktree metadata on a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktreeInfo {
    /// Parent repository path.
    pub repository_path: String,
    /// Worktree folder path.
    pub worktree_path: String,
    /// Branch name.
    pub branch: String,
    /// Commit SHA created from.
    pub created_from_head: String,
}

/// Workspace reference for approval lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRef {
    /// Workspace id.
    pub id: String,
    /// Folder path.
    pub folder_path: String,
    /// Optional managed worktree metadata.
    pub managed_worktree: Option<ManagedWorktreeInfo>,
}

/// Profile view row for a configured place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatPlacesViewRow {
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace name.
    pub name: String,
    /// Folder path.
    pub folder_path: String,
    /// Approval mode.
    pub approval: BotChatPlaceApproval,
}

/// Profile view row for an available workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatPlacesViewAvailable {
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace name.
    pub name: String,
    /// Folder path.
    pub folder_path: String,
}

/// Parsed Profile view of workspace chat places.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotChatPlacesView {
    /// Configured places carrying an approval.
    pub places: Vec<BotChatPlacesViewRow>,
    /// Available workspaces that can be added.
    pub available: Vec<BotChatPlacesViewAvailable>,
    /// Whether workspace chats are enabled.
    pub enabled: bool,
}

/// `/^[A-Za-z0-9._:-]{1,128}$/u`: a workspace id, exactly as `places` lists it.
pub(super) fn is_workspace_id(value: &str) -> bool {
    is_id(value, 128)
}

/// `/^[A-Za-z0-9._:-]{1,160}$/u`.
fn is_bot_id(value: &str) -> bool {
    is_id(value, 160)
}

fn is_id(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn parse_approval(value: &Value) -> Option<BotChatPlaceApproval> {
    match value.as_str() {
        Some("always") => Some(BotChatPlaceApproval::Always),
        Some("ask") => Some(BotChatPlaceApproval::Ask),
        _ => None,
    }
}

/// Parse a Bot's place list, dropping damaged/duplicate rows, keeping the first, and capping the length.
pub fn parse_bot_chat_places(value: &Value) -> Vec<BotChatPlace> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if out.len() >= BOT_WORKSPACE_CHATS_MAX_PLACES {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(ws_id) = obj.get("workspaceId").and_then(Value::as_str).filter(|s| is_workspace_id(s)) else {
            continue;
        };
        let Some(approval) = obj.get("approval").and_then(parse_approval) else {
            continue;
        };
        if seen.insert(ws_id.to_owned()) {
            out.push(BotChatPlace { workspace_id: ws_id.to_owned(), approval });
        }
    }
    out
}

/// Parse a `BotChatPlacesDocument`; damaged input reads as empty (`{ version: 1, bots: {} }`).
pub fn parse_bot_chat_places_document(value: &Value) -> BotChatPlacesDocument {
    let empty = BotChatPlacesDocument { version: 1, bots: BTreeMap::new() };
    let Some(obj) = value.as_object() else {
        return empty;
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return empty;
    }
    let Some(bots_obj) = obj.get("bots").and_then(Value::as_object) else {
        return empty;
    };
    let mut bots = BTreeMap::new();
    for (bot_id, list) in bots_obj {
        if !is_bot_id(bot_id) {
            continue;
        }
        let parsed = parse_bot_chat_places(list);
        if !parsed.is_empty() {
            bots.insert(bot_id.clone(), parsed);
        }
    }
    BotChatPlacesDocument { version: 1, bots }
}

/// Parse the Profile view of workspace chat places (`parseBotChatPlacesView`).
pub fn parse_bot_chat_places_view(value: &Value) -> BotChatPlacesView {
    let Some(obj) = value.as_object() else {
        return BotChatPlacesView { places: Vec::new(), available: Vec::new(), enabled: false };
    };
    let places = obj
        .get("places")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let o = item.as_object()?;
                    let workspace_id = o.get("workspaceId")?.as_str()?.to_owned();
                    let name = o.get("name")?.as_str()?.to_owned();
                    let folder_path = o.get("folderPath")?.as_str()?.to_owned();
                    let approval = parse_approval(o.get("approval")?)?;
                    Some(BotChatPlacesViewRow { workspace_id, name, folder_path, approval })
                })
                .collect()
        })
        .unwrap_or_default();
    let available = obj
        .get("available")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let o = item.as_object()?;
                    let workspace_id = o.get("workspaceId")?.as_str()?.to_owned();
                    let name = o.get("name")?.as_str()?.to_owned();
                    let folder_path = o.get("folderPath")?.as_str()?.to_owned();
                    Some(BotChatPlacesViewAvailable { workspace_id, name, folder_path })
                })
                .collect()
        })
        .unwrap_or_default();
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    BotChatPlacesView { places, available, enabled }
}

/// Resolve the effective approval for `workspace`, inheriting from its parent repo if it is a managed worktree.
pub fn bot_chat_place_approval(
    places: &[BotChatPlace],
    workspace: &WorkspaceRef,
    all_workspaces: &[WorkspaceRef],
) -> Option<BotChatPlaceApproval> {
    if let Some(direct) = places.iter().find(|p| p.workspace_id == workspace.id) {
        return Some(direct.approval);
    }
    let repo_path = workspace.managed_worktree.as_ref()?.repository_path.as_str();
    let parent = all_workspaces.iter().find(|w| w.managed_worktree.is_none() && w.folder_path == repo_path)?;
    places.iter().find(|p| p.workspace_id == parent.id).map(|p| p.approval)
}

/// Storage port for [`BotChatPlaceStore`].
pub trait BotChatPlaceStorage: Send + Sync {
    /// Load raw JSON value.
    fn load(&self) -> Result<Value, String>;
    /// Save validated document.
    fn save(&self, document: &BotChatPlacesDocument) -> Result<(), String>;
}

/// Logs a message and the error behind it.
pub type LogPlacesError = Box<dyn Fn(&str, &str) + Send + Sync>;

/// `bot-chat-places.json` in the profile: private, bounded, and read as empty when damaged
/// (`main/services/bot-workspace-chats/places-main.ts`).
pub struct FileBotChatPlaceStorage {
    store: DataStore<BotChatPlacesDocument>,
}

impl FileBotChatPlaceStorage {
    /// The file under `profile_dir`.
    pub fn new(profile_dir: PathBuf) -> Self {
        let options = DataStoreOptions {
            max_bytes: Some(1024 * 1024),
            file_mode: Some(0o600),
            normalize: Some(Arc::new(|value: &aiden_json::Value| {
                let value = serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null);
                parse_bot_chat_places_document(&value)
            })),
            ..DataStoreOptions::default()
        };
        let empty = BotChatPlacesDocument { version: 1, bots: BTreeMap::new() };
        Self { store: DataStore::at("bot-chat-places.json", empty, profile_dir, options) }
    }
}

impl BotChatPlaceStorage for FileBotChatPlaceStorage {
    fn load(&self) -> Result<Value, String> {
        let document = self.store.load().map_err(|error| error.to_string())?;
        serde_json::to_value(document).map_err(|error| error.to_string())
    }

    fn save(&self, document: &BotChatPlacesDocument) -> Result<(), String> {
        self.store.save(document.clone(), &|| true).map_err(|error| error.to_string())
    }
}

/// Durable store for per-Bot workspace chat places (`BotChatPlaceStore`).
pub struct BotChatPlaceStore {
    storage: Box<dyn BotChatPlaceStorage>,
    log_error: Option<LogPlacesError>,
    cached: Mutex<Option<BotChatPlacesDocument>>,
}

impl BotChatPlaceStore {
    /// Create a new store.
    pub fn new(storage: Box<dyn BotChatPlaceStorage>, log_error: Option<LogPlacesError>) -> Self {
        Self { storage, log_error, cached: Mutex::new(None) }
    }

    fn load_doc(&self, guard: &mut Option<BotChatPlacesDocument>) -> BotChatPlacesDocument {
        if let Some(doc) = guard.as_ref() {
            return doc.clone();
        }
        let doc = match self.storage.load() {
            Ok(raw) => parse_bot_chat_places_document(&raw),
            Err(err) => {
                self.log("Could not read the workspaces Bots may start chats in.", &err);
                BotChatPlacesDocument { version: 1, bots: BTreeMap::new() }
            }
        };
        *guard = Some(doc.clone());
        doc
    }

    /// Return a cloned list of places for `bot_id`.
    pub fn list(&self, bot_id: &str) -> Vec<BotChatPlace> {
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.load_doc(&mut guard);
        doc.bots.get(bot_id).cloned().unwrap_or_default()
    }

    /// Replace `bot_id`'s list atomically; refuses invalid bot ids and reverts on save failure.
    pub fn set(&self, bot_id: &str, raw_places: &[BotChatPlace]) -> Result<Vec<BotChatPlace>, String> {
        if !is_bot_id(bot_id) {
            return Err("Invalid Bot.".to_owned());
        }
        let cleaned = parse_bot_chat_places(&serde_json::to_value(raw_places).unwrap_or(Value::Null));
        self.replace(bot_id, &cleaned)?;
        Ok(cleaned)
    }

    /// A change counts only once it is saved: a save that fails leaves the list as it was, in memory
    /// too, so a removal the person saw fail can't come back after a restart.
    fn replace(&self, bot_id: &str, places: &[BotChatPlace]) -> Result<(), String> {
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self.load_doc(&mut guard);
        if places.is_empty() {
            next.bots.remove(bot_id);
        } else {
            next.bots.insert(bot_id.to_owned(), places.to_vec());
        }
        if let Err(err) = self.storage.save(&next) {
            self.log("Could not save the workspaces Bots may start chats in.", &err);
            return Err(err);
        }
        *guard = Some(next);
        Ok(())
    }

    fn log(&self, message: &str, error: &str) {
        if let Some(log) = &self.log_error {
            log(message, error);
        }
    }

    /// Forget `bot_id`'s places.
    pub fn forget(&self, bot_id: &str) -> Result<(), String> {
        self.replace(bot_id, &[])
    }

    /// Flush (no-op for synchronous writes).
    pub fn flush(&self) {}
}

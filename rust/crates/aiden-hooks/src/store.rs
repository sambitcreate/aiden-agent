//! Profile-owned hook entries (`<root>/hooks.json`) and repo `.aiden/hooks.json`
//! (`main/services/hooks/hook-store.ts`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use indexmap::IndexSet;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{
    HandlerValidation, ParseHooksOptions, ParsedHooksFile, ValidateHandlerOptions, hook_definition_for,
    hook_scope_id_part, is_hook_event, normalize_hook_scope, normalize_workspace_root, parse_hooks_config_text,
    validate_hook_handler,
};
use crate::json_file::HookJsonFile;
use crate::matcher::compile_hook_matcher;
use crate::types::{
    HookCommandHandler, HookDefinition, HookEvent, HookListing, HookScope, HookSource, HookStatus, ListingEvent,
};

pub const WORKSPACE_HOOKS_FILE: &str = ".aiden/hooks.json";
pub const MAX_WORKSPACE_HOOKS_FILE_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredHookEntry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub scope: HookScope,
    pub event: HookEvent,
    pub matcher: String,
    pub handler: Value,
    pub source: HookSource,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct HookStoreState {
    version: u32,
    entries: Vec<StoredHookEntry>,
}

fn empty_store() -> HookStoreState {
    HookStoreState { version: 1, entries: Vec::new() }
}

fn sanitize_scope(raw: &Value) -> Option<HookScope> {
    let obj = raw.as_object()?;
    match obj.get("kind")?.as_str()? {
        "global" => Some(HookScope::Global),
        "workspace" => {
            let root = obj.get("workspaceRoot")?.as_str()?;
            if !Path::new(root).is_absolute() {
                return None;
            }
            Some(normalize_hook_scope(&HookScope::Workspace { workspace_root: root.to_owned() }))
        }
        "chat" => {
            let chat_id = obj.get("chatId")?.as_str()?;
            if chat_id.is_empty() {
                return None;
            }
            Some(HookScope::Chat { chat_id: chat_id.to_owned() })
        }
        "bot" => {
            let bot_id = obj.get("botId")?.as_str()?;
            if bot_id.is_empty() {
                return None;
            }
            Some(HookScope::Bot { bot_id: bot_id.to_owned() })
        }
        _ => None,
    }
}

fn sanitize_store(raw: &Value) -> Result<HookStoreState, String> {
    let mut state = empty_store();
    let entries = raw
        .as_object()
        .and_then(|o| o.get("entries"))
        .and_then(Value::as_array)
        .ok_or_else(|| "it has no list of entries".to_owned())?;
    let mut seen = IndexSet::new();
    for item in entries {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(id) = entry.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        if seen.contains(id) {
            continue;
        }
        let Some(scope) = entry.get("scope").and_then(sanitize_scope) else {
            continue;
        };
        let Some(event_str) = entry.get("event").and_then(Value::as_str) else {
            continue;
        };
        if !is_hook_event(event_str) {
            continue;
        }
        let Some(event) = HookEvent::parse(event_str) else {
            continue;
        };
        let Some(handler) = entry.get("handler").filter(|v| v.is_object()).cloned() else {
            continue;
        };
        seen.insert(id.to_owned());
        let name =
            entry.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let matcher = entry.get("matcher").and_then(Value::as_str).unwrap_or("").to_owned();
        let source = match entry.get("source").and_then(Value::as_str) {
            Some("agent") => HookSource::Agent,
            Some("bot") => HookSource::Bot,
            _ => HookSource::Settings,
        };
        let created_at = entry
            .get("createdAt")
            .and_then(Value::as_i64)
            .or_else(|| entry.get("createdAt").and_then(Value::as_f64).map(|f| f as i64))
            .unwrap_or(0);
        let updated_at = entry
            .get("updatedAt")
            .and_then(Value::as_i64)
            .or_else(|| entry.get("updatedAt").and_then(Value::as_f64).map(|f| f as i64))
            .unwrap_or(0);
        state.entries.push(StoredHookEntry {
            id: id.to_owned(),
            name,
            scope,
            event,
            matcher,
            handler,
            source,
            created_at,
            updated_at,
        });
    }
    Ok(state)
}

/// A stored entry as a listing, before trust decides between active and waiting.
pub fn stored_entry_listing(entry: &StoredHookEntry) -> HookListing {
    let validation = validate_hook_handler(&entry.handler, ValidateHandlerOptions::default());
    let (handler, configured_type, val_reason) = match validation {
        HandlerValidation::Ok { handler, .. } => (handler, "command".to_owned(), None),
        HandlerValidation::Err { reason, configured_type, command } => {
            (HookCommandHandler::command(command), configured_type, Some(reason))
        }
    };
    let definition = hook_definition_for(
        &entry.id,
        entry.name.as_deref(),
        entry.event,
        Some(&entry.matcher),
        handler,
        &entry.scope,
        entry.source,
    );
    let matcher_reason = compile_hook_matcher(Some(&entry.matcher)).reason().map(ToOwned::to_owned);
    let reason = val_reason.or(matcher_reason);
    HookListing {
        id: definition.id,
        name: definition.name,
        event: ListingEvent::Known(definition.event),
        configured_event: entry.event.as_str().to_owned(),
        configured_type,
        matcher: definition.matcher,
        handler: definition.handler,
        scope: definition.scope,
        source: definition.source,
        digest: definition.digest,
        status: if reason.is_some() { HookStatus::Unsupported } else { HookStatus::WaitingForApproval },
        unsupported_reason: reason,
        last_run: None,
        script_files: None,
        script_coverage: None,
    }
}

/// Profile-owned store of hooks (`<root>/hooks.json`).
pub struct HookEntryStore {
    state: RwLock<HookStoreState>,
    file: HookJsonFile<HookStoreState>,
}

impl HookEntryStore {
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        let file = HookJsonFile::new(move || root().join("hooks.json"), sanitize_store, empty_store);
        Self { state: RwLock::new(empty_store()), file }
    }

    pub async fn load(&self) -> Result<(), String> {
        let loaded = self.file.read().await?;
        if let Ok(mut guard) = self.state.write() {
            *guard = loaded;
        }
        Ok(())
    }

    pub async fn flush(&self) {
        self.file.flush().await;
    }

    pub fn entries(&self) -> Vec<StoredHookEntry> {
        self.state.read().map(|g| g.entries.clone()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<StoredHookEntry> {
        self.state.read().ok().and_then(|g| g.entries.iter().find(|e| e.id == id).cloned())
    }

    pub async fn upsert(&self, entry: StoredHookEntry) -> Result<(), String> {
        let snap = {
            let mut guard = self.state.write().map_err(|_| "entry store lock poisoned")?;
            if let Some(existing) = guard.entries.iter_mut().find(|e| e.id == entry.id) {
                *existing = entry;
            } else {
                guard.entries.push(entry);
            }
            guard.clone()
        };
        self.file.write(&snap).await
    }

    pub async fn remove(&self, id: &str) -> Result<bool, String> {
        let (removed, snap) = {
            let mut guard = self.state.write().map_err(|_| "entry store lock poisoned")?;
            let before = guard.entries.len();
            guard.entries.retain(|e| e.id != id);
            if guard.entries.len() == before {
                return Ok(false);
            }
            (true, guard.clone())
        };
        self.file.write(&snap).await?;
        Ok(removed)
    }
}

/// Parsed `<workspaceRoot>/.aiden/hooks.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspaceHooksFile {
    pub present: bool,
    pub unreadable: bool,
    pub hooks: Vec<HookListing>,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

/// Id prefix for a repo's hooks; distinct from profile entries in the same workspace.
pub fn workspace_file_id_prefix(workspace_root: &str) -> String {
    format!("repo:{}", hook_scope_id_part(&HookScope::Workspace { workspace_root: workspace_root.to_owned() }))
}

/// Read `<workspaceRoot>/.aiden/hooks.json` without following symlinks and with a size bound.
pub async fn read_workspace_hooks_file(workspace_root: &str) -> WorkspaceHooksFile {
    let workspace_root = workspace_root.to_owned();
    tokio::task::spawn_blocking(move || read_workspace_hooks_file_sync(&workspace_root)).await.unwrap_or_else(|e| {
        WorkspaceHooksFile {
            present: true,
            unreadable: true,
            hooks: Vec::new(),
            problems: vec![format!("The hooks file could not be read: {e}")],
            warnings: Vec::new(),
        }
    })
}

pub fn read_workspace_hooks_file_sync(workspace_root: &str) -> WorkspaceHooksFile {
    let root = normalize_workspace_root(workspace_root);
    let scope = HookScope::Workspace { workspace_root: root.clone() };
    let empty = |problem: Option<String>, present: bool| WorkspaceHooksFile {
        present,
        unreadable: problem.is_some(),
        hooks: Vec::new(),
        problems: problem.into_iter().collect(),
        warnings: Vec::new(),
    };

    let dir = Path::new(&root).join(".aiden");
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return empty(Some(".aiden is not a plain folder, so its hooks were not read.".to_owned()), true);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound || err.kind() == std::io::ErrorKind::NotADirectory => {
            return empty(None, false);
        }
        Err(err) => {
            return empty(Some(format!("The hooks file could not be read: {err}")), true);
        }
    }

    let file_path = Path::new(&root).join(WORKSPACE_HOOKS_FILE);
    #[cfg(unix)]
    let open_res = {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32;
        std::fs::OpenOptions::new().read(true).custom_flags(flags).open(&file_path)
    };
    #[cfg(not(unix))]
    let open_res = std::fs::File::open(&file_path);

    let mut handle = match open_res {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return empty(None, false),
        Err(err) => {
            return empty(Some(format!("The hooks file could not be read: {err}")), true);
        }
    };

    let meta = match handle.metadata() {
        Ok(m) => m,
        Err(err) => {
            return empty(Some(format!("The hooks file could not be read: {err}")), true);
        }
    };
    if !meta.is_file() {
        return empty(Some("The hooks file is not a regular file.".to_owned()), true);
    }
    if meta.len() > MAX_WORKSPACE_HOOKS_FILE_BYTES as u64 {
        return empty(
            Some(format!("The hooks file is larger than {} KiB.", MAX_WORKSPACE_HOOKS_FILE_BYTES / 1024)),
            true,
        );
    }

    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match handle.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_WORKSPACE_HOOKS_FILE_BYTES {
                    return empty(
                        Some(format!("The hooks file is larger than {} KiB.", MAX_WORKSPACE_HOOKS_FILE_BYTES / 1024)),
                        true,
                    );
                }
            }
            Err(err) => {
                return empty(Some(format!("The hooks file could not be read: {err}")), true);
            }
        }
    }

    let text = String::from_utf8_lossy(&buf);
    let ParsedHooksFile { hooks, problems, warnings } = parse_hooks_config_text(
        &text,
        &ParseHooksOptions { scope, source: HookSource::WorkspaceFile, id_prefix: workspace_file_id_prefix(&root) },
    );
    let unreadable = hooks.is_empty() && !problems.is_empty();
    WorkspaceHooksFile { present: true, unreadable, hooks, problems, warnings }
}

/// The runnable definition behind a listing, or `None` when unsupported.
pub fn listing_definition(listing: &HookListing) -> Option<HookDefinition> {
    if listing.status == HookStatus::Unsupported {
        return None;
    }
    let ListingEvent::Known(event) = listing.event else {
        return None;
    };
    Some(HookDefinition {
        id: listing.id.clone(),
        name: listing.name.clone(),
        event,
        matcher: listing.matcher.clone(),
        handler: listing.handler.clone(),
        scope: listing.scope.clone(),
        source: listing.source,
        digest: listing.digest.clone(),
    })
}

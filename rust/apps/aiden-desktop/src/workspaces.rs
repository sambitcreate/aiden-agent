//! Workspaces in `<userData>/config.json` through the config store's own operations
//! (`workspaceApplicationService` and `noWorkspace`).

pub(crate) mod update;

use std::collections::HashSet;
use std::fs::DirBuilder;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use aiden_chats::NewChat;
use aiden_chats::store::ChatStoreError;
use aiden_feature_composer::WorkspaceEntry;
use aiden_json::{Object, Value};
use aiden_shell_core::route::Route;

use crate::app::App;

/// The default workspace's id (`DEFAULT_WORKSPACE_ID`).
pub const DEFAULT_WORKSPACE_ID: &str = aiden_config::workspaces::DEFAULT_WORKSPACE_ID;
/// Display name of every hidden no-workspace record (`NO_WORKSPACE_NAME`).
pub const NO_WORKSPACE_NAME: &str = "No workspace";
/// Folder under `<userData>` that holds per-chat private directories (`chat-folders`).
pub const CHAT_FOLDERS_DIR: &str = "chat-folders";

/// A newly allocated private no-workspace record reserved while a draft's first send runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedNoWorkspaceSend {
    created_workspace_id: Option<String>,
    previous_workspace_id: Option<String>,
}

fn id_of(saved: &Value) -> Result<String, String> {
    saved.get("id").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| "The workspace has no id.".to_owned())
}

/// "New empty workspace": a workspace named `name` with no folder (or on `folder`); returns its id.
pub fn create(s: &mut App, name: &str, folder: Option<&Path>) -> Result<String, String> {
    let service = &s.workspace_changes.service;
    let saved = match folder {
        Some(folder) => service.create_from_folder(&folder.to_string_lossy(), Some(name), Default::default()),
        None => service.create(&aiden_json::json!({ "name": name, "permission": "ask" })),
    }?;
    id_of(&Value::Object(saved))
}

/// "Scratch": a workspace on a fresh private folder under `~/aiden`; returns its id.
pub fn create_scratch(s: &mut App) -> Result<String, String> {
    id_of(&Value::Object(s.workspace_changes.service.create_scratch()?))
}

/// Open folder as workspace: reuses a workspace already on `folder`, else adds one named after it.
pub fn add_folder(s: &mut App, folder: &Path) -> Result<String, String> {
    add_folder_from(s, folder, false)
}

/// [`add_folder`] for a typed path or a finished clone, which usage data tells apart.
pub fn add_folder_by_path(s: &mut App, folder: &Path) -> Result<String, String> {
    add_folder_from(s, folder, true)
}

fn add_folder_from(s: &mut App, folder: &Path, from_path: bool) -> Result<String, String> {
    let canonical = std::fs::canonicalize(folder).map_err(|e| e.to_string())?;
    let text = canonical.to_string_lossy().into_owned();
    if let Some(existing) = s.workspaces.iter().find(|w| w.folder_path.as_deref() == Some(text.as_str())) {
        return Ok(existing.id.clone());
    }
    let options = aiden_remote_host::workspace_service::FolderCreationOptions { from_path, assert_current: None };
    id_of(&Value::Object(s.workspace_changes.service.create_from_folder(&text, None, options)?))
}

/// Creates a persisted ordinary chat (`chats:create`), initializing `<userData>/chats` on demand.
pub fn create_chat(s: &mut App, workspace_id: Option<&str>, title: Option<&str>) -> Result<Object, String> {
    crate::write_guard::check(&s.paths.user_data.join("chats").join("index.json"), &s.paths);
    let chats_dir = s.paths.user_data.join("chats");
    aiden_fs::ensure_private_directory(&chats_dir, aiden_fs::Existing::Harden, &s.paths.home, &s.paths.user_data)
        .map_err(|e| e.to_string())?;
    let chat = NewChat {
        workspace_id: workspace_id.map(str::to_owned),
        title: title.map(str::to_owned),
        ..NewChat::default()
    };
    s.services.chats.create(chat).map_err(|e| e.to_string())
}

/// TS `noWorkspaceHome`: the `"default"` hidden record when it is one, else the oldest.
pub fn no_workspace_home(workspaces: &[WorkspaceEntry]) -> Option<&WorkspaceEntry> {
    let mut home: Option<&WorkspaceEntry> = None;
    for workspace in workspaces.iter().filter(|w| w.no_workspace) {
        if workspace.id == DEFAULT_WORKSPACE_ID {
            return Some(workspace);
        }
        if home.is_none_or(|h| workspace.created_at < h.created_at) {
            home = Some(workspace);
        }
    }
    home
}

/// `sidebarGroupWorkspaceId`: maps a hidden no-workspace id onto the shared `Chats` group's id; other
/// ids pass through. A repeated id means its first record.
pub fn group_workspace_id(workspace_id: &str, workspaces: &[WorkspaceEntry]) -> String {
    let hidden = workspaces.iter().find(|w| w.id == workspace_id).is_some_and(|w| w.no_workspace);
    match no_workspace_home(workspaces) {
        Some(home) if hidden => home.id.clone(),
        _ => workspace_id.to_owned(),
    }
}

/// [`group_workspace_id`] over the app's workspaces.
pub fn sidebar_group_id(s: &App, workspace_id: &str) -> String {
    group_workspace_id(workspace_id, &s.workspaces)
}

/// Returns `chat_id`'s workspace id from the sidebar list or chat metadata on disk.
pub fn chat_workspace_id(s: &App, chat_id: &str) -> Option<String> {
    if let Some(chat) = s.sidebar.chats.iter().find(|c| c.id == chat_id && !c.draft) {
        return Some(chat.workspace_id.clone());
    }
    s.services
        .chats
        .get_meta(chat_id)
        .ok()
        .flatten()
        .and_then(|m| m.get("workspaceId").and_then(Value::as_str).map(str::to_owned))
}

/// What a delete or a removal says when refused canvas edits go with it.
pub const REFUSED_DESIGN_NOTE: &str = "Unsaved Design canvas edits that couldn't be saved will be discarded.";

/// `workspaceHiddenWithoutRemainingChats`: a hidden (or already gone) workspace that keeps no chat
/// beyond `excluding`, so nothing could show its canvas again.
pub fn hidden_without_remaining_chats(s: &App, workspace_id: &str, excluding: &[String]) -> bool {
    if s.workspaces.iter().any(|w| w.id == workspace_id && !w.no_workspace) {
        return false;
    }
    !s.sidebar.chats.iter().any(|c| !c.draft && c.workspace_id == workspace_id && !excluding.contains(&c.id))
}

/// Returns the currently open persisted chat's workspace id, if a chat route is open.
pub fn open_chat_workspace_id(s: &App) -> Option<String> {
    s.open_chat_id().and_then(|id| chat_workspace_id(s, id))
}

/// Workspace id for the composer's controls (open persisted chat's workspace, else active draft workspace).
pub fn effective_composer_workspace_id(s: &App) -> Option<String> {
    open_chat_workspace_id(s).or_else(|| s.composer_snap.active_workspace_id.clone())
}

fn ensure_private_dir_0700(path: &Path, recursive: bool) -> std::io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path)
}

fn list_chat_metas_safe(s: &App, workspace_id: Option<&str>) -> Result<Vec<Object>, String> {
    match s.services.chats.list(workspace_id) {
        Ok(list) => Ok(list),
        Err(ChatStoreError::Io(e)) if e.kind() == ErrorKind::NotFound && !s.paths.user_data.join("chats").exists() => {
            Ok(Vec::new())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn has_chats_in_workspace(s: &App, workspace_id: &str) -> Result<bool, String> {
    Ok(!list_chat_metas_safe(s, Some(workspace_id))?.is_empty())
}

fn workspace_is_no_workspace(record: &Value) -> bool {
    record.get("noWorkspace").and_then(Value::as_bool) == Some(true)
}

/// `releaseNoWorkspaceAfterChat(workspaceId)`: the record goes, then its private folder (to the
/// Trash when something is left in it), once no chat uses it.
pub(crate) fn release_no_workspace_by_id(s: &App, workspace_id: &str) {
    if let Err(err) = s.workspace_changes.service.release_no_workspace_after_chat(workspace_id) {
        eprintln!("aiden: could not release no-workspace record {workspace_id}: {err}");
    }
}

/// Allocates a fresh hidden `<userData>/chat-folders/<slug>` workspace record (`createNoWorkspace`).
pub fn create_no_workspace(s: &App) -> Result<Value, String> {
    s.workspace_changes.service.create_no_workspace().map(Value::Object)
}

/// Ensures an existing hidden `noWorkspace` folder on `workspace_id` exists on disk before use
/// (`restoreNoWorkspaceFolder`).
pub fn restore_no_workspace_folder(s: &App, workspace_id: &str) -> Result<(), String> {
    let Some(workspace) = s.services.stores.get_workspace(workspace_id).map_err(|e| e.to_string())? else {
        return Ok(());
    };
    if !workspace_is_no_workspace(&workspace) {
        return Ok(());
    }
    let Some(folder) = workspace.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    let path = Path::new(folder);
    if path.exists() {
        return if path.is_dir() {
            Ok(())
        } else {
            Err("The workspace folder path exists and is not a directory.".to_owned())
        };
    }
    let root = s.paths.user_data.join(CHAT_FOLDERS_DIR);
    if path.starts_with(&root) {
        aiden_fs::ensure_private_directory(&root, aiden_fs::Existing::Harden, &s.paths.home, &s.paths.user_data)
            .map_err(|e| e.to_string())?;
    }
    match ensure_private_dir_0700(path, true) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Startup migration & cleanup (`workspaceApplicationService.prepareNoWorkspaceChats`):
/// 1. Migrates an older install's folderless `default` workspace in place to `noWorkspace: true`
///    with a real directory under `<userData>/chat-folders/<slug>`.
/// 2. Releases abandoned non-`default` hidden records whose chats no longer exist on disk.
pub fn prepare_no_workspace_chats(s: &App) {
    if !s.services.stores.writable() {
        return;
    }
    if let Err(err) = restore_no_workspace_folder(s, DEFAULT_WORKSPACE_ID) {
        eprintln!("aiden: could not restore default no-workspace folder: {err}");
    }
    if let Err(err) = s.workspace_changes.service.prepare_no_workspace_chats() {
        eprintln!("aiden: could not prepare no-workspace chats: {err}");
    }
}

/// Updates the active draft's workspace across composer snapshot, tracked draft map, and draft store.
pub fn set_active_draft_workspace(s: &mut App, workspace_id: &str) {
    s.composer_snap.active_workspace_id = Some(workspace_id.to_owned());
    if let Some(entry) = s.draft_workspaces.get_mut(&s.draft_id) {
        *entry = workspace_id.to_owned();
    }
    s.sync_current_draft(Some(workspace_id));
}

impl App {
    /// Moves the draft to workspace `id` and remembers it as the last one used. What a person picks
    /// comes through `ComposerHost::select_workspace`, which open work can hold back.
    pub fn enter_workspace(&mut self, id: &str) {
        set_active_draft_workspace(self, id);
        if !self.workspaces.iter().any(|w| w.id == id && w.no_workspace) {
            let patch = aiden_json::json!({ "lastWorkspaceId": id });
            if self.services.settings.set(&patch).is_ok() {
                self.reload_settings();
            }
        }
        self.sync();
    }
}

/// Switches the active draft to the `Chats` group's `No workspace` home (without persisting
/// `lastWorkspaceId`, matching TS `chooseNoWorkspace`).
pub fn choose_no_workspace(s: &mut App) {
    let target = match no_workspace_home(&s.workspaces) {
        Some(home) => home.id.clone(),
        None => match create_no_workspace(s) {
            Ok(saved) => {
                let Ok(id) = id_of(&saved) else {
                    s.toast_error_now("No workspace is unavailable.", None);
                    return;
                };
                s.reload_workspaces();
                id
            }
            Err(err) => {
                s.toast_error_now("No workspace could not be created.", Some(&err));
                return;
            }
        },
    };
    set_active_draft_workspace(s, &target);
    s.sync();
}

fn ensure_dedicated_draft_no_workspace(s: &mut App, current_id: &str) -> Result<(String, bool), String> {
    if !s.workspaces.iter().any(|w| w.id == current_id && w.no_workspace) {
        return Ok((current_id.to_owned(), false));
    }
    if has_chats_in_workspace(s, current_id)? {
        let saved = create_no_workspace(s)?;
        let new_id = id_of(&saved)?;
        s.reload_workspaces();
        set_active_draft_workspace(s, &new_id);
        Ok((new_id, true))
    } else {
        restore_no_workspace_folder(s, current_id)?;
        Ok((current_id.to_owned(), false))
    }
}

/// Prepares the hidden `chat-folders/<slug>` workspace before a first message or next message
/// sends (`noWorkspaceFolderForFirstSend` + `restoreNoWorkspaceFolder`).
pub fn prepare_no_workspace_send(s: &mut App) -> Result<PreparedNoWorkspaceSend, String> {
    if let Some(open_ws) = open_chat_workspace_id(s) {
        restore_no_workspace_folder(s, &open_ws)?;
        return Ok(PreparedNoWorkspaceSend::default());
    }
    // Never allocate a new hidden folder if the send cannot even be attempted.
    if s.services.background.is_none() || s.model_readiness_message().is_some() {
        return Ok(PreparedNoWorkspaceSend::default());
    }
    let Some(current_id) = s.composer_snap.active_workspace_id.clone() else {
        return Ok(PreparedNoWorkspaceSend::default());
    };
    let (resolved_id, created) = ensure_dedicated_draft_no_workspace(s, &current_id)?;
    Ok(PreparedNoWorkspaceSend {
        created_workspace_id: created.then_some(resolved_id),
        previous_workspace_id: created.then_some(current_id),
    })
}

/// Rolls back a freshly allocated hidden workspace if a first-message send fails before creating
/// the chat on disk (`releaseUnusedWorkspace`).
pub fn rollback_no_workspace_send(s: &mut App, chat_id: &str, prepared: PreparedNoWorkspaceSend) {
    let Some(created_id) = prepared.created_workspace_id else { return };
    if s.services.chats.get_meta(chat_id).ok().flatten().is_some() {
        return;
    }
    let restored = prepared.previous_workspace_id.or_else(|| no_workspace_home(&s.workspaces).map(|w| w.id.clone()));
    if let Some(id) = restored.as_deref() {
        set_active_draft_workspace(s, id);
    } else {
        s.composer_snap.active_workspace_id = None;
        s.sync_current_draft(None);
    }
    release_no_workspace_by_id(s, &created_id);
    s.reload_workspaces();
    s.sync();
}

/// Allocates a dedicated hidden workspace when a draft's approvals change while the current
/// no-workspace record already holds a saved chat (`changeApprovals` on a No workspace draft).
pub fn prepare_no_workspace_for_draft_mutation(s: &mut App, current_id: &str) -> Result<String, String> {
    let (id, _) = ensure_dedicated_draft_no_workspace(s, current_id)?;
    Ok(id)
}

/// Releases an unused non-`default` no-workspace record and its empty directory after its chat is
/// deleted (`releaseNoWorkspaceAfterChat`), then rehomes any stranded drafts back to the Chats home.
pub fn after_chat_deleted(s: &mut App, deleted_workspace_id: Option<&str>) {
    if let Some(ws_id) = deleted_workspace_id {
        release_no_workspace_by_id(s, ws_id);
    }
    s.reload_workspaces();
    rehome_stranded_drafts(s);
}

/// Rehomes open or background drafts whose target workspace was deleted (`rehomeStrandedNoWorkspaceDrafts`).
pub fn rehome_stranded_drafts(s: &mut App) {
    let known: HashSet<String> = s.workspaces.iter().map(|w| w.id.clone()).collect();
    // A draft whose first message is being saved keeps the folder it is saved in.
    let sending = |id: &str| s.shell_cores.drafts.get(id).is_some_and(|draft| draft.sending);
    let stranded_keys: Vec<String> = s
        .draft_workspaces
        .iter()
        .filter(|(id, ws)| !ws.is_empty() && !known.contains(ws.as_str()) && !sending(id))
        .map(|(id, _)| id.clone())
        .collect();
    let active_stranded =
        !sending(&s.draft_id) && s.composer_snap.active_workspace_id.as_deref().is_some_and(|id| !known.contains(id));
    if stranded_keys.is_empty() && !active_stranded {
        return;
    }
    let home_id = match no_workspace_home(&s.workspaces) {
        Some(home) => home.id.clone(),
        None => match create_no_workspace(s) {
            Ok(saved) => {
                let Ok(id) = id_of(&saved) else { return };
                s.reload_workspaces();
                id
            }
            Err(_) => {
                if let Some(first) = s.workspaces.first() {
                    first.id.clone()
                } else {
                    return;
                }
            }
        },
    };
    for draft_id in &stranded_keys {
        s.draft_workspaces.insert(draft_id.clone(), home_id.clone());
        if let Err(err) = s.shell_cores.drafts.update(draft_id, Some(&home_id), None) {
            eprintln!("aiden: could not rehome draft {draft_id}: {err}");
        }
    }
    if active_stranded || stranded_keys.iter().any(|id| id == &s.draft_id) {
        s.composer_snap.active_workspace_id = Some(home_id.clone());
        if matches!(s.route(), Route::Home) {
            s.sync_current_draft(Some(&home_id));
        }
    }
}

/// Keeps `composer_snap.active_workspace_id` aligned with the opened chat's workspace (and when
/// returning to Home, restores the active draft's workspace if known).
///
/// Never switches `active_workspace_id` to an ID missing from `s.workspaces` (removed workspace or
/// the reserved `"assistant"` workspace). When an open ordinary saved chat belongs to a removed
/// workspace, shows [`crate::singleton::deep_link::MISSING_WORKSPACE_TOAST`] once for that chat.
pub fn sync_active_workspace_for_open_chat(s: &mut App) {
    if s.open_chat_id() != s.navigation.reported_missing_workspace_chat.as_deref() {
        s.navigation.reported_missing_workspace_chat = None;
    }
    if let Some(chat_id) = s.open_chat_id().map(str::to_owned)
        && !s.is_draft(&chat_id)
        && let Some(ws_id) = chat_workspace_id(s, &chat_id)
    {
        if s.workspaces.iter().any(|w| w.id == ws_id) {
            s.composer_snap.active_workspace_id = Some(ws_id);
            return;
        }
        if ws_id != "assistant" && s.navigation.reported_missing_workspace_chat.as_deref() != Some(chat_id.as_str()) {
            let is_ordinary = s
                .services
                .chats
                .get_meta(&chat_id)
                .ok()
                .flatten()
                .is_none_or(|meta| !meta.contains_key("botId") && !meta.contains_key("owner"));
            if is_ordinary {
                s.navigation.reported_missing_workspace_chat = Some(chat_id);
                s.toast_error_now(crate::singleton::deep_link::MISSING_WORKSPACE_TOAST, None);
            }
        }
        return;
    }
    if matches!(s.route(), Route::Home) {
        if let Some(ws) = s
            .draft_workspaces
            .get(&s.draft_id)
            .filter(|id| !id.is_empty() && s.workspaces.iter().any(|w| w.id == **id))
            .cloned()
        {
            s.composer_snap.active_workspace_id = Some(ws);
        } else if s
            .composer_snap
            .active_workspace_id
            .as_deref()
            .is_some_and(|id| !s.workspaces.iter().any(|w| w.id == id))
        {
            s.composer_snap.active_workspace_id =
                no_workspace_home(&s.workspaces).or_else(|| s.workspaces.first()).map(|w| w.id.clone());
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use aiden_core::{EnvSnapshot, Platform};
    use std::path::PathBuf;

    fn test_app(root: &Path) -> App {
        let paths = test_profile(root);
        bootstrap(&paths).expect("bootstrap profile");
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        App::new(paths, env)
    }

    #[test]
    fn startup_migrates_legacy_default_and_releases_abandoned_hidden_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        // Fresh `App::new` already migrates `"default"` to `noWorkspace: true` with a directory
        // directly under `<userData>/chat-folders/` (not canonicalized).
        let default_ws =
            app.services.stores.get_workspace(DEFAULT_WORKSPACE_ID).expect("read default").expect("default exists");
        assert_eq!(default_ws.get("noWorkspace").and_then(Value::as_bool), Some(true));
        assert_eq!(default_ws.get("name").and_then(Value::as_str), Some(NO_WORKSPACE_NAME));
        assert_eq!(default_ws.get("permission").and_then(Value::as_str), Some("ask"));
        let folder = PathBuf::from(default_ws.get("folderPath").and_then(Value::as_str).expect("folderPath"));
        assert_eq!(folder.parent(), Some(app.paths.user_data.join(CHAT_FOLDERS_DIR).as_path()));
        assert!(folder.is_dir());

        // Create an abandoned non-default noWorkspace record and a legacy folderless default.
        let orphan = create_no_workspace(&app).expect("create orphan");
        let orphan_id = orphan.get("id").and_then(Value::as_str).expect("id").to_owned();
        let orphan_folder = PathBuf::from(orphan.get("folderPath").and_then(Value::as_str).expect("folderPath"));
        assert!(orphan_folder.is_dir());

        let config_path = app.paths.user_data.join("config.json");
        let mut raw: Value = app.services.stores.local.load().expect("load config");
        if let Some(list) = raw.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut) {
            for w in list.iter_mut() {
                if w.get("id").and_then(Value::as_str) == Some(DEFAULT_WORKSPACE_ID)
                    && let Some(obj) = w.as_object_mut()
                {
                    obj.insert("name", Value::from("Workspace"));
                    obj.insert("permission", Value::from("full"));
                    obj.remove("folderPath");
                    obj.remove("noWorkspace");
                }
            }
        }
        aiden_fs::write_json_atomic(&config_path, &raw, aiden_fs::WriteJson::default()).expect("rewrite legacy config");

        app = test_app(dir.path());
        let migrated =
            app.services.stores.get_workspace(DEFAULT_WORKSPACE_ID).expect("read migrated").expect("migrated exists");
        assert_eq!(migrated.get("noWorkspace").and_then(Value::as_bool), Some(true));
        assert_eq!(migrated.get("name").and_then(Value::as_str), Some(NO_WORKSPACE_NAME));
        assert_eq!(migrated.get("permission").and_then(Value::as_str), Some("full"));
        let migrated_folder = PathBuf::from(migrated.get("folderPath").and_then(Value::as_str).expect("folderPath"));
        assert!(migrated_folder.is_dir());
        assert!(app.services.stores.get_workspace(&orphan_id).expect("read orphan").is_none());
        assert!(!orphan_folder.exists());
    }

    #[test]
    fn restore_recreates_missing_folder_and_release_deletes_unused_non_default_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        let extra = create_no_workspace(&app).expect("create extra");
        let extra_id = extra.get("id").and_then(Value::as_str).expect("id").to_owned();
        let extra_folder = PathBuf::from(extra.get("folderPath").and_then(Value::as_str).expect("folderPath"));
        app.reload_workspaces();

        std::fs::remove_dir(&extra_folder).expect("remove folder");
        assert!(!extra_folder.exists());
        restore_no_workspace_folder(&app, &extra_id).expect("restore folder");
        assert!(extra_folder.is_dir());

        after_chat_deleted(&mut app, Some(&extra_id));
        assert!(app.services.stores.get_workspace(&extra_id).expect("read extra").is_none());
        assert!(!extra_folder.exists());
    }

    #[test]
    fn release_removes_non_empty_chat_folder_but_refuses_paths_outside_chat_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        let extra = create_no_workspace(&app).expect("create extra");
        let extra_id = extra.get("id").and_then(Value::as_str).expect("id").to_owned();
        let extra_folder = PathBuf::from(extra.get("folderPath").and_then(Value::as_str).expect("folderPath"));
        std::fs::write(extra_folder.join("scratch.txt"), "hello").expect("write scratch file");
        app.reload_workspaces();

        after_chat_deleted(&mut app, Some(&extra_id));
        assert!(app.services.stores.get_workspace(&extra_id).expect("read extra").is_none());
        assert!(!extra_folder.exists(), "non-empty private chat folder is removed on release");

        let kept = app.paths.home.join(".Trash").join(extra_folder.file_name().expect("folder name"));
        #[cfg(target_os = "macos")]
        assert_eq!(std::fs::read_to_string(kept.join("scratch.txt")).expect("in the Trash"), "hello");
        #[cfg(not(target_os = "macos"))]
        let _ = kept;

        let outside = dir.path().join("outside-folder");
        std::fs::create_dir_all(&outside).expect("create outside");
        std::fs::write(outside.join("keep.txt"), "precious").expect("write outside file");
        let strayed = aiden_json::json!({
            "id": "strayed",
            "name": NO_WORKSPACE_NAME,
            "folderPath": outside.to_string_lossy(),
            "permission": "ask",
            "noWorkspace": true,
            "createdAt": 1.0,
            "updatedAt": 1.0,
        });
        app.services.stores.save_workspace(&strayed, None).expect("save strayed record");
        after_chat_deleted(&mut app, Some("strayed"));
        assert!(app.services.stores.get_workspace("strayed").expect("read strayed").is_none());
        assert!(outside.join("keep.txt").is_file(), "paths outside chat-folders are never thrown away");
    }

    #[test]
    fn choose_no_workspace_keeps_tracked_draft_workspace_in_sync() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut app = test_app(dir.path());
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).expect("create project");
        let project_id = add_folder(&mut app, &project).expect("add folder");
        app.reload_workspaces();
        app.draft_workspaces.insert(app.draft_id.clone(), project_id.clone());
        set_active_draft_workspace(&mut app, &project_id);
        assert_eq!(app.composer_snap.active_workspace_id.as_deref(), Some(project_id.as_str()));

        choose_no_workspace(&mut app);
        assert_eq!(app.composer_snap.active_workspace_id.as_deref(), Some(DEFAULT_WORKSPACE_ID));
        assert_eq!(app.draft_workspaces.get(&app.draft_id).map(String::as_str), Some(DEFAULT_WORKSPACE_ID));

        sync_active_workspace_for_open_chat(&mut app);
        assert_eq!(
            app.composer_snap.active_workspace_id.as_deref(),
            Some(DEFAULT_WORKSPACE_ID),
            "subsequent navigation sync does not revert a tracked draft back to the old workspace"
        );
    }
    #[test]
    fn reading_every_workspace_permission_at_once_matches_reading_each() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = test_app(dir.path());
        app.services
            .stores
            .local
            .mutate(|config| {
                let saved = aiden_json::json!([
                    {"id": "full", "name": "Full", "permission": "full", "createdAt": 1, "updatedAt": 1},
                    {"id": "none", "name": "None", "permission": "none", "createdAt": 1, "updatedAt": 1},
                    {"id": "ask", "name": "Ask", "permission": "ask", "createdAt": 1, "updatedAt": 1},
                ]);
                config.as_object_mut().expect("config").insert("workspaces", saved);
                Ok(())
            })
            .expect("save workspaces");
        let local = app.services.stores.local.load_shared().expect("config");
        let permissions = crate::app::saved_workspace_permissions(Some(&local));
        for id in ["full", "none", "ask", "missing"] {
            let saved = permissions.get(id).copied().flatten().unwrap_or("ask");
            assert_eq!(saved, app.workspace_permission_for(id), "{id}");
        }
    }
}

//! Missing workspace/worktree folder notice (`WorkspaceFolderMissingNotice`), Continue in a new
//! chat, Restore worktree, and draft New-worktree selection in the composer workspace bar.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aiden_chats::NewChat;
use aiden_feature_composer::WorkspaceEntry;
use aiden_git::executable::{ExecPlatform, GitExecutableResolver};
use aiden_git::service::{GitService, GitServiceOptions};
use aiden_git::worktrees::{auto_worktree_branch_name, unique_branch_name, worktree_branch_slug};
use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_shell_core::route::Route;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, MenuState, menu};
use aiden_ui::{Pal, Type};
use rune::{El, Key, Tx, col, el, row, text};

use crate::app::App;
use crate::hosts::kit;

/// Short send refusal when a workspace folder is missing (`WORKSPACE_FOLDER_MISSING_SEND_REFUSAL`).
pub const WORKSPACE_FOLDER_MISSING_SEND_REFUSAL: &str =
    "This chat's workspace folder is missing. Put it back, then send again.";

/// Short send refusal when a managed worktree folder is missing (`MANAGED_WORKTREE_MISSING_SEND_REFUSAL`).
pub const MANAGED_WORKTREE_MISSING_SEND_REFUSAL: &str =
    "This chat's worktree folder is missing. Restore it, or start a new chat in the main checkout.";

/// Key of the missing-folder notice callout above the composer.
pub const MISSING_FOLDER_NOTICE_KEY: &str = "workspace-folder-missing-notice";
/// Key of the "Continue in a new chat" trigger button.
pub const CONTINUE_IN_NEW_CHAT_KEY: &str = "continue-in-new-chat";
/// Key of the draft worktree hint (`[data-draft-worktree-hint]`).
pub const DRAFT_WORKTREE_HINT_KEY: &str = "draft-worktree-hint";
/// Key of the composer branch button in `"Composer workspace bar"`.
pub const COMPOSER_BRANCH_BUTTON_KEY: &str = "composer-branch-button";

/// Options for a missing Aiden-managed worktree (`MissingWorktreeOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingWorktreeOptions {
    pub branch: String,
    pub restorable: bool,
    pub repository_path: PathBuf,
    pub worktree_path: PathBuf,
    pub main_workspace_id: Option<String>,
    pub main_workspace_name: Option<String>,
}

/// Active missing-folder notice state for the currently open chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingWorkspaceFolder {
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub folder: String,
    pub worktree: Option<MissingWorktreeOptions>,
}

/// One destination choice in the "Continue in a new chat" menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinueInChoice {
    pub workspace_id: String,
    pub name: String,
    pub no_workspace: bool,
}

/// Desktop state for missing workspace/worktree notices and draft worktree selection.
#[derive(Default)]
pub struct WorkspaceFolderState {
    pub missing: Option<MissingWorkspaceFolder>,
    pub continue_menu: Option<MenuState>,
    /// Draft-only: whether the next first message creates a new git worktree.
    pub draft_worktree_mode: bool,
    /// Whether the composer branch / "Work in" popover is open.
    pub branch_menu_open: bool,
    /// Cached `(workspace_id, current_branch)` for the composer workspace bar.
    pub cached_branch: Option<(String, Option<String>)>,
}

/// `workspaceFolderCheckApplies` (`workspace-folder-presence.ts`).
pub fn workspace_folder_check_applies(record: &Value) -> bool {
    let folder = record.get("folderPath").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let no_workspace = record.get("noWorkspace").and_then(Value::as_bool) == Some(true);
    let permission_none = record.get("permission").and_then(Value::as_str) == Some("none");
    folder && !no_workspace && !permission_none
}

/// `workspaceFolderMissingMessage` (`workspace-folder-presence.ts`).
pub fn workspace_folder_missing_message(name: &str, folder: Option<&str>) -> String {
    let where_part = match folder.filter(|s| !s.is_empty()) {
        Some(f) => format!(": {f}"),
        None => String::new(),
    };
    format!(
        "The folder for “{name}” is missing{where_part}. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, or start the chat in another workspace."
    )
}

/// `managedWorktreeMissingMessage` (`workspace-folder-presence.ts`).
pub fn managed_worktree_missing_message(name: &str, folder: Option<&str>, options: &MissingWorktreeOptions) -> String {
    let where_part = match folder.filter(|s| !s.is_empty()) {
        Some(f) => format!(": {f}"),
        None => String::new(),
    };
    let elsewhere = if options.main_workspace_id.is_some() {
        "start a new chat in the main checkout"
    } else {
        "start the chat in another workspace"
    };
    if !options.restorable {
        let mut chars = elsewhere.chars();
        let cap = match chars.next() {
            Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
            None => String::new(),
        };
        return format!(
            "The worktree folder for “{name}” is missing{where_part}, and Aiden can't restore it from its branch {}. {cap}.",
            options.branch
        );
    }
    format!(
        "The worktree folder for “{name}” is missing{where_part}. If it was moved or is in the Trash, put it back to keep uncommitted changes, then check again. Or restore it from its branch {}, or {elsewhere}.",
        options.branch
    )
}

/// `continueInWorkspaceChoices` (`new-chat-workspaces.ts`).
pub fn continue_in_workspace_choices(
    workspaces: &[WorkspaceEntry],
    current_workspace_id: &str,
    preferred_workspace_id: Option<&str>,
) -> Vec<ContinueInChoice> {
    let home = crate::workspaces::no_workspace_home(workspaces);
    let mut named: Vec<&WorkspaceEntry> = workspaces
        .iter()
        .filter(|w| w.id != current_workspace_id && w.id != "assistant" && !w.managed_worktree && !w.no_workspace)
        .collect();
    named.sort_by(|a, b| {
        let a_pref = preferred_workspace_id == Some(a.id.as_str());
        let b_pref = preferred_workspace_id == Some(b.id.as_str());
        b_pref.cmp(&a_pref).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let mut out = Vec::new();
    if let Some(home) = home
        && home.id != current_workspace_id
    {
        out.push(ContinueInChoice {
            workspace_id: home.id.clone(),
            name: crate::workspaces::NO_WORKSPACE_NAME.to_owned(),
            no_workspace: true,
        });
    }
    for w in named {
        out.push(ContinueInChoice { workspace_id: w.id.clone(), name: w.name.clone(), no_workspace: false });
    }
    out
}

/// Looks up a workspace record JSON value from the local config store.
pub fn workspace_record_value(s: &App, id: &str) -> Option<Value> {
    let local = s.services.stores.local.load().ok()?;
    local.get("workspaces")?.as_array()?.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)).cloned()
}

/// Builds a [`GitService`] from the desktop app's launch environment.
pub fn git_service(s: &App) -> GitService {
    let platform = match s.env.platform {
        aiden_core::Platform::MacOs => ExecPlatform::Darwin,
        aiden_core::Platform::Linux => ExecPlatform::Linux,
        aiden_core::Platform::Other => ExecPlatform::Windows,
    };
    let env = aiden_core::EnvSnapshot::from_pairs(s.env.child_env.iter().cloned());
    let clock = Arc::clone(&s.env.clock);
    GitService::new(GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env,
        platform,
        clock: Arc::clone(&clock),
        resolver: Arc::new(GitExecutableResolver::system(clock)),
    })
}

fn display_folder(folder: &str, home: &Path) -> String {
    let home_str = home.to_string_lossy();
    if !home_str.is_empty()
        && let Some(rest) = folder.strip_prefix(home_str.as_ref())
    {
        return format!("~{rest}");
    }
    folder.to_owned()
}

fn find_main_workspace_for_repo(s: &App, repo_path: &Path) -> Option<(String, String)> {
    let canonical_repo = std::fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    s.workspaces.iter().find_map(|w| {
        if w.managed_worktree || w.no_workspace {
            return None;
        }
        let folder = w.folder_path.as_deref()?;
        let p = Path::new(folder);
        let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        (c == canonical_repo).then(|| (w.id.clone(), w.name.clone()))
    })
}

/// Checks whether `workspace_id`'s folder is missing on disk. Returns `Some` only when the check
/// applies and the folder is absent (`NotFound` / `NotADirectory` / not a dir).
pub fn check_missing_workspace_folder(s: &App, chat_id: &str, workspace_id: &str) -> Option<MissingWorkspaceFolder> {
    let record = workspace_record_value(s, workspace_id)?;
    if !workspace_folder_check_applies(&record) {
        return None;
    }
    let folder = record.get("folderPath").and_then(Value::as_str)?;
    let path = Path::new(folder);
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => return None,
        Ok(_) => {}
        Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
        Err(_) => return None,
    }
    let workspace_name = record.get("name").and_then(Value::as_str).unwrap_or("Workspace").to_owned();
    let worktree = record.get("managedWorktree").and_then(Value::as_object).and_then(|mw| {
        let branch = mw.get("branch").and_then(Value::as_str)?.to_owned();
        let repository_path = PathBuf::from(mw.get("repositoryPath").and_then(Value::as_str)?);
        let worktree_path = PathBuf::from(mw.get("worktreePath").and_then(Value::as_str).unwrap_or(folder));
        let git = git_service(s);
        let restorable = inside_managed_worktree_root(s, &worktree_path)
            && git.worktree_restorable(&repository_path, &worktree_path, &branch);
        let (main_workspace_id, main_workspace_name) = match find_main_workspace_for_repo(s, &repository_path) {
            Some((id, name)) => (Some(id), Some(name)),
            None => (None, None),
        };
        Some(MissingWorktreeOptions {
            branch,
            restorable,
            repository_path,
            worktree_path,
            main_workspace_id,
            main_workspace_name,
        })
    });
    Some(MissingWorkspaceFolder {
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_name,
        folder: display_folder(folder, &s.paths.home),
        worktree,
    })
}

/// Refreshes the missing-folder notice for the currently open chat (if any).
pub fn refresh_for_open_chat(s: &mut App) {
    let Some(chat_id) = s.open_chat_id().map(str::to_owned) else {
        s.workspace_folder.missing = None;
        s.workspace_folder.continue_menu = None;
        return;
    };
    let Some(ws_id) = crate::workspaces::chat_workspace_id(s, &chat_id) else {
        s.workspace_folder.missing = None;
        s.workspace_folder.continue_menu = None;
        return;
    };
    s.workspace_folder.missing = check_missing_workspace_folder(s, &chat_id, &ws_id);
    if s.workspace_folder.missing.is_none() {
        s.workspace_folder.continue_menu = None;
    }
}

/// Returns the missing-folder refusal error (and sets the notice) if the target workspace folder
/// is missing on disk.
pub fn check_before_send(s: &mut App, chat_id: &str, workspace_id: Option<&str>) -> Result<(), String> {
    let Some(ws_id) = workspace_id else {
        return Ok(());
    };
    if let Some(missing) = check_missing_workspace_folder(s, chat_id, ws_id) {
        let refusal = if missing.worktree.is_some() {
            MANAGED_WORKTREE_MISSING_SEND_REFUSAL
        } else {
            WORKSPACE_FOLDER_MISSING_SEND_REFUSAL
        };
        s.workspace_folder.missing = Some(missing);
        s.sync();
        return Err(refusal.to_owned());
    }
    if s.workspace_folder.missing.as_ref().is_some_and(|m| m.chat_id == chat_id) {
        s.workspace_folder.missing = None;
        s.workspace_folder.continue_menu = None;
    }
    Ok(())
}

/// "Check again" button action.
pub fn check_again(s: &mut App) {
    refresh_for_open_chat(s);
    s.sync();
}

/// "Continue in a new chat" menu item action: forks the current chat's messages into
/// `dest_workspace_id` and carries over the unsent composer draft + attachments.
pub fn continue_in_new_chat(s: &mut App, dest_workspace_id: &str, tx: &mut Tx) {
    s.workspace_folder.continue_menu = None;
    let Some(source_chat_id) = s.open_chat_id().map(str::to_owned) else {
        return;
    };
    // Preserve unsent draft text and attachments.
    let unsent_text = s.composer.edit.text.clone();
    let unsent_attachments = s.composer.attachments.clone();

    let source_doc = match s.services.chats.get(&source_chat_id) {
        Ok(Some(doc)) => doc,
        Ok(None) => {
            s.toast_error_now("Couldn't continue in a new chat.", Some("The original chat was not found."));
            return;
        }
        Err(err) => {
            s.toast_error_now("Couldn't continue in a new chat.", Some(&err.to_string()));
            return;
        }
    };
    let title = source_doc.get("title").and_then(Value::as_str).map(str::to_owned);
    let provider_id = source_doc.get("providerId").and_then(Value::as_str).map(str::to_owned);
    let model = source_doc.get("model").and_then(Value::as_str).map(str::to_owned);
    let messages = source_doc.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();

    // Allocate a fresh private folder if continuing in No workspace.
    let target_workspace_id = if s.workspaces.iter().any(|w| w.id == dest_workspace_id && w.no_workspace) {
        match crate::workspaces::create_no_workspace(s) {
            Ok(created) => {
                s.reload_workspaces();
                created.get("id").and_then(Value::as_str).unwrap_or(dest_workspace_id).to_owned()
            }
            Err(err) => {
                s.toast_error_now("Couldn't continue in a new chat.", Some(&err));
                return;
            }
        }
    } else {
        dest_workspace_id.to_owned()
    };

    let created = match s.services.chats.create(NewChat {
        workspace_id: Some(target_workspace_id.clone()),
        title,
        provider_id: provider_id.clone(),
        model: model.clone(),
        ..NewChat::default()
    }) {
        Ok(meta) => meta,
        Err(err) => {
            s.toast_error_now("Couldn't continue in a new chat.", Some(&err.to_string()));
            return;
        }
    };
    let Some(new_chat_id) = created.get("id").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    for msg in &messages {
        if let Err(err) = s.services.chats.append_message(
            &new_chat_id,
            msg,
            aiden_chats::AppendMeta {
                provider_id: provider_id.clone(),
                model: model.clone(),
                auto_title: false,
                ..aiden_chats::AppendMeta::default()
            },
        ) {
            s.toast_error_now("Couldn't continue in a new chat.", Some(&err.to_string()));
            return;
        }
    }

    s.workspace_folder.missing = None;
    s.reload_chats();
    s.navigate(Route::Chat { chat_id: new_chat_id });
    // Carry over the unsent message and its attachments to the new chat's composer.
    s.composer.edit = rune::TextEdit::new(&unsent_text);
    s.composer.attachments = unsent_attachments;
    s.sync();
    tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
}

/// "New chat in main checkout" button action: opens a fresh draft in `main_workspace_id` with
/// the unsent message, running in the main checkout (not a new worktree).
pub fn new_chat_in_main_checkout(s: &mut App, main_workspace_id: &str, tx: &mut Tx) {
    let unsent_text = s.composer.edit.text.clone();
    let unsent_attachments = s.composer.attachments.clone();
    s.workspace_folder.missing = None;
    s.workspace_folder.continue_menu = None;
    s.workspace_folder.draft_worktree_mode = false;
    s.workspace_folder.branch_menu_open = false;
    s.new_chat(Some(main_workspace_id));
    s.composer.edit = rune::TextEdit::new(&unsent_text);
    s.composer.attachments = unsent_attachments;
    s.sync();
    tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
}

/// Aiden only restores checkouts it placed itself: under `<userData>/worktrees`, never a path
/// a config file names elsewhere (`restoreManagedWorktree`'s managed-root check).
fn inside_managed_worktree_root(s: &App, worktree_path: &Path) -> bool {
    let root = s.paths.user_data.join("worktrees");
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let Some(parent) = worktree_path.parent() else { return false };
    let parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    let Some(name) = worktree_path.file_name() else { return false };
    let target = parent.join(name);
    worktree_path.components().all(|c| !matches!(c, std::path::Component::ParentDir))
        && target.strip_prefix(&root).is_ok_and(|rest| !rest.as_os_str().is_empty())
}

/// "Restore worktree" button action.
pub fn restore_worktree(s: &mut App) {
    let Some(missing) = s.workspace_folder.missing.clone() else {
        return;
    };
    let Some(wt) = missing.worktree else {
        return;
    };
    if !inside_managed_worktree_root(s, &wt.worktree_path) {
        s.toast_error_now("The worktree must be restored inside Aiden's worktree folder.", None);
        return;
    }
    let git = git_service(s);
    match git.restore_worktree(&wt.repository_path, &wt.worktree_path, &wt.branch) {
        Ok(()) => {
            s.workspace_folder.missing = None;
            s.workspace_folder.continue_menu = None;
            s.sync();
        }
        Err(err) => {
            s.toast_error_now(&err.message, None);
            // Follow the disk: if the folder came back in the meantime, clear the notice.
            refresh_for_open_chat(s);
            s.sync();
        }
    }
}

/// Creates a managed worktree on the first send of a draft that chose "New worktree".
/// Returns `Ok(Some(new_workspace_id))` when a worktree was created, `Ok(None)` otherwise.
pub fn maybe_create_worktree_for_draft_send(s: &mut App, first_message: &str) -> Result<Option<String>, String> {
    if s.open_chat_id().is_some() || !s.workspace_folder.draft_worktree_mode {
        return Ok(None);
    }
    let Some(source_ws_id) = s.composer_snap.active_workspace_id.clone() else {
        return Ok(None);
    };
    let Some(source_record) = workspace_record_value(s, &source_ws_id) else {
        return Ok(None);
    };
    let Some(source_folder) = source_record.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let repo_path = Path::new(source_folder);
    let git = git_service(s);
    let branches = git.branches(repo_path, None).map_err(|e| e.message)?;
    let start_point =
        branches.current.clone().or_else(|| branches.info.default_branch.clone()).unwrap_or_else(|| "HEAD".to_owned());
    let desired = auto_worktree_branch_name(first_message);
    let branch = unique_branch_name(&desired, &branches.branches, 100)
        .ok_or_else(|| "Could not pick a unique branch name for the new worktree.".to_owned())?;
    let dir_slug = worktree_branch_slug(first_message, 40);
    let wt_root = s.paths.user_data.join("worktrees").join(&source_ws_id);
    let mut wt_path = wt_root.join(&dir_slug);
    let mut suffix = 2u32;
    while wt_path.exists() {
        wt_path = wt_root.join(format!("{dir_slug}-{suffix}"));
        suffix += 1;
    }
    let created = git.create_worktree(repo_path, &wt_path, &branch, &start_point).map_err(|e| e.message)?;
    let source_name = source_record.get("name").and_then(Value::as_str).unwrap_or("Workspace");
    let base =
        Path::new(source_folder).file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()).unwrap_or(source_name);
    let wt_name: String = format!("{base} · {}", created.branch).chars().take(120).collect();
    let permission = source_record.get("permission").and_then(Value::as_str).unwrap_or("ask").to_owned();
    let new_ws_id = s.env.ids.uuid();
    let now = s.now() as f64;
    let wt_folder_str = created.worktree_path.to_string_lossy().into_owned();
    let repo_str = created.repository_path.to_string_lossy().into_owned();

    let mut managed = Object::new();
    managed.insert("repositoryPath", Value::from(repo_str.as_str()));
    managed.insert("worktreePath", Value::from(wt_folder_str.as_str()));
    managed.insert("branch", Value::from(created.branch.as_str()));
    managed.insert("createdFromHead", Value::from(created.created_from_head.as_str()));

    let mut ws_obj = Object::new();
    ws_obj.insert("id", Value::from(new_ws_id.as_str()));
    ws_obj.insert("name", Value::from(wt_name.as_str()));
    ws_obj.insert("folderPath", Value::from(wt_folder_str.as_str()));
    ws_obj.insert("permission", Value::from(permission.as_str()));
    ws_obj.insert("createdAt", Value::Number(now));
    ws_obj.insert("updatedAt", Value::Number(now));
    ws_obj.insert("managedWorktree", Value::Object(managed));

    s.services
        .stores
        .local
        .mutate(|config| {
            let mut list = config.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
            list.push(Value::Object(ws_obj.clone()));
            if let Some(obj) = config.as_object_mut() {
                obj.insert("workspaces", Value::Array(list));
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;

    s.workspace_folder.draft_worktree_mode = false;
    s.workspace_folder.branch_menu_open = false;
    s.reload_workspaces();
    s.composer_snap.active_workspace_id = Some(new_ws_id.clone());
    Ok(Some(new_ws_id))
}

/// Refreshes the cached git branch for the active draft workspace (when it changed).
pub fn refresh_composer_branch(s: &mut App) {
    if s.open_chat_id().is_some() {
        return;
    }
    let Some(ws_id) = s.composer_snap.active_workspace_id.clone() else {
        s.workspace_folder.cached_branch = None;
        return;
    };
    if s.workspace_folder.cached_branch.as_ref().is_some_and(|(id, _)| id == &ws_id) {
        return;
    }
    let branch = workspace_record_value(s, &ws_id).and_then(|r| {
        if r.get("noWorkspace").and_then(Value::as_bool) == Some(true) || r.get("managedWorktree").is_some() {
            return None;
        }
        let folder = r.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty())?;
        let path = Path::new(folder);
        if !path.is_dir() {
            return None;
        }
        let info = git_service(s).info(path, None).ok()?;
        info.is_repo.then_some(info.branch).flatten()
    });
    s.workspace_folder.cached_branch = Some((ws_id, branch));
}

/// Renders the missing workspace/worktree folder callout above the composer.
pub fn missing_folder_notice(s: &App) -> Option<El> {
    let missing = s.workspace_folder.missing.as_ref()?;
    let (p, t, m) = kit(s);
    let is_worktree = missing.worktree.is_some();
    let aria_label = if is_worktree { "Worktree folder missing" } else { "Workspace folder missing" };
    let message = match &missing.worktree {
        Some(wt) => managed_worktree_missing_message(&missing.workspace_name, None, wt),
        None => workspace_folder_missing_message(&missing.workspace_name, Some(&missing.folder)),
    };
    let can_restore = missing.worktree.as_ref().is_some_and(|wt| wt.restorable);
    let main_ws_id = missing.worktree.as_ref().and_then(|wt| wt.main_workspace_id.clone());
    let can_start_in_main = main_ws_id.is_some();
    let choices = continue_in_workspace_choices(&s.workspaces, &missing.workspace_id, main_ws_id.as_deref());
    let can_continue = !choices.is_empty();
    let accent_taken = can_restore || can_start_in_main;

    let mut actions = row().w_full().justify_end().items_center().gap(6.0).child(
        Button::new("missing-folder-check-again", "Check again")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(m.reduced)
            .on_press(|s: &mut App, _| check_again(s))
            .build(&p, &t),
    );

    if can_continue {
        let mut continue_wrap = el().key("continue-in-new-chat-wrap").child(
            Button::new(CONTINUE_IN_NEW_CHAT_KEY, "Continue in a new chat")
                .variant(if accent_taken { Variant::Transparent } else { Variant::Accent })
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(|s: &mut App, _| {
                    if s.workspace_folder.continue_menu.is_some() {
                        s.workspace_folder.continue_menu = None;
                    } else {
                        s.workspace_folder.continue_menu = Some(MenuState::default());
                    }
                })
                .build(&p, &t),
        );
        if let Some(menu_state) = &s.workspace_folder.continue_menu {
            let mut entries = Vec::new();
            entries.push(MenuEntry::Label("Continue in".to_owned()));
            let has_no_ws = choices.iter().any(|c| c.no_workspace);
            let has_named = choices.iter().any(|c| !c.no_workspace);
            for choice in &choices {
                if !choice.no_workspace {
                    continue;
                }
                entries.push(MenuEntry::Item(
                    MenuItem::new(&choice.workspace_id, &choice.name).icon(&lucide::MESSAGE_CIRCLE),
                ));
            }
            if has_no_ws && has_named {
                entries.push(MenuEntry::Separator);
            }
            for choice in &choices {
                if choice.no_workspace {
                    continue;
                }
                entries.push(MenuEntry::Item(MenuItem::new(&choice.workspace_id, &choice.name).icon(&lucide::FOLDER)));
            }
            let handlers = MenuHandlers {
                select: Rc::new(|s: &mut App, id: &str, tx: &mut Tx| {
                    continue_in_new_chat(s, id, tx);
                }),
                highlight: Rc::new(|s: &mut App, idx: Option<usize>| {
                    if let Some(ms) = &mut s.workspace_folder.continue_menu {
                        ms.hover(idx);
                    }
                }),
                dismiss: Box::new(|s: &mut App, _| {
                    s.workspace_folder.continue_menu = None;
                }),
            };
            continue_wrap = continue_wrap.child(
                menu(
                    "continue-in-menu",
                    CONTINUE_IN_NEW_CHAT_KEY,
                    &entries,
                    menu_state.highlighted,
                    handlers,
                    &m,
                    &p,
                    &t,
                )
                .label("Continue in")
                .min_w(224.0)
                .anchored(CONTINUE_IN_NEW_CHAT_KEY, rune::Side::Top, rune::Align::End, 6.0)
                .raise(),
            );
        }
        actions = actions.child(continue_wrap);
    }

    if let Some(main_id) = main_ws_id {
        let main_id = Rc::new(main_id);
        actions = actions.child(
            Button::new("missing-folder-new-in-main", "New chat in main checkout")
                .variant(if can_restore { Variant::Transparent } else { Variant::Accent })
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(move |s: &mut App, tx| new_chat_in_main_checkout(s, &main_id, tx))
                .build(&p, &t),
        );
    }

    if can_restore {
        actions = actions.child(
            Button::new("missing-folder-restore-worktree", "Restore worktree")
                .variant(Variant::Accent)
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(|s: &mut App, _| restore_worktree(s))
                .build(&p, &t),
        );
    }

    Some(
        col()
            .key(MISSING_FOLDER_NOTICE_KEY)
            .role("status")
            .label(aria_label)
            .w_full()
            .mb(8.0)
            .radius(RADII.card)
            .fill(p.well)
            .padding(12.0)
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .items_start()
                    .gap(8.0)
                    .child(rune::icon(&lucide::FOLDER_X, 14.0).color(p.text2).a11y_hidden())
                    .child(text(message).font(t.small).color(p.text2).wrap().grow(1.0).min_w(0.0)),
            )
            .child(actions),
    )
}

/// Renders the branch button + "Work in" radiogroup popover + draft worktree hint inside
/// `"Composer workspace bar"` on a draft chat whose workspace is a git repo.
pub fn composer_branch_control(s: &App, p: &Pal, t: &Type) -> Option<El> {
    if s.open_chat_id().is_some() {
        return None;
    }
    let active_ws = s.composer_snap.active_workspace_id.as_deref()?;
    let branch = s
        .workspace_folder
        .cached_branch
        .as_ref()
        .and_then(|(id, b)| (id == active_ws).then_some(b.as_deref()).flatten())?;
    let m = aiden_ui::Motion::new(s.applied.reduce_motion);
    let wt_mode = s.workspace_folder.draft_worktree_mode;

    let mut trigger_wrap = el().key("composer-branch-wrap").child(
        Button::new(COMPOSER_BRANCH_BUTTON_KEY, branch)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(m.reduced)
            .on_press(|s: &mut App, _| {
                s.workspace_folder.branch_menu_open = !s.workspace_folder.branch_menu_open;
            })
            .build(p, t),
    );

    if s.workspace_folder.branch_menu_open {
        let local_radio = el()
            .key("work-in-local")
            .role("radio")
            .label("This checkout")
            .checked(!wt_mode)
            .focusable(true)
            .px(10.0)
            .py(6.0)
            .radius(RADII.control)
            .fill(if !wt_mode { p.list_hover } else { rune::Color::TRANSPARENT })
            .on_press(|s: &mut App| {
                s.workspace_folder.draft_worktree_mode = false;
            })
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(text("This checkout").font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
                    .child(text(branch.to_owned()).font(t.small).color(p.text3).truncate()),
            );

        let wt_radio = el()
            .key("work-in-new-worktree")
            .role("radio")
            .label("New worktree")
            .checked(wt_mode)
            .focusable(true)
            .px(10.0)
            .py(6.0)
            .radius(RADII.control)
            .fill(if wt_mode { p.list_hover } else { rune::Color::TRANSPARENT })
            .on_press(|s: &mut App| {
                s.workspace_folder.draft_worktree_mode = true;
            })
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(text("New worktree").font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
                    .child(text("created on send").font(t.small).color(p.text3).truncate()),
            );

        let popover = col()
            .key("work-in-popover")
            .role("radiogroup")
            .label("Work in")
            .focusable(true)
            .w(240.0)
            .padding(6.0)
            .gap(2.0)
            .radius(RADII.card)
            .fill(p.popover)
            .border(1.0, p.separator)
            .anchored(COMPOSER_BRANCH_BUTTON_KEY, rune::Side::Top, rune::Align::Start, 6.0)
            .raise()
            .on_key(|s: &mut App, ev, _| {
                if ev.key == Key::Escape {
                    s.workspace_folder.branch_menu_open = false;
                    return true;
                }
                false
            })
            .child(text("Work in").font(t.mini).color(p.text3).px(10.0).py(4.0))
            .child(local_radio)
            .child(wt_radio);

        trigger_wrap = trigger_wrap.child(popover);
    }

    let mut strip = row().key("composer-branch-strip").items_center().gap(6.0).child(trigger_wrap);
    if wt_mode {
        strip = strip.child(
            // `draftWorktreeHint(baseRef)`: the worktree starts from the current branch.
            text(format!("A new worktree from {branch} will be created when you send"))
                .key(DRAFT_WORKTREE_HINT_KEY)
                .font(t.mini)
                .color(p.text2),
        );
    }
    Some(strip)
}

/// Closes the branch menu on global Escape if open.
pub fn handle_escape(s: &mut App) -> bool {
    if s.workspace_folder.branch_menu_open {
        s.workspace_folder.branch_menu_open = false;
        return true;
    }
    if s.workspace_folder.continue_menu.is_some() {
        s.workspace_folder.continue_menu = None;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_messages_match_ts_copy() {
        let msg = workspace_folder_missing_message("Aiden E2E workspace", Some("~/repo"));
        assert!(msg.contains("Aiden E2E workspace"));
        assert!(msg.contains("moved, renamed or deleted"));

        let wt = MissingWorktreeOptions {
            branch: "aiden/fix-the-login-bug".to_owned(),
            restorable: true,
            repository_path: PathBuf::from("/tmp/repo"),
            worktree_path: PathBuf::from("/tmp/wt"),
            main_workspace_id: Some("ws-main".to_owned()),
            main_workspace_name: Some("workspace".to_owned()),
        };
        let wt_msg = managed_worktree_missing_message("workspace · aiden/fix-the-login-bug", None, &wt);
        assert!(wt_msg.contains("restore it from its branch aiden/fix-the-login-bug"));
        assert!(wt_msg.contains("start a new chat in the main checkout"));
    }

    #[test]
    fn continue_choices_exclude_current_assistant_and_worktrees() {
        let list = vec![
            WorkspaceEntry {
                id: "default".to_owned(),
                name: "No workspace".to_owned(),
                folder_path: None,
                created_at: 1,
                scratch: false,
                no_workspace: true,
                managed_worktree: false,
            },
            WorkspaceEntry {
                id: "ws-cur".to_owned(),
                name: "Current".to_owned(),
                folder_path: Some("/tmp/a".to_owned()),
                created_at: 2,
                scratch: false,
                no_workspace: false,
                managed_worktree: false,
            },
            WorkspaceEntry {
                id: "ws-wt".to_owned(),
                name: "Worktree".to_owned(),
                folder_path: Some("/tmp/wt".to_owned()),
                created_at: 3,
                scratch: false,
                no_workspace: false,
                managed_worktree: true,
            },
            WorkspaceEntry {
                id: "ws-other".to_owned(),
                name: "Another workspace".to_owned(),
                folder_path: Some("/tmp/b".to_owned()),
                created_at: 4,
                scratch: false,
                no_workspace: false,
                managed_worktree: false,
            },
        ];
        let choices = continue_in_workspace_choices(&list, "ws-cur", None);
        assert_eq!(choices.len(), 2);
        assert!(choices[0].no_workspace);
        assert_eq!(choices[1].workspace_id, "ws-other");
    }
}

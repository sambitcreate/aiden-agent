//! Missing workspace/worktree folder notice (`WorkspaceFolderMissingNotice`), Continue in a new
//! chat, Restore worktree, and draft New-worktree selection in the composer workspace bar.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use aiden_chats::NewChat;
use aiden_feature_composer::WorkspaceEntry;
use aiden_git::executable::{ExecPlatform, GitExecutableResolver};
use aiden_git::service::{GitService, GitServiceOptions};
use aiden_icons::lucide;
use aiden_json::Value;
use aiden_shell_core::route::Route;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, MenuState, menu};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row, text};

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
    /// "Restore worktree" runs (`restoringWorktree`).
    pub restoring: bool,
    pub continue_menu: Option<MenuState>,
    /// Draft-only: whether the next first message creates a new git worktree.
    pub draft_worktree_mode: bool,
    /// Whether the composer branch / "Work in" popover is open.
    pub branch_menu_open: bool,
    /// The menu was opened programmatically (`/worktree`), so Escape returns focus to the
    /// composer rather than the branch trigger.
    pub branch_menu_programmatic: bool,
    /// Cached `(workspace_id, current_branch)` for the composer workspace bar.
    pub cached_branch: Option<(String, Option<String>)>,
}

pub use aiden_remote_server::chats::{checked_workspace_folder, workspace_folder_check_applies};

/// `WorkspaceFolderPresence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFolderPresence {
    /// The folder is on disk.
    Present,
    /// The folder is gone, or something else is in its place.
    Missing,
    /// The check itself could not answer.
    Unknown,
}

/// `workspaceFolderPresence`, from what reading the folder's metadata answered (`is_dir`). Permission
/// or I/O trouble is not proof the folder is gone; the tools report those themselves.
pub fn workspace_folder_presence(is_dir: std::io::Result<bool>) -> WorkspaceFolderPresence {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match is_dir {
        Ok(true) => WorkspaceFolderPresence::Present,
        Ok(false) => WorkspaceFolderPresence::Missing,
        Err(error) if matches!(error.kind(), NotFound | NotADirectory) => WorkspaceFolderPresence::Missing,
        Err(_) => WorkspaceFolderPresence::Unknown,
    }
}

/// Reads whether `folder` is a folder.
pub fn read_is_dir(folder: &str) -> std::io::Result<bool> {
    std::fs::metadata(folder).map(|metadata| metadata.is_dir())
}

/// `workspaceFolderMissing` (`workspace-folder-presence.ts`): the folder is checked and gone.
pub fn workspace_folder_missing(record: &Value) -> bool {
    workspace_folder_missing_with(record, read_is_dir)
}

/// [`workspace_folder_missing`] with its folder read.
pub fn workspace_folder_missing_with(record: &Value, is_dir: impl Fn(&str) -> std::io::Result<bool>) -> bool {
    workspace_folder_check_applies(record)
        && checked_workspace_folder(record)
            .is_some_and(|folder| workspace_folder_presence(is_dir(folder)) == WorkspaceFolderPresence::Missing)
}

/// `workspaceFolderMissingText`: why a turn can't start in this workspace, or `None` when it can
/// (`assertWorkspaceFolderPresent`). Aiden chose a worktree's folder, so its path is left out.
pub fn missing_folder_refusal(record: &Value, home: &Path) -> Option<String> {
    if !workspace_folder_missing(record) {
        return None;
    }
    let name = record.get("name").and_then(Value::as_str).unwrap_or("Workspace");
    if record.get("managedWorktree").is_some() {
        return Some(format!(
            "The worktree folder for “{name}” is missing. Restore it, or start the chat in another workspace."
        ));
    }
    let folder = record.get("folderPath").and_then(Value::as_str).map(|folder| display_folder(folder, home));
    Some(workspace_folder_missing_message(name, folder.as_deref()))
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
    let local = s.services.stores.local.load_shared().ok()?;
    local.get("workspaces")?.as_array()?.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)).cloned()
}

/// The shared service the display reads and mutations use, so the read caches and mutation
/// epochs are one instance per app (TS constructs one `GitService` in `main.ts`).
pub fn shared_git_service(s: &App) -> Arc<GitService> {
    Arc::clone(&s.services.git)
}

/// Builds a [`GitService`] from the desktop app's launch environment.
pub fn git_service_from_env(launch: &crate::app::LaunchEnv) -> GitService {
    let platform = match launch.platform {
        aiden_core::Platform::MacOs => ExecPlatform::Darwin,
        // `ExecPlatform::Linux` covers Linux and other POSIX hosts; Windows is unsupported for v1.0.
        aiden_core::Platform::Linux | aiden_core::Platform::Other => ExecPlatform::Linux,
    };
    let env = launch.program_env();
    let clock = Arc::clone(&launch.clock);
    // NOTE R-git: Electron's defaults remove managed worktrees through the native helper
    // (per-entry manifest, crash resume); `aiden_worktrees::git_remover` is its port.
    aiden_worktrees::git_remover::with_native_remover(GitService::new(GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env,
        platform,
        clock: Arc::clone(&clock),
        resolver: Arc::new(GitExecutableResolver::system(clock)),
    }))
}

/// A fresh service for callers that must own one (tests and isolated helpers).
pub fn git_service(s: &App) -> GitService {
    git_service_from_env(&s.env)
}

/// `displayWorkspaceFolder`: the folder with the home folder shown as `~`.
pub fn display_folder(folder: &str, home: &Path) -> String {
    match Path::new(folder).strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() && rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => folder.to_owned(),
    }
}

/// `MissingWorktreeGit`: what Restore has to know first.
pub trait MissingWorktreeGit {
    /// The branch still exists.
    ///
    /// # Errors
    /// Git can't answer.
    fn branch_exists(&self, repository: &Path, branch: &str) -> Result<bool, String>;
    /// Every worktree's folder and branch.
    ///
    /// # Errors
    /// Git can't answer.
    fn worktrees(&self, repository: &Path) -> Result<Vec<(PathBuf, Option<String>)>, String>;
    /// An Aiden Remove of this worktree has not finished.
    ///
    /// # Errors
    /// The removal's journal can't be read.
    fn deletion_pending(&self, worktree: &Path, git_dir: &Path, token: &str) -> Result<bool, String>;
    /// Whether a folder exists.
    fn folder_exists(&self, folder: &Path) -> bool;
}

impl MissingWorktreeGit for GitService {
    fn branch_exists(&self, repository: &Path, branch: &str) -> Result<bool, String> {
        GitService::branch_exists(self, repository, branch).map_err(|error| error.to_string())
    }
    fn worktrees(&self, repository: &Path) -> Result<Vec<(PathBuf, Option<String>)>, String> {
        let worktrees = self.list_worktrees(repository, None).map_err(|error| error.to_string())?;
        Ok(worktrees.into_iter().map(|entry| (entry.path, entry.branch)).collect())
    }
    fn deletion_pending(&self, worktree: &Path, git_dir: &Path, token: &str) -> Result<bool, String> {
        self.managed_worktree_deletion_pending(worktree, git_dir, token).map_err(|error| error.to_string())
    }
    fn folder_exists(&self, folder: &Path) -> bool {
        folder.is_dir()
    }
}

/// The same folder, however it was spelled (a symlink, or letter case on macOS).
fn same_folder(left: &Path, right: &Path) -> bool {
    left == right
        || std::fs::canonicalize(left).is_ok_and(|left| std::fs::canonicalize(right).is_ok_and(|right| left == right))
}

/// `missingWorktreeOptions`: what the notice for a deleted managed worktree can offer. Restore needs
/// its branch, free of other worktrees, no unfinished removal, and the folder it lived in. A new chat
/// goes to the workspace for the same folder in the main checkout, else the repository root. A Git
/// error only takes Restore away.
pub fn missing_worktree_options(
    record: &Value,
    workspaces: &[Value],
    git: &dyn MissingWorktreeGit,
) -> Option<MissingWorktreeOptions> {
    let managed = record.get("managedWorktree")?;
    let string = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let branch = string(managed, "branch")?;
    let repository_path = PathBuf::from(string(managed, "repositoryPath")?);
    let folder = string(record, "folderPath");
    let worktree_path = PathBuf::from(string(managed, "worktreePath").or_else(|| folder.clone())?);
    let no_access = |record: &Value| record.get("permission").and_then(Value::as_str) == Some("none");
    let restorable = || -> Result<bool, String> {
        let (Some(git_dir), Some(token)) = (string(managed, "worktreeGitDir"), string(managed, "ownershipToken"))
        else {
            return Ok(false);
        };
        Ok(!no_access(record)
            && worktree_path.parent().is_some_and(|parent| git.folder_exists(parent))
            && !git.deletion_pending(&worktree_path, Path::new(&git_dir), &token)?
            && git.branch_exists(&repository_path, &branch)?
            && !git
                .worktrees(&repository_path)?
                .iter()
                .any(|(path, held)| held.as_deref() == Some(branch.as_str()) && *path != worktree_path))
    };
    let restorable = restorable().unwrap_or(false);
    let subpath = folder
        .and_then(|folder| Path::new(&folder).strip_prefix(&worktree_path).ok().map(Path::to_path_buf))
        .unwrap_or_default();
    let eligible = || {
        workspaces.iter().filter(|candidate| {
            candidate.get("managedWorktree").is_none()
                && candidate.get("scratch").and_then(Value::as_bool) != Some(true)
                && !no_access(candidate)
        })
    };
    let nested = if subpath.as_os_str().is_empty() { repository_path.clone() } else { repository_path.join(&subpath) };
    let main = [nested, repository_path.clone()].iter().find_map(|wanted| {
        eligible().find(|candidate| {
            candidate
                .get("folderPath")
                .and_then(Value::as_str)
                .is_some_and(|folder| same_folder(Path::new(folder), wanted))
        })
    });
    Some(MissingWorktreeOptions {
        branch,
        restorable,
        repository_path,
        worktree_path,
        main_workspace_id: main.and_then(|main| string(main, "id")),
        main_workspace_name: main.and_then(|main| string(main, "name")),
    })
}

/// Checks whether `workspace_id`'s folder is missing on disk. Returns `Some` only when the check
/// applies and the folder is absent (`NotFound` / `NotADirectory` / not a dir).
pub fn check_missing_workspace_folder(s: &App, chat_id: &str, workspace_id: &str) -> Option<MissingWorkspaceFolder> {
    let record = workspace_record_value(s, workspace_id)?;
    if !workspace_folder_missing(&record) {
        return None;
    }
    let folder = record.get("folderPath").and_then(Value::as_str)?;
    let workspace_name = record.get("name").and_then(Value::as_str).unwrap_or("Workspace").to_owned();
    let local = s.services.stores.local.load_shared().ok();
    let workspaces =
        local.as_deref().and_then(|doc| doc.get("workspaces")).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let worktree = missing_worktree_options(&record, workspaces, shared_git_service(s).as_ref()).map(|options| {
        let restorable = options.restorable && inside_managed_worktree_root(s, &options.worktree_path);
        MissingWorktreeOptions { restorable, ..options }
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

/// "Change folder…": points the workspace at the folder the person picks; every chat in it follows.
pub fn change_folder(s: &mut App, tx: &mut Tx) {
    let Some(workspace_id) = s.workspace_folder.missing.as_ref().map(|missing| missing.workspace_id.clone()) else {
        return;
    };
    let options = rune::FileDialogOptions {
        title: "Choose this workspace's folder".to_owned(),
        ..rune::FileDialogOptions::default()
    };
    tx.open_folder(options, move |s: &mut App, answer, _| {
        if let Ok(Some(folder)) = answer {
            change_folder_to(s, &workspace_id, &folder);
        }
    });
}

/// `workspaces:changeMissingFolder` with the folder already picked.
pub fn change_folder_to(s: &mut App, workspace_id: &str, folder: &Path) {
    let service = Arc::clone(&s.workspace_changes.service);
    match service.change_missing_folder(workspace_id, &folder.to_string_lossy(), Default::default()) {
        Ok(saved) => {
            s.reload_workspaces();
            let name = saved.get("name").and_then(Value::as_str).unwrap_or("This workspace");
            let message = format!("{name} now uses the folder you chose. You can send again.");
            s.toast_now(aiden_ui::toast::ToastKind::Success, &message, None);
            s.refresh_workspace_git_probe();
        }
        Err(error) => {
            let message = if error.is_empty() { "The folder could not be changed." } else { &error };
            s.toast_error_now(message, None);
        }
    }
    refresh_for_open_chat(s);
    s.sync();
}

/// The unsent message on its way to a new chat. The old chat keeps its own draft, so the new one
/// gets a message box of its own that remembers who wrote the text.
struct UnsentDraft {
    text: String,
    typed: bool,
    attachments: Vec<aiden_protocol::Attachment>,
    chips: aiden_composer_core::draft_store::DraftChips,
    grabbed_elements: Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>,
}

impl UnsentDraft {
    fn of(s: &App) -> Self {
        Self {
            text: s.composer.edit.text.clone(),
            typed: s.composer.is_typed(),
            attachments: s.composer.attachments.clone(),
            chips: s.composer.chips.clone(),
            grabbed_elements: s.composer.grabbed_elements.clone(),
        }
    }

    fn put_in(self, s: &mut App) {
        s.composer.put_back(&self.text, self.typed);
        s.composer.attachments = self.attachments;
        s.composer.chips = self.chips;
        s.composer.grabbed_elements = self.grabbed_elements;
    }
}

/// "Continue in a new chat" menu item action: forks the current chat's messages into
/// `dest_workspace_id` and carries over the unsent message with its files, quotes and comments.
pub fn continue_in_new_chat(s: &mut App, dest_workspace_id: &str, tx: &mut Tx) {
    if s.held_by_open_work() {
        return;
    }
    s.workspace_folder.continue_menu = None;
    let Some(source_chat_id) = s.open_chat_id().map(str::to_owned) else {
        return;
    };
    let unsent = UnsentDraft::of(s);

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
    unsent.put_in(s);
    s.sync();
    tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
}

/// "New chat in main checkout" button action: opens a fresh draft in `main_workspace_id` with
/// the unsent message, running in the main checkout (not a new worktree).
pub fn new_chat_in_main_checkout(s: &mut App, main_workspace_id: &str, tx: &mut Tx) {
    if s.held_by_open_work() {
        return;
    }
    let unsent = UnsentDraft::of(s);
    s.workspace_folder.missing = None;
    s.workspace_folder.continue_menu = None;
    s.workspace_folder.draft_worktree_mode = false;
    s.workspace_folder.branch_menu_open = false;
    s.new_chat(Some(main_workspace_id));
    // It runs in the main checkout, not in another new worktree.
    // TS `openNewChatIn(…, { gitMode: "checkout" })` reports a failure as a toast.
    if let Err(error) = s.set_draft_git_mode(aiden_shell_core::drafts::git_memory::ChatDraftGitMode::Checkout) {
        s.toast_error_now(&error.to_string(), None);
    }
    unsent.put_in(s);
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
    // NOTE R-git-wt: `workspaces:restoreDeletedWorktree` → `restoreDeleted(owner, id)`: the checkout
    // comes back under a fresh ownership token and identity, recorded on the same workspace.
    if s.workspace_folder.restoring {
        return;
    }
    let worktrees = crate::worktree_delete::ManagedWorktrees::of(s);
    let id = missing.workspace_id;
    let started = s.run_apart(
        move || worktrees.restore_deleted(&id).map(|_| id).map_err(|error| error.message),
        |s, restored| {
            s.workspace_folder.restoring = false;
            match restored {
                Ok(id) => {
                    // The notice may be another chat's by now.
                    if s.workspace_folder.missing.as_ref().is_some_and(|missing| missing.workspace_id == id) {
                        s.workspace_folder.missing = None;
                        s.workspace_folder.continue_menu = None;
                    }
                    s.reload_workspaces();
                }
                Err(error) => {
                    s.toast_error_now(&error, None);
                    // Follow the disk: if the folder came back in the meantime, clear the notice.
                    refresh_for_open_chat(s);
                }
            }
            s.sync();
        },
    );
    match started {
        Ok(()) => s.workspace_folder.restoring = true,
        Err(error) => s.toast_error_now(&error, None),
    }
    s.sync();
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
    s.workspace_folder.cached_branch = Some((ws_id, None));
    // NOTE R-worktrees: a New worktree draft reads its branches while the menu is closed too,
    // to resolve its base (`useGitBranches(workspaceId, open || draftNewWorktree)`).
    s.refresh_workspace_git_probe();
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
    let can_change_folder = !is_worktree;
    let accent_taken = can_restore || can_start_in_main || can_change_folder;
    let can_move_chat = crate::attach_workspace::blocked_reason(s, &missing.chat_id).is_none();

    let mut actions = row().w_full().wrap().justify_end().items_center().gap(6.0).child(
        Button::new("missing-folder-check-again", "Check again")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(m.reduced)
            .disabled(s.workspace_folder.restoring)
            .on_press(|s: &mut App, _| check_again(s))
            .build(&p, &t),
    );

    if can_continue {
        let mut continue_wrap = el().key("continue-in-new-chat-wrap").child(
            Button::new(CONTINUE_IN_NEW_CHAT_KEY, "Continue in a new chat")
                .variant(if accent_taken { Variant::Transparent } else { Variant::Accent })
                .size(Size::Small)
                .reduced(m.reduced)
                .disabled(s.workspace_folder.restoring)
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

    if can_move_chat {
        let chat_id = missing.chat_id.clone();
        actions = actions.child(
            Button::new("missing-folder-move-chat", "Move chat…")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ARROW_RIGHT_LEFT)
                .reduced(m.reduced)
                .disabled(s.workspace_folder.restoring)
                .on_press(move |s: &mut App, tx| crate::attach_workspace::open(s, &chat_id, tx))
                .build(&p, &t),
        );
    }

    if can_change_folder {
        actions = actions.child(
            Button::new("missing-folder-change", "Change folder…")
                .variant(Variant::Accent)
                .size(Size::Small)
                .reduced(m.reduced)
                .disabled(s.workspace_folder.restoring)
                .on_press(change_folder)
                .build(&p, &t),
        );
    }

    if let Some(main_id) = main_ws_id {
        let main_id = Rc::new(main_id);
        actions = actions.child(
            Button::new("missing-folder-new-in-main", "New chat in main checkout")
                .variant(if can_restore { Variant::Transparent } else { Variant::Accent })
                .size(Size::Small)
                .reduced(m.reduced)
                .disabled(s.workspace_folder.restoring)
                .on_press(move |s: &mut App, tx| new_chat_in_main_checkout(s, &main_id, tx))
                .build(&p, &t),
        );
    }

    if can_restore {
        let restore_label = if s.workspace_folder.restoring { "Restoring…" } else { "Restore worktree" };
        actions = actions.child(
            Button::new("missing-folder-restore-worktree", restore_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .reduced(m.reduced)
                .disabled(s.workspace_folder.restoring)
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

/// Whether the started-chat composer branch chip (`GitBranchPicker` without `draft`) is currently
/// rendered in the composer workspace bar (`composerContextChips`: `branch = gitRepo && hasFolder
/// && !accessOff`).
pub fn started_chat_branch_chip_shown(s: &App) -> bool {
    if s.open_chat_id().is_none() {
        return false;
    }
    let Some(ws) = s.top_bar_workspace_entry() else {
        return false;
    };
    let has_folder = ws.folder_path.as_deref().is_some_and(|f| !f.is_empty()) && !ws.no_workspace;
    let access_ok = s.workspace_permission_for(&ws.id) != "none";
    let probe = &s.environment_ui.git_probe;
    has_folder && access_ok && probe.is_repo && (probe.detached || probe.branch.is_some())
}

/// The started-chat composer branch chip (`GitBranchPicker` compact trigger without `draft`,
/// `renderer/components/git-branch-picker.tsx:321-360`). Shared by summary mode and full mode.
pub fn started_chat_branch_chip(s: &App, p: &Pal, t: &Type) -> Option<El> {
    if !started_chat_branch_chip_shown(s) {
        return None;
    }
    let ws = s.top_bar_workspace_entry()?;
    let probe = &s.environment_ui.git_probe;
    let current = if probe.detached { "Detached HEAD" } else { probe.branch.as_deref()? };
    let chip =
        crate::worktree_send::branch_chip_state(current, probe.changed_files as u64, None, None, ws.managed_worktree);
    let m = aiden_ui::Motion::new(s.applied.reduce_motion);
    let summary = probe.current_summary();
    let title = match &summary {
        Some(summary) => format!("{current} \u{b7} {summary}"),
        None => current.to_owned(),
    };
    let label_el = text(chip.label.clone()).font(t.small).color(p.text3).nowrap().truncate().min_w(0.0).shrink();
    let content = if chip.changes > 0 {
        row().items_center().gap(6.0).min_w(0.0).shrink().child(label_el).child(
            aiden_ui::components::text::badge(
                chip.changes.to_string(),
                aiden_ui::components::text::BadgeColor::Warning,
                true,
                p,
                t,
            )
            .a11y_hidden(),
        )
    } else {
        label_el
    };
    let mut trigger = Button::new(COMPOSER_BRANCH_BUTTON_KEY, chip.label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(m.reduced)
        .icon(if chip.kind == "worktree" { &lucide::FOLDER_GIT_2 } else { &lucide::GIT_BRANCH })
        .content(content)
        .tint(p.text3)
        .gap(6.0)
        .padding(8.0)
        .disabled(s.composer_snap.is_generating || s.environment_ui.git_busy)
        .on_press(|s: &mut App, tx| {
            if s.composer_snap.is_generating || s.environment_ui.git_busy {
                return;
            }
            if s.environment_ui.branch_picker_open
                && s.environment_ui.branch_picker_from_composer
                && !s.environment_ui.branch_picker_programmatic
            {
                s.close_branch_picker(tx);
                return;
            }
            s.refresh_workspace_git_probe();
            s.refresh_branch_worktrees();
            s.environment_ui.branch_picker_open = true;
            s.environment_ui.create_branch_open = false;
            s.environment_ui.create_worktree_open = false;
            s.environment_ui.branch_picker_programmatic = false;
            s.environment_ui.branch_picker_from_composer = true;
            s.environment_ui.create_name_focused = false;
            s.environment_ui.branch_search = rune::TextEdit::new("");
            tx.focus(crate::environment_ui::BRANCH_SEARCH_KEY, false);
        });
    if let Some(aria) = chip.aria_label {
        trigger = trigger.aria_label(aria);
    }
    Some(aiden_feature_composer::return_strip_focus::<App>(
        trigger
            .build(p, t)
            .max_w(crate::worktree_send::CHIP_MAX_W)
            .min_w(0.0)
            .grow(1.0)
            .shrink()
            .help(title)
            .expanded(
                s.environment_ui.branch_picker_open
                    && s.environment_ui.branch_picker_from_composer
                    && !s.environment_ui.branch_picker_programmatic,
            )
            .has_popup(rune::HasPopup::Menu),
        started_chat_branch_chip_shown,
    ))
}

/// The composer workspace bar's branch chip and its menu on a draft (`GitBranchPicker` with
/// `draft`; see [`crate::worktree_send`]), or the started-chat branch chip when the context bar
/// is in full mode (`autoHide: false`).
pub fn composer_branch_control(s: &App, p: &Pal, t: &Type) -> Option<El> {
    if s.open_chat_id().is_some() {
        let chip = started_chat_branch_chip(s, p, t)?;
        return Some(
            row().key("composer-branch-strip").items_center().gap(6.0).min_w(0.0).grow(1.0).shrink().child(chip),
        );
    }
    let active_ws = s.composer_snap.active_workspace_id.as_deref()?;
    let branch = s
        .workspace_folder
        .cached_branch
        .as_ref()
        .and_then(|(id, b)| (id == active_ws).then_some(b.as_deref()).flatten())?;
    let managed = s.workspaces.iter().any(|w| w.id == active_ws && w.managed_worktree);
    Some(
        // NOTE S-final3: the strip shrinks (`min-w-0`) so the branch chip's 14rem cap and
        // truncation hold inside the composer workspace bar.
        row()
            .key("composer-branch-strip")
            .items_center()
            .gap(6.0)
            .min_w(0.0)
            .grow(1.0)
            .shrink()
            .child(crate::worktree_send::composer_branch_control(s, branch, managed, p, t)),
    )
}

/// Closes the branch menu on global Escape if open, returning focus to where it came from
/// (`GitBranchPicker`'s `onCloseAutoFocus`): the composer for a programmatic `/worktree` open,
/// else the branch trigger.
pub fn handle_escape(s: &mut App, tx: &mut rune::Tx) -> bool {
    if s.workspace_folder.branch_menu_open {
        s.workspace_folder.branch_menu_open = false;
        s.worktree_sends.branch_name_edit = None;
        if s.workspace_folder.branch_menu_programmatic {
            s.workspace_folder.branch_menu_programmatic = false;
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        } else {
            tx.focus(COMPOSER_BRANCH_BUTTON_KEY, true);
        }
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
                worktree_branch: None,
            },
            WorkspaceEntry {
                id: "ws-cur".to_owned(),
                name: "Current".to_owned(),
                folder_path: Some("/tmp/a".to_owned()),
                created_at: 2,
                scratch: false,
                no_workspace: false,
                managed_worktree: false,
                worktree_branch: None,
            },
            WorkspaceEntry {
                id: "ws-wt".to_owned(),
                name: "Worktree".to_owned(),
                folder_path: Some("/tmp/wt".to_owned()),
                created_at: 3,
                scratch: false,
                no_workspace: false,
                managed_worktree: true,
                worktree_branch: None,
            },
            WorkspaceEntry {
                id: "ws-other".to_owned(),
                name: "Another workspace".to_owned(),
                folder_path: Some("/tmp/b".to_owned()),
                created_at: 4,
                scratch: false,
                no_workspace: false,
                managed_worktree: false,
                worktree_branch: None,
            },
        ];
        let choices = continue_in_workspace_choices(&list, "ws-cur", None);
        assert_eq!(choices.len(), 2);
        assert!(choices[0].no_workspace);
        assert_eq!(choices[1].workspace_id, "ws-other");
    }
}

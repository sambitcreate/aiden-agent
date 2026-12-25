//! Managed worktrees in the desktop composer (v0.3): the draft's **Work in** choice (This
//! checkout, New worktree created on first send, or an existing managed worktree) with its
//! **Start from** / from-origin / **Branch name** settings (`draft-work-in.tsx`,
//! `git-branch-picker.tsx`), the branch chip (`branchChipState`), the draft hint
//! (`draftWorktreeHint`), and the first send of a New worktree draft
//! (`draft-worktree-send.ts` + `draft-worktree-send-view.tsx`): the message shows at once with the
//! worktree's progress row; a failure waits — even after the person leaves and comes back — for
//! Retry, Use <branch>, Run in this checkout instead, or Cancel.
//!
//! Creation runs off the UI thread through `aiden_worktrees`' first-message coordinator (one
//! idempotent ledger in `<userData>/first-message-worktrees.json`, so a Retry never makes a
//! second worktree) and its workspace application service (ownership token, `.worktreeinclude`
//! provisioning, save/rollback gates). The chat is then saved in the new worktree's workspace by
//! the ordinary first send.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use aiden_config::PortableConfigStores;
use aiden_feature_composer::SubmittedDraft;
use aiden_git::service::{GitBranches, GitService};
use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_protocol::chat::ChatMessage;
use aiden_shell_core::drafts::git_memory::{
    ChatDraftGitMemory, ChatDraftGitMode, DraftWorktreeRepositoryState, resolve_draft_worktree_defaults,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use aiden_worktrees::{
    CreateFromBaseRequest, FirstMessageWorktreeBaseSource, FirstMessageWorktreeDependencies, FirstMessageWorktreeInfo,
    FirstMessageWorktreeRecord, FirstMessageWorktreeRequest, ManagedWorktree, WorktreeApplicationDependencies,
    WorktreeCommitError, WorktreeFromBaseResolved, WorktreeFromBaseResult, WorktreeProvisionerDependencies,
    WorktreeSendDecision, WorktreeSendProgress, WorktreeSendView, create_file_first_message_worktree_ledger,
    create_first_message_worktree_coordinator, worktree_commit_error,
};
use rune::{El, Key, TextEdit, Tx, col, el, row, text};

use crate::app::App;
use crate::hosts::kit;

/// `[data-draft-worktree-send]`: the send view (its state is the element's value).
pub const SEND_VIEW_KEY: &str = "draft-worktree-send";
/// `[data-worktree-send-progress]`: the progress row.
pub const SEND_PROGRESS_KEY: &str = "worktree-send-progress";
/// `[data-worktree-send-failure]`: the failure card.
pub const SEND_FAILURE_KEY: &str = "worktree-send-failure";
/// `[data-branch-name-row]`: the Branch name row in the Work in menu.
pub const BRANCH_NAME_ROW_KEY: &str = "branch-name-row";
/// The Branch name editor.
pub const BRANCH_NAME_INPUT_KEY: &str = "branch-name-input";
/// The composer's first-send status line (`Choose how to continue above.`).
pub const FIRST_SEND_STATUS_KEY: &str = "composer-first-send-status";
/// The Work in menu.
pub const WORK_IN_MENU_KEY: &str = "work-in-menu";
/// The `Work in` radio group.
pub const WORK_IN_GROUP_KEY: &str = "work-in-group";
/// The `Start from` radio group.
pub const START_FROM_GROUP_KEY: &str = "start-from-group";
/// The `Start from origin/<base>` switch.
pub const FROM_ORIGIN_SWITCH_KEY: &str = "start-from-origin";

/// `FIRST_MESSAGE_WORKTREE` ledger file (`first-message-worktree-main.ts`).
const LEDGER_FILE: &str = "first-message-worktrees.json";
/// `DEFAULT_MAX_RECORDS`.
const LEDGER_MAX_RECORDS: usize = 500;
/// `DEFAULT_MAX_AGE_MS`.
const LEDGER_MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// One worker report.
enum WorkerEvent {
    Progress(WorktreeSendProgress),
    Done(Box<Result<FirstMessageWorktreeInfo, WorktreeCommitError>>),
}

/// A draft's running or failed worktree send (`ActiveWorktreeSend`): readable by any view of the
/// draft, so a failure waits for an answer after the person leaves and comes back.
pub struct ActiveSend {
    /// The draft id (the idempotency key).
    pub draft_id: String,
    /// The message, shown at once.
    pub text: String,
    /// Its attachments.
    pub attachments: Vec<aiden_protocol::chat::Attachment>,
    /// The explicitly chosen `$skill`, sent with the message.
    pub skill: Option<aiden_slash::core::SelectedSkillInvocation>,
    /// NOTE O-browser5a: its grabbed browser elements (`grabbedElements`).
    pub grabbed_elements: Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>,
    /// The request being made (a Use <branch> answer rewrites its settings).
    pub request: FirstMessageWorktreeRequest,
    /// What the view shows.
    pub view: WorktreeSendView,
    /// The worker for the attempt in flight.
    rx: Option<Receiver<WorkerEvent>>,
    /// The worktree is ready but its draft is not shown: the chat is saved there when it is.
    ready_workspace: Option<String>,
}

/// The composer's worktree state.
#[derive(Default)]
pub struct WorktreeSendState {
    /// Sends by draft id.
    pub sends: BTreeMap<String, ActiveSend>,
    /// The Branch name row while it is being edited (`BranchNameRow` `editing`).
    pub branch_name_edit: Option<TextEdit>,
    /// The typed name is not a valid Git branch name.
    pub branch_name_invalid: bool,
    /// The last branch read for the draft's workspace (`useGitBranches`).
    pub branches: Option<(String, GitBranches)>,
    /// Every view state a send has shown, in order (`data-draft-worktree-send` as a
    /// `MutationObserver` would record it); tests read it.
    pub observed: Vec<String>,
    /// Every progress row text shown, in order.
    pub observed_progress: Vec<String>,
}

fn status_name(view: &WorktreeSendView) -> &'static str {
    match view {
        WorktreeSendView::Running { .. } => "running",
        WorktreeSendView::Failed { .. } => "failed",
        WorktreeSendView::Checkout { .. } => "checkout",
    }
}

fn request_of(view: &WorktreeSendView) -> &FirstMessageWorktreeRequest {
    match view {
        WorktreeSendView::Running { request, .. }
        | WorktreeSendView::Failed { request, .. }
        | WorktreeSendView::Checkout { request, .. } => request,
    }
}

fn progress_of(view: &WorktreeSendView) -> &WorktreeSendProgress {
    match view {
        WorktreeSendView::Running { progress, .. }
        | WorktreeSendView::Failed { progress, .. }
        | WorktreeSendView::Checkout { progress, .. } => progress,
    }
}

/// `worktreeProgressText(progress, request)` (`draft-git-menu.ts`).
pub fn worktree_progress_text(progress: &WorktreeSendProgress, request: &FirstMessageWorktreeRequest) -> String {
    let from = progress.start_point.clone().unwrap_or_else(|| request.base_ref.clone());
    match progress.phase.as_deref() {
        Some("fetching") => "Fetching origin…".to_owned(),
        Some("creating") => match &progress.branch {
            Some(branch) => format!("Creating worktree {branch} from {from}…"),
            None => format!("Creating worktree from {from}…"),
        },
        Some("ready") => match &progress.branch {
            Some(branch) => format!("Worktree {branch} ready"),
            None => "Worktree ready".to_owned(),
        },
        _ if request.from_origin => "Fetching origin…".to_owned(),
        _ => format!("Creating worktree from {}…", request.base_ref),
    }
}

/// `draftWorktreeHint(baseRef)`.
pub fn draft_worktree_hint(base_ref: Option<&str>) -> String {
    match base_ref {
        Some(base) => format!("A new worktree from {base} will be created when you send"),
        None => "A new worktree will be created when you send".to_owned(),
    }
}

/// `branchChipState` kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChip {
    /// `checkout`, `new-worktree` or `worktree`.
    pub kind: &'static str,
    /// Visible text.
    pub label: String,
    /// Accessible name when the text does not say it all.
    pub aria_label: Option<String>,
    /// Uncommitted changes to badge.
    pub changes: u64,
}

fn changes_phrase(count: u64) -> String {
    format!("{count} uncommitted change{}", if count == 1 { "" } else { "s" })
}

/// `branchChipState(input)` (`draft-git-menu.ts`).
pub fn branch_chip_state(
    branch: &str,
    uncommitted: u64,
    draft_git_mode: Option<ChatDraftGitMode>,
    base_ref: Option<&str>,
    managed_worktree: bool,
) -> BranchChip {
    if draft_git_mode == Some(ChatDraftGitMode::Worktree) {
        return BranchChip {
            kind: "new-worktree",
            label: base_ref.map_or_else(|| "New worktree".to_owned(), |b| format!("New worktree · from {b}")),
            aria_label: Some(
                base_ref
                    .map_or_else(|| "Branch: new worktree".to_owned(), |b| format!("Branch: new worktree from {b}")),
            ),
            changes: 0,
        };
    }
    if managed_worktree {
        let suffix = if uncommitted > 0 { format!(", {}", changes_phrase(uncommitted)) } else { String::new() };
        return BranchChip {
            kind: "worktree",
            label: branch.to_owned(),
            aria_label: Some(format!("{branch}, worktree{suffix}")),
            changes: uncommitted,
        };
    }
    BranchChip {
        kind: "checkout",
        label: branch.to_owned(),
        aria_label: (uncommitted > 0).then(|| format!("{branch}, {}", changes_phrase(uncommitted))),
        changes: uncommitted,
    }
}

// ---------------------------------------------------------------------------------------------
// Draft state
// ---------------------------------------------------------------------------------------------

fn workspace_record(s: &App, id: &str) -> Option<Value> {
    crate::workspace_folder::workspace_record_value(s, id)
}

fn all_workspace_records(s: &App) -> Vec<Value> {
    s.services
        .stores
        .local
        .load()
        .ok()
        .and_then(|local| local.get("workspaces").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

/// The draft's git mode (`checkout` unless it chose New worktree).
pub fn draft_git_mode(s: &App) -> ChatDraftGitMode {
    if s.open_chat_id().is_some() {
        return ChatDraftGitMode::Checkout;
    }
    s.draft_git_mode(&s.draft_id)
}

/// The draft's New worktree base, when known.
pub fn draft_base_ref(s: &App) -> Option<String> {
    s.shell_cores.drafts.get(&s.draft_id).and_then(|d| d.worktree.as_ref()).map(|w| w.base_ref.clone())
}

/// `DraftWorkInOptions` (`draftWorkInOptions`): the repository checkout the choices refer to,
/// the managed worktree the draft runs in, and the repository's managed worktrees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkInOptions {
    /// The source checkout's workspace id and name.
    pub source: Option<(String, String)>,
    /// The managed worktree the draft runs in.
    pub selected_worktree_id: Option<String>,
    /// `(workspace id, branch)`, most recently used first.
    pub worktrees: Vec<(String, String)>,
}

fn inside_repository(folder: &str, repository: &str) -> bool {
    folder == repository || folder.starts_with(&format!("{repository}/"))
}

/// `draftWorkInOptions(workspaces, workspaceId)`.
pub fn draft_work_in_options(records: &[Value], workspace_id: Option<&str>) -> WorkInOptions {
    let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let Some(current) = records.iter().find(|w| str_of(w, "id").as_deref() == workspace_id) else {
        return WorkInOptions::default();
    };
    let Some(folder) = str_of(current, "folderPath") else { return WorkInOptions::default() };
    let managed_repo = current.get("managedWorktree").and_then(|m| str_of(m, "repositoryPath"));
    let source = match &managed_repo {
        Some(repo) => records
            .iter()
            .find(|w| w.get("managedWorktree").is_none() && str_of(w, "folderPath").as_deref() == Some(repo)),
        None => Some(current),
    };
    let mut belongs: Vec<&Value> = records
        .iter()
        .filter(|w| {
            let Some(repo) = w.get("managedWorktree").and_then(|m| str_of(m, "repositoryPath")) else {
                return false;
            };
            if str_of(w, "folderPath").is_none() {
                return false;
            }
            match &managed_repo {
                Some(managed) => &repo == managed,
                None => inside_repository(&folder, &repo),
            }
        })
        .collect();
    let num = |w: &Value, k: &str| w.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    belongs.sort_by(|a, b| {
        num(b, "updatedAt")
            .total_cmp(&num(a, "updatedAt"))
            .then_with(|| num(b, "createdAt").total_cmp(&num(a, "createdAt")))
    });
    WorkInOptions {
        source: source.and_then(|w| Some((str_of(w, "id")?, str_of(w, "name").unwrap_or_default()))),
        selected_worktree_id: managed_repo.is_some().then(|| str_of(current, "id")).flatten(),
        worktrees: belongs
            .into_iter()
            .filter_map(|w| Some((str_of(w, "id")?, w.get("managedWorktree").and_then(|m| str_of(m, "branch"))?)))
            .collect(),
    }
}

fn folder_of(s: &App, workspace_id: &str) -> Option<PathBuf> {
    workspace_record(s, workspace_id)
        .and_then(|r| r.get("folderPath").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from))
}

/// Reads the draft workspace's branches (`useGitBranches`), keeping the last good read.
pub fn refresh_branches(s: &mut App) {
    let Some(ws) = s.composer_snap.active_workspace_id.clone() else { return };
    let Some(folder) = folder_of(s, &ws).filter(|f| f.is_dir()) else {
        s.worktree_sends.branches = None;
        return;
    };
    // NOTE R-git: the one app-wide service (TS's module `gitService`), so branch reads share
    // its display cache and its mutation epochs.
    let git = crate::workspace_folder::shared_git_service(s);
    match git.branches(&folder, None) {
        Ok(branches) if branches.info.is_repo => s.worktree_sends.branches = Some((ws, branches)),
        Ok(_) => s.worktree_sends.branches = None,
        // A failed refresh keeps the known branches (`Refresh failed. Showing known branches.`).
        Err(_) => {}
    }
}

fn branches_for<'a>(s: &'a App, ws: &str) -> Option<&'a GitBranches> {
    s.worktree_sends.branches.as_ref().filter(|(id, _)| id == ws).map(|(_, b)| b)
}

/// `useDraftWorktreeDefaults`: fill a New worktree draft's base from the remembered base, the
/// default branch or the current branch, and replace a base that no longer exists.
pub fn ensure_draft_worktree_defaults(s: &mut App) {
    if draft_git_mode(s) != ChatDraftGitMode::Worktree {
        return;
    }
    let Some(ws) = s.composer_snap.active_workspace_id.clone() else { return };
    let Some(branches) = branches_for(s, &ws).cloned() else { return };
    let draft = s.shell_cores.drafts.get(&s.draft_id).cloned();
    let worktree = draft.as_ref().and_then(|d| d.worktree.clone());
    if let Some(w) = &worktree
        && (branches.branches.contains(&w.base_ref) || branches.remote_branches.contains(&w.base_ref))
    {
        return;
    }
    let memory = ChatDraftGitMemory {
        git_mode: ChatDraftGitMode::Worktree,
        base_ref: None,
        from_origin: worktree.as_ref().map(|w| w.from_origin),
    };
    let repo = DraftWorktreeRepositoryState {
        branches: branches.branches.clone(),
        remote_branches: Some(branches.remote_branches.clone()),
        current: branches.current.clone(),
        default_branch: branches.info.default_branch.clone(),
        has_remote: Some(branches.info.has_remote),
        unborn: branches.info.unborn,
    };
    let Some(defaults) = resolve_draft_worktree_defaults(&memory, &repo) else {
        // Frame 0: the branch list may not have arrived, but cached Git info already names a
        // base (`seedDraftWorktreeFromGitInfo`). A later refresh repairs a base that vanished.
        let info = &branches.info;
        let seed = aiden_shell_core::drafts::git_memory::DraftWorktreeGitInfoSeed {
            is_repo: info.is_repo,
            branch: info.branch.as_deref(),
            detached: info.detached,
            unborn: info.unborn,
            default_branch: info.default_branch.as_deref(),
            has_remote: info.has_remote,
        };
        let Some(seed) = aiden_shell_core::drafts::git_memory::seed_draft_worktree_from_git_info(&memory, Some(&seed))
        else {
            return;
        };
        let id = s.draft_id.clone();
        // A draft that is saving or has no base keeps its settings, as the TS seed's ignored update.
        drop(s.shell_cores.drafts.update_worktree(&id, Some(&seed.base_ref), Some(seed.from_origin), None));
        return;
    };
    let id = s.draft_id.clone();
    // The draft is being sent; its settings are fixed until that settles (TS
    // `useDraftWorktreeDefaults` swallows this one error the same way).
    drop(s.shell_cores.drafts.update_worktree(&id, Some(&defaults.base_ref), Some(defaults.from_origin), None));
}

/// `onSelectNewWorktree`.
pub fn select_new_worktree(s: &mut App) {
    if let Err(error) = s.set_draft_git_mode(ChatDraftGitMode::Worktree) {
        s.toast_error_now(&error.to_string(), None);
        return;
    }
    refresh_branches(s);
    ensure_draft_worktree_defaults(s);
    s.sync();
}

/// `onSelectCheckout`.
pub fn select_checkout(s: &mut App) {
    // A draft in an existing worktree goes back to the repository checkout.
    let options = draft_work_in_options(&all_workspace_records(s), s.composer_snap.active_workspace_id.as_deref());
    if options.selected_worktree_id.is_some()
        && let Some((source, _)) = options.source
    {
        aiden_feature_composer::ComposerHost::select_workspace(s, &source);
    }
    if let Err(error) = s.set_draft_git_mode(ChatDraftGitMode::Checkout) {
        s.toast_error_now(&error.to_string(), None);
    }
    s.sync();
}

/// `onSelectWorktree(workspaceId)`: the draft moves to that managed worktree, as it is now.
pub fn select_worktree(s: &mut App, workspace_id: &str) {
    // An existing worktree is used as it is, never as a base for another (TS reports a failure
    // with "Couldn't move this chat to that worktree.").
    if let Err(error) = s.set_draft_git_mode(ChatDraftGitMode::Checkout) {
        s.toast_error_now(&error.to_string(), None);
    }
    aiden_feature_composer::ComposerHost::select_workspace(s, workspace_id);
    s.workspace_folder.branch_menu_open = false;
    s.sync();
}

/// `onUpdateWorktree(update)`.
pub fn update_worktree(
    s: &mut App,
    base_ref: Option<&str>,
    from_origin: Option<bool>,
    branch_name: Option<Option<&str>>,
) {
    let id = s.draft_id.clone();
    if let Err(error) = s.shell_cores.drafts.update_worktree(&id, base_ref, from_origin, branch_name) {
        s.toast_error_now(&error.to_string(), None);
    }
    s.sync();
}

/// Opens a draft in `workspace_id` with New worktree selected (⌥↵ in New chat in…,
/// `openNewChatIn(workspaceId, { newWorktree: true })`).
pub fn open_new_chat_in_new_worktree(s: &mut App, workspace_id: &str) {
    s.new_chat(Some(workspace_id));
    s.sync_current_draft(Some(workspace_id));
    select_new_worktree(s);
}

// ---------------------------------------------------------------------------------------------
// Send
// ---------------------------------------------------------------------------------------------

/// The draft's send, when it has one.
pub fn active(s: &App) -> Option<&ActiveSend> {
    if s.open_chat_id().is_some() {
        return None;
    }
    s.worktree_sends.sends.get(&s.draft_id.to_ascii_lowercase())
}

fn record_view(s: &mut App, key: &str) {
    let Some(send) = s.worktree_sends.sends.get(key) else { return };
    let status = status_name(&send.view).to_owned();
    if s.worktree_sends.observed.last() != Some(&status) {
        s.worktree_sends.observed.push(status);
    }
    if let WorktreeSendView::Running { request, progress } = &send.view {
        let text = worktree_progress_text(progress, request);
        if s.worktree_sends.observed_progress.last() != Some(&text) {
            s.worktree_sends.observed_progress.push(text);
        }
    }
}

/// What [`draft_worktree_send_blocker`] reads.
#[derive(Debug, Clone, Copy)]
pub struct DraftWorktreeSendState<'a> {
    pub git_mode: ChatDraftGitMode,
    pub sending: bool,
    pub base_ref: Option<&'a str>,
    /// The draft already runs in a managed worktree, used as it is.
    pub in_managed_worktree: bool,
    pub git_loading: bool,
    pub is_repo: bool,
    pub unborn: bool,
    pub access_off: bool,
}

/// `draftWorktreeSendBlocker`: why a New worktree draft can't be sent yet. `None` when sending can
/// go ahead, including in a folder that can't host a worktree.
pub fn draft_worktree_send_blocker(state: &DraftWorktreeSendState<'_>) -> Option<&'static str> {
    if state.git_mode != ChatDraftGitMode::Worktree || state.sending || state.in_managed_worktree {
        return None;
    }
    let can_host = state.is_repo && !state.unborn && !state.access_off;
    (state.git_loading || (can_host && state.base_ref.is_none())).then_some("Reading Git status…")
}

fn send_blocker(s: &App) -> Option<&'static str> {
    let ws = s.composer_snap.active_workspace_id.as_deref()?;
    let branches = branches_for(s, ws)?;
    draft_worktree_send_blocker(&DraftWorktreeSendState {
        git_mode: draft_git_mode(s),
        sending: false,
        base_ref: draft_base_ref(s).as_deref(),
        in_managed_worktree: workspace_record(s, ws).is_some_and(|record| record.get("managedWorktree").is_some()),
        git_loading: false,
        is_repo: branches.info.is_repo,
        unborn: branches.info.unborn,
        access_off: s.workspace_permission_for(ws) == "none",
    })
}

/// Starts a New worktree draft's first send (`startWorktreeFirstSend`). `Ok(false)` when the
/// draft is not in New worktree mode, so the caller sends it as usual.
///
/// # Errors
/// When the draft's worktree settings are not complete yet.
pub fn begin(s: &mut App, draft: &SubmittedDraft) -> Result<bool, String> {
    if s.open_chat_id().is_some() || draft_git_mode(s) != ChatDraftGitMode::Worktree {
        return Ok(false);
    }
    let key = s.draft_id.to_ascii_lowercase();
    if s.worktree_sends.sends.contains_key(&key) {
        return Err("Choose how to continue above.".to_owned());
    }
    if branches_for(s, s.composer_snap.active_workspace_id.as_deref().unwrap_or_default()).is_none() {
        refresh_branches(s);
        ensure_draft_worktree_defaults(s);
    }
    // A folder that can't host a worktree (not a repository, no commits yet, access off) sends
    // in this checkout.
    let Some(ws) = s.composer_snap.active_workspace_id.clone() else { return Ok(false) };
    let can_host = branches_for(s, &ws).is_some_and(|b| b.info.is_repo && !b.info.unborn)
        && s.workspace_permission_for(&ws) != "none";
    if !can_host {
        return Ok(false);
    }
    if let Some(blocker) = send_blocker(s) {
        return Err(blocker.to_owned());
    }
    s.sync_current_draft(None);
    let Some(chat_draft) = s.shell_cores.drafts.get(&s.draft_id).cloned() else { return Ok(false) };
    let request = match aiden_shell_core::drafts::ChatDrafts::worktree_request(&chat_draft) {
        Ok(Some(request)) => request,
        Ok(None) => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    // The draft's worktree settings are renderer-written state: validate them at the boundary
    // exactly as the first-message envelope does (TS `parseChatFirstMessage` →
    // `parseFirstMessageWorktreeRequest`), so a bad base or branch never reaches Git.
    let mut envelope = Object::new();
    envelope.insert("sourceWorkspaceId", request.source_workspace_id.clone().into());
    envelope.insert("baseRef", request.base_ref.clone().into());
    envelope.insert("fromOrigin", request.from_origin.into());
    if let Some(branch_name) = &request.branch_name {
        envelope.insert("branchName", branch_name.clone().into());
    }
    envelope.insert("idempotencyKey", request.idempotency_key.clone().into());
    let request = aiden_worktrees::parse_first_message_worktree_request(&Value::Object(envelope))
        .map_err(|error| error.to_string())?;
    let request = FirstMessageWorktreeRequest {
        source_workspace_id: request.source_workspace_id,
        base_ref: request.base_ref,
        from_origin: request.from_origin,
        branch_name: request.branch_name,
        idempotency_key: request.idempotency_key,
    };
    let view = WorktreeSendView::Running { request: request.clone(), progress: WorktreeSendProgress::default() };
    s.worktree_sends.sends.insert(
        key.clone(),
        ActiveSend {
            draft_id: s.draft_id.clone(),
            text: draft.text.clone(),
            attachments: draft.attachments.clone(),
            skill: draft.skill.clone(),
            grabbed_elements: draft.grabbed_elements.clone(),
            request,
            view,
            rx: None,
            ready_workspace: None,
        },
    );
    s.workspace_folder.branch_menu_open = false;
    record_view(s, &key);
    spawn_attempt(s, &key);
    s.sync();
    Ok(true)
}

fn spawn_attempt(s: &mut App, key: &str) {
    let Some(send) = s.worktree_sends.sends.get(key) else { return };
    let request = send.request.clone();
    let seed = send.text.clone();
    let Some(repository) = folder_of(s, &request.source_workspace_id) else {
        let error = WorktreeCommitError::Failed {
            reason: "Aiden couldn't prepare the new worktree.".to_owned(),
            detail: Some("The workspace folder is unavailable.".to_owned()),
        };
        fail(s, key, error);
        return;
    };
    let (tx, rx) = channel();
    if let Some(send) = s.worktree_sends.sends.get_mut(key) {
        send.rx = Some(rx);
    }
    let worker = Worker {
        stores: Arc::clone(&s.services.stores),
        git: crate::workspace_folder::shared_git_service(s),
        setup: s.services.worktree_setup.clone(),
        user_data: s.paths.user_data.clone(),
        ids: Arc::clone(&s.env.ids),
        clock: Arc::clone(&s.env.clock),
        repository,
        events: tx.clone(),
        source_workspace_id: request.source_workspace_id.clone(),
    };
    std::thread::spawn(move || {
        let result = worker.run(&request, &seed);
        // The receiver is gone only when the send was abandoned (the app is closing).
        drop(tx.send(WorkerEvent::Done(Box::new(result))));
    });
}

fn fail(s: &mut App, key: &str, error: WorktreeCommitError) {
    let Some(send) = s.worktree_sends.sends.get_mut(key) else { return };
    let progress = progress_of(&send.view).clone();
    let (reason, detail, existing) = match error {
        WorktreeCommitError::Failed { reason, detail } => (reason, detail, None),
        WorktreeCommitError::SettingsChanged { reason, worktree } => (reason, None, Some(worktree)),
    };
    send.view = WorktreeSendView::Failed { request: send.request.clone(), progress, reason, detail, existing };
    send.rx = None;
    record_view(s, key);
}

/// Delivers worker events; returns whether anything changed. Wakes the UI while a send runs.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let keys: Vec<String> = s.worktree_sends.sends.keys().cloned().collect();
    let mut changed = false;
    let mut running = false;
    for key in keys {
        let mut events = Vec::new();
        if let Some(rx) = s.worktree_sends.sends.get(&key).and_then(|send| send.rx.as_ref()) {
            running = true;
            while let Ok(event) = rx.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            changed = true;
            match event {
                WorkerEvent::Progress(progress) => {
                    if let Some(send) = s.worktree_sends.sends.get_mut(&key)
                        && let WorktreeSendView::Running { request, .. } = &send.view
                    {
                        send.view = WorktreeSendView::Running { request: request.clone(), progress };
                    }
                    record_view(s, &key);
                }
                WorkerEvent::Done(result) => match *result {
                    Ok(info) => finish_in_worktree(s, &key, &info),
                    Err(error) => fail(s, &key, error),
                },
            }
        }
    }
    // A worktree that became ready while its draft was not shown saves its chat once it is.
    let shown = s.draft_id.to_ascii_lowercase();
    if s.open_chat_id().is_none()
        && let Some(ws) = s.worktree_sends.sends.get(&shown).and_then(|send| send.ready_workspace.clone())
    {
        commit_send(s, &shown, Some(&ws));
        changed = true;
    }
    if running {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    if changed {
        s.sync();
    }
    changed
}

/// `worktreeBaseNote`: a quiet note when From origin had no upstream to fetch.
pub fn worktree_base_note(base_source: FirstMessageWorktreeBaseSource, base_ref: &str) -> Option<String> {
    (base_source == FirstMessageWorktreeBaseSource::NoUpstream)
        .then(|| format!("No upstream for {base_ref}; started from local {base_ref}"))
}

/// The worktree is ready: save the chat in it through the ordinary first send.
fn finish_in_worktree(s: &mut App, key: &str, info: &FirstMessageWorktreeInfo) {
    let Some(send) = s.worktree_sends.sends.get_mut(key) else { return };
    send.rx = None;
    send.view = WorktreeSendView::Running {
        request: send.request.clone(),
        progress: WorktreeSendProgress {
            phase: Some("ready".to_owned()),
            branch: Some(info.branch.clone()),
            start_point: Some(info.start_point.clone()),
        },
    };
    record_view(s, key);
    if let Some(note) = worktree_base_note(info.base_source, &info.base_ref) {
        s.toast_now(crate::app::ToastKind::Info, &note, None);
    }
    s.reload_workspaces();
    let on_this_draft = s.open_chat_id().is_none() && s.draft_id.eq_ignore_ascii_case(key);
    if !on_this_draft {
        // Another view is showing: the send waits as ready until the draft is shown again.
        finish_later(s, key, info.workspace_id.clone());
        return;
    }
    commit_send(s, key, Some(&info.workspace_id));
}

fn finish_later(s: &mut App, key: &str, workspace_id: String) {
    if let Some(send) = s.worktree_sends.sends.get_mut(key) {
        send.ready_workspace = Some(workspace_id);
    }
}

/// Sends the draft's message in `workspace_id` (the new worktree) or, with `None`, in this
/// checkout, then releases the send.
fn commit_send(s: &mut App, key: &str, workspace_id: Option<&str>) {
    let Some(send) = s.worktree_sends.sends.remove(key) else { return };
    if let Some(ws) = workspace_id {
        // TS sends straight into the new worktree's chat; the draft never shows that workspace, so
        // its sidebar group keeps its state (collapsed) instead of the draft-workspace auto-expand.
        let group = crate::workspaces::sidebar_group_id(s, ws);
        let was_expanded = s.shell.expanded.contains(&group);
        aiden_feature_composer::ComposerHost::select_workspace(s, ws);
        if !was_expanded {
            s.shell.expanded.remove(&group);
        }
    }
    let ActiveSend { text, attachments, skill, grabbed_elements, .. } = send;
    if let Err(error) = s.set_draft_git_mode(ChatDraftGitMode::Checkout) {
        // Still in New worktree mode, the send would start another worktree: the text returns to
        // the composer instead.
        s.composer.edit = TextEdit::new(&text);
        s.composer.attachments = attachments;
        s.composer.grabbed_elements = grabbed_elements;
        s.toast_error_now(&error.to_string(), None);
        s.sync();
        return;
    }
    if let Err(error) = s.send_message_with_grabbed(&text, attachments.clone(), skill, &grabbed_elements) {
        // The send failed after the worktree was made: the text returns to the composer.
        s.composer.edit = TextEdit::new(&text);
        s.composer.attachments = attachments;
        s.composer.grabbed_elements = grabbed_elements;
        s.toast_error_now(&error, None);
    }
    // The chat's workspace changed: its Git summary is read for the new folder.
    s.refresh_workspace_git_probe();
    s.sync();
}

/// Answers a failed send (`decide(decision)`); ignored unless it is waiting for one.
pub fn decide(s: &mut App, decision: WorktreeSendDecision, tx: &mut Tx) {
    let key = s.draft_id.to_ascii_lowercase();
    let Some(send) = s.worktree_sends.sends.get_mut(&key) else { return };
    let WorktreeSendView::Failed { request, progress, existing, .. } = send.view.clone() else { return };
    match decision {
        WorktreeSendDecision::Cancel => {
            let Some(send) = s.worktree_sends.sends.remove(&key) else { return };
            s.composer.edit = TextEdit::new(&send.text);
            s.composer.attachments = send.attachments;
            s.composer.grabbed_elements = aiden_feature_composer::grab::merge_failed_send_grabbed_elements(
                &send.grabbed_elements,
                &s.composer.grabbed_elements,
            );
            record_cancel(s);
            s.sync();
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        }
        WorktreeSendDecision::Checkout => {
            send.view = WorktreeSendView::Checkout { request: request.clone(), progress };
            record_view(s, &key);
            let source = request.source_workspace_id.clone();
            commit_send(s, &key, Some(&source));
        }
        WorktreeSendDecision::UseExisting | WorktreeSendDecision::Retry => {
            if decision == WorktreeSendDecision::UseExisting
                && let Some(existing) = existing
            {
                // Resend exactly as the attempt that created it, so the coordinator reuses it.
                send.request.base_ref = existing.base_ref;
                send.request.from_origin = existing.from_origin;
                send.request.branch_name = existing.branch_name;
            }
            send.view =
                WorktreeSendView::Running { request: send.request.clone(), progress: WorktreeSendProgress::default() };
            record_view(s, &key);
            spawn_attempt(s, &key);
            s.sync();
        }
    }
}

fn record_cancel(s: &mut App) {
    if s.worktree_sends.observed.last().map(String::as_str) != Some("none") {
        s.worktree_sends.observed.push("none".to_owned());
    }
}

// ---------------------------------------------------------------------------------------------
// Worker (off the UI thread)
// ---------------------------------------------------------------------------------------------

struct Worker {
    stores: Arc<PortableConfigStores>,
    /// `Services.git`: worktree creation and rollback invalidate the shared display cache.
    git: Arc<GitService>,
    setup: crate::worktree_setup::WorktreeSetup,
    user_data: PathBuf,
    ids: Arc<dyn aiden_core::IdSource>,
    clock: Arc<dyn aiden_core::Clock>,
    repository: PathBuf,
    events: Sender<WorkerEvent>,
    source_workspace_id: String,
}

/// `onProgress(phase, branch, startPoint)`.
type ProgressFn<'a> = dyn FnMut(&str, Option<&str>, Option<&str>) + 'a;

impl Worker {
    #[allow(
        clippy::result_large_err,
        reason = "WorktreeCommitError is aiden-worktrees' commit contract, returned once per send"
    )]
    fn run(
        self,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
    ) -> Result<FirstMessageWorktreeInfo, WorktreeCommitError> {
        let clock = Arc::clone(&self.clock);
        let mut ledger = create_file_first_message_worktree_ledger(
            self.user_data.join(LEDGER_FILE),
            Box::new(move || clock.now_ms()),
            LEDGER_MAX_RECORDS,
            LEDGER_MAX_AGE_MS,
            Box::new(|message, error| eprintln!("aiden: git: {message}: {error}")),
        );
        let events = self.events.clone();
        let mut creator = Creator { worker: self };
        let mut coordinator = create_first_message_worktree_coordinator(&mut creator, &mut ledger);
        let mut on_progress = |progress: aiden_worktrees::FirstMessageWorktreeProgress| {
            // Progress is only shown; a closed receiver means nobody is watching it.
            drop(events.send(WorkerEvent::Progress(WorktreeSendProgress {
                phase: Some(progress.phase),
                branch: progress.branch,
                start_point: progress.start_point,
            })));
        };
        coordinator.ensure(request, seed, &mut on_progress).map_err(|failure| worktree_commit_error(&failure))
    }
}

/// `firstMessageWorktrees.ensure(request, seed, owner)` for a Remote New worktree (TS
/// `aiden-remote-service-main.ts` hands `createAidenRemoteNewWorktrees` the same coordinator the
/// window's first send uses): the same `first-message-worktrees.json` ledger and creator, so a
/// phone's retry adopts the worktree its first attempt made. Runs on the calling thread.
#[allow(clippy::too_many_arguments, reason = "the coordinator's dependencies, one each")]
pub(crate) fn ensure_remote_first_message_worktree(
    stores: Arc<PortableConfigStores>,
    git: Arc<GitService>,
    setup: crate::worktree_setup::WorktreeSetup,
    user_data: PathBuf,
    ids: Arc<dyn aiden_core::IdSource>,
    clock: Arc<dyn aiden_core::Clock>,
    request: &FirstMessageWorktreeRequest,
    seed: &str,
) -> Result<FirstMessageWorktreeInfo, Box<aiden_worktrees::FirstMessageWorktreeFailure>> {
    let repository = stores
        .get_workspace(&request.source_workspace_id)
        .ok()
        .flatten()
        .and_then(|workspace| workspace.get("folderPath").and_then(Value::as_str).map(PathBuf::from))
        .unwrap_or_default();
    let (events, _ignored) = channel();
    let ledger_clock = Arc::clone(&clock);
    let mut ledger = create_file_first_message_worktree_ledger(
        user_data.join(LEDGER_FILE),
        Box::new(move || ledger_clock.now_ms()),
        LEDGER_MAX_RECORDS,
        LEDGER_MAX_AGE_MS,
        Box::new(|message, error| eprintln!("aiden: git: {message}: {error}")),
    );
    let worker = Worker {
        stores,
        git,
        setup,
        user_data,
        ids,
        clock,
        repository,
        events,
        source_workspace_id: request.source_workspace_id.clone(),
    };
    let mut creator = Creator { worker };
    let mut coordinator = create_first_message_worktree_coordinator(&mut creator, &mut ledger);
    coordinator.ensure(request, seed, &mut |_| {}).map_err(Box::new)
}

/// The first-message ledger's record for `key` (`firstMessageWorktrees.record(key)`).
pub(crate) fn first_message_worktree_record(
    user_data: &Path,
    clock: Arc<dyn aiden_core::Clock>,
    key: &str,
) -> Option<FirstMessageWorktreeRecord> {
    use aiden_worktrees::FirstMessageWorktreeLedger as _;
    let mut ledger = create_file_first_message_worktree_ledger(
        user_data.join(LEDGER_FILE),
        Box::new(move || clock.now_ms()),
        LEDGER_MAX_RECORDS,
        LEDGER_MAX_AGE_MS,
        Box::new(|message, error| eprintln!("aiden: git: {message}: {error}")),
    );
    ledger.get(key)
}

struct Creator {
    worker: Worker,
}

impl FirstMessageWorktreeDependencies for Creator {
    fn create_from_base(
        &mut self,
        source_workspace_id: &str,
        request: &FirstMessageWorktreeRequest,
        seed: &str,
        on_branch_resolved: &mut dyn FnMut(WorktreeFromBaseResolved) -> Result<(), String>,
        on_progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>),
    ) -> Result<WorktreeFromBaseResult, (String, String)> {
        let w = &self.worker;
        let mut deps = AppDeps { worker: w, phase: "preparing".to_owned(), on_branch_resolved, on_progress };
        let mut provisioner = GitProvisioner { git: &w.git };
        let request = CreateFromBaseRequest {
            base_ref: request.base_ref.clone(),
            from_origin: request.from_origin,
            branch_name: request.branch_name.clone(),
            seed: seed.to_owned(),
        };
        let created = aiden_worktrees::create_from_base(
            &mut deps,
            &w.git,
            &mut provisioner,
            source_workspace_id,
            &w.repository,
            &request,
        );
        let phase = deps.phase.clone();
        if let Ok(created) = &created {
            // The first message waits for the worktree's setup, as it does in main.
            let saved = w.stores.get_workspace(&created.workspace_id).ok().flatten();
            if let Some(run) = saved.and_then(|workspace| w.setup.plan_saved(source_workspace_id, &workspace)) {
                run.run();
            }
        }
        created
            .map(|created| WorktreeFromBaseResult {
                branch: created.branch,
                workspace_id: created.workspace_id,
                start_point: created.start_point,
                base_commit: created.base_commit,
                base_source: created.base_source,
            })
            .map_err(|message| (message, phase))
    }

    fn discard_interrupted_worktree(
        &mut self,
        _source_workspace_id: &str,
        record: &FirstMessageWorktreeRecord,
    ) -> Result<String, String> {
        let worktrees = self.worker.git.list_worktrees(&self.worker.repository).map_err(|e| e.message)?;
        let Some(entry) = worktrees.iter().find(|e| e.branch.as_deref() == Some(record.branch.as_str())) else {
            return Ok(format!("The unsaved worktree {} is already gone.", record.branch));
        };
        // Only the registration this draft's attempt made (its ownership token) is taken away.
        let created = aiden_git::CreatedWorktree {
            repository_path: self.worker.repository.clone(),
            worktree_path: entry.path.clone(),
            branch: record.branch.clone(),
            created_from_head: String::new(),
        };
        let marker = aiden_worktrees::worktree_git_dir(&created).join(aiden_worktrees::WORKTREE_OWNER_MARKER);
        let token = std::fs::read_to_string(&marker).unwrap_or_default();
        if token.trim() != record.ownership_token {
            return Err(format!(
                "Aiden didn't remove {} because it isn't the worktree this draft made.",
                record.branch
            ));
        }
        aiden_worktrees::remove_worktree(&self.worker.git, &self.worker.repository, &entry.path, &record.branch)?;
        Ok(format!("Removed the unsaved worktree {}.", record.branch))
    }

    fn saved_workspace(&mut self, workspace_id: &str) -> Option<(String, String)> {
        let ws = self.worker.stores.get_workspace(workspace_id).ok().flatten()?;
        let managed = ws.get("managedWorktree")?;
        Some((
            managed.get("branch")?.as_str()?.to_owned(),
            managed.get("ownershipToken").and_then(Value::as_str).unwrap_or_default().to_owned(),
        ))
    }

    fn workspace_exists(&mut self, workspace_id: &str) -> bool {
        self.worker.stores.get_workspace(workspace_id).ok().flatten().is_some()
    }

    fn log_error(&mut self, message: &str, error: &str) {
        eprintln!("aiden: git: {message}: {error}");
    }
}

struct AppDeps<'a> {
    worker: &'a Worker,
    phase: String,
    on_branch_resolved: &'a mut dyn FnMut(WorktreeFromBaseResolved) -> Result<(), String>,
    on_progress: &'a mut ProgressFn<'a>,
}

impl WorktreeApplicationDependencies for AppDeps<'_> {
    fn ensure_worktree_root(&mut self) -> Result<PathBuf, String> {
        let root = self.worker.user_data.join("worktrees");
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        Ok(root)
    }
    fn branch_names(&mut self, repository: &Path) -> Result<Vec<String>, String> {
        self.worker.git.branches(repository, None).map(|b| b.branches).map_err(|e| e.message)
    }
    fn create_workspace_id(&mut self) -> String {
        self.worker.ids.uuid()
    }
    fn create_ownership_token(&mut self) -> String {
        self.worker.ids.uuid().to_ascii_lowercase()
    }
    fn save_workspace(&mut self, managed: &ManagedWorktree, name: &str) -> Result<String, String> {
        let id = self.worker.ids.uuid();
        // The pending ledger record is durable before the workspace exists, so an interrupted
        // attempt is adopted or rolled back on Retry, never duplicated.
        (self.on_branch_resolved)(WorktreeFromBaseResolved {
            branch: managed.branch.clone(),
            workspace_id: id.clone(),
            ownership_token: managed.ownership_token.clone(),
            base_commit: managed.created_from_head.clone(),
        })?;
        let source = self.worker.stores.get_workspace(&self.worker.source_workspace_id).ok().flatten();
        let permission =
            source.as_ref().and_then(|s| s.get("permission").and_then(Value::as_str)).unwrap_or("ask").to_owned();
        let now = self.worker.clock.now_ms() as f64;
        let path = |p: &Path| Value::from(p.to_string_lossy().as_ref());
        let mut mw = Object::new();
        crate::worktree_delete::record_root_source(&self.worker.stores, &self.worker.source_workspace_id, &mut mw);
        mw.insert("repositoryPath", path(&managed.repository_path));
        mw.insert("worktreePath", path(&managed.worktree_path));
        mw.insert("branch", Value::from(managed.branch.as_str()));
        mw.insert("createdFromHead", Value::from(managed.created_from_head.as_str()));
        mw.insert("worktreeGitDir", path(&managed.worktree_git_dir));
        mw.insert("ownershipToken", Value::from(managed.ownership_token.as_str()));
        if managed.worktree_device >= 0 {
            mw.insert("worktreeDevice", Value::Number(managed.worktree_device as f64));
            mw.insert("worktreeInode", Value::Number(managed.worktree_inode as f64));
        }
        let mut ws = Object::new();
        ws.insert("id", Value::from(id.as_str()));
        ws.insert("name", Value::from(name));
        ws.insert("folderPath", path(&managed.worktree_path));
        ws.insert("permission", Value::from(permission.as_str()));
        // The workspace's own approval mode follows the source only when it was customized.
        if let Some(source) = &source {
            for key in ["approvalMode", "approvalModeSource", "macGrants"] {
                if let Some(v) = source.get(key) {
                    ws.insert(key, v.clone());
                }
            }
        }
        ws.insert("createdAt", Value::Number(now));
        ws.insert("updatedAt", Value::Number(now));
        ws.insert("managedWorktree", Value::Object(mw));
        self.worker.stores.save_workspace(&Value::Object(ws), None).map_err(|e| e.to_string())?;
        Ok(id)
    }
    fn remove_workspace(&mut self, workspace_id: &str) -> Result<(), String> {
        self.worker.stores.remove_workspace(workspace_id).map_err(|e| e.to_string())?;
        // `removeWorkspace`: the record goes, then its artifacts (`removeWorkspaceArtifacts`).
        crate::artifacts_ui::remove_workspace_artifacts(&self.worker.user_data, workspace_id);
        crate::worktree_delete::forget_saved_worktree_rules(&self.worker.stores, workspace_id);
        Ok(())
    }
    fn rollback_worktree(&mut self, managed: &ManagedWorktree) -> Result<(), String> {
        aiden_worktrees::remove_worktree(
            &self.worker.git,
            &managed.repository_path,
            &managed.worktree_path,
            &managed.branch,
        )
    }
    fn display_name(&mut self, source_name: &str, branch: &str, requested: Option<&str>) -> String {
        // `displayName(source, branch, requested)`: an explicit name is used as typed.
        if let Some(name) = requested.map(str::trim).filter(|n| !n.is_empty()) {
            return name.chars().take(120).collect();
        }
        let base = self.worker.repository.file_name().and_then(|n| n.to_str()).unwrap_or(source_name).to_owned();
        format!("{base} · {branch}").chars().take(120).collect()
    }
    fn source_name(&mut self, workspace_id: &str) -> Result<String, String> {
        let ws = self.worker.stores.get_workspace(workspace_id).map_err(|e| e.to_string())?;
        Ok(ws.and_then(|w| w.get("name").and_then(Value::as_str).map(str::to_owned)).unwrap_or_default())
    }
    fn source_changed(&mut self, workspace_id: &str) -> bool {
        // The source must still be the same folder Aiden started from.
        let folder = self
            .worker
            .stores
            .get_workspace(workspace_id)
            .ok()
            .flatten()
            .and_then(|w| w.get("folderPath").and_then(Value::as_str).map(PathBuf::from));
        folder.as_deref() != Some(self.worker.repository.as_path())
    }
    fn progress(&mut self, phase: &str, branch: Option<&str>, start_point: Option<&str>) {
        self.phase = phase.to_owned();
        (self.on_progress)(phase, branch, start_point);
    }
    fn log_error(&mut self, scope: &str, message: &str, error: &str) {
        eprintln!("aiden: {scope}: {message}: {error}");
    }
}

struct GitProvisioner<'a> {
    git: &'a GitService,
}

impl WorktreeProvisionerDependencies for GitProvisioner<'_> {
    fn list_files(&mut self, cwd: &Path, args: &[String]) -> Result<String, String> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.git.run(cwd, &args, &Default::default()).map_err(|e| e.message)?;
        if out.exit_code != 0 {
            return Err(out.stderr.trim().to_owned());
        }
        Ok(out.stdout)
    }
    fn check_ignored(&mut self, cwd: &Path, paths: &[String]) -> Result<Vec<String>, String> {
        let mut args = vec!["check-ignore", "--no-index", "--"];
        args.extend(paths.iter().map(String::as_str));
        let out = self.git.run(cwd, &args, &Default::default()).map_err(|e| e.message)?;
        Ok(out.stdout.lines().map(str::to_owned).collect())
    }
}

// ---------------------------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------------------------

/// `DraftWorktreeSendView`: the message, shown at once, then the progress row or the failure.
/// `None` unless the open draft has a send.
pub fn send_view(s: &App) -> Option<El> {
    let send = active(s)?;
    let (p, t, m) = kit(s);
    let theme = aiden_markdown::MarkdownTheme::new(&s.applied, s.applied.reduce_motion);
    let message: ChatMessage = serde_json::from_value(serde_json::json!({
        "id": format!("{}-first", send.draft_id),
        "role": "user",
        "content": send.text,
        "createdAt": 0,
    }))
    .ok()?;
    let mut message = message;
    if !send.attachments.is_empty() {
        message.attachments = Some(send.attachments.clone());
    }
    let bubble = row().w_full().justify_end().child(aiden_feature_transcript::bubble::user_message::<App>(
        s,
        "worktree-send",
        &message,
        None,
        false,
        &theme,
    ));
    let status = match &send.view {
        WorktreeSendView::Failed { reason, detail, existing, .. } => {
            let red = p.status(Tone::Red);
            let mut words =
                col().min_w(0.0).grow(1.0).child(text(reason.clone()).font(t.small_strong).color(red.ink).wrap());
            if let Some(detail) = detail {
                words = words.child(text(detail.clone()).font(t.small).color(p.text2).wrap().mt(2.0));
            }
            let primary = match existing {
                Some(existing) => Button::new("worktree-send-use-existing", format!("Use {}", existing.branch))
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(|s: &mut App, tx| decide(s, WorktreeSendDecision::UseExisting, tx))
                    .build(&p, &t),
                None => Button::new("worktree-send-retry", "Retry")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(|s: &mut App, tx| decide(s, WorktreeSendDecision::Retry, tx))
                    .build(&p, &t),
            };
            col()
                .key(SEND_FAILURE_KEY)
                .role("alert")
                .w_full()
                .gap(8.0)
                .radius(RADII.card)
                .fill(red.surface)
                .px(12.0)
                .py(10.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_start()
                        .gap(8.0)
                        .child(rune::icon(&lucide::CIRCLE_ALERT, 16.0).color(red.ink).mt(2.0).a11y_hidden())
                        .child(words),
                )
                .child(
                    row()
                        .wrap()
                        .items_center()
                        .gap(6.0)
                        .pl(24.0)
                        .child(primary)
                        .child(
                            Button::new("worktree-send-checkout", "Run in this checkout instead")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .reduced(m.reduced)
                                .on_press(|s: &mut App, tx| decide(s, WorktreeSendDecision::Checkout, tx))
                                .build(&p, &t),
                        )
                        .child(
                            Button::new("worktree-send-cancel", "Cancel")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .reduced(m.reduced)
                                .on_press(|s: &mut App, tx| decide(s, WorktreeSendDecision::Cancel, tx))
                                .build(&p, &t),
                        ),
                )
        }
        view => {
            let progress = progress_of(view);
            let ready = progress.phase.as_deref() == Some("ready") && matches!(view, WorktreeSendView::Running { .. });
            let words = if matches!(view, WorktreeSendView::Checkout { .. }) {
                "Sending in this checkout…".to_owned()
            } else {
                worktree_progress_text(progress, request_of(view))
            };
            let mark = if ready {
                rune::icon(&lucide::CHECK, 20.0).color(p.status(Tone::Green).ink).a11y_hidden()
            } else {
                aiden_ui::activity_mark::view(
                    aiden_ui::activity_mark::MarkProps::new(aiden_ui::activity_mark::ActivityMark::Bounce),
                    p.text,
                    m.reduced,
                    0.0,
                )
                .a11y_hidden()
            };
            row()
                .key(SEND_PROGRESS_KEY)
                .role("status")
                .label(words.clone())
                .h(24.0)
                .w_full()
                .items_center()
                .gap(8.0)
                .child(mark)
                .child(text(words).font(t.small).color(p.text2).truncate().min_w(0.0))
        }
    };
    Some(
        col()
            .key(SEND_VIEW_KEY)
            .label(status_name(&send.view))
            .w_full()
            .max_w(832.0)
            .gap(20.0)
            .py(24.0)
            .px(16.0)
            .child(bubble)
            .child(status),
    )
}

/// The composer's first-send status (`firstSendStatus`) while a failed send waits.
pub fn first_send_status(s: &App) -> Option<El> {
    let send = active(s)?;
    let (p, t, _) = kit(s);
    let words = match send.view {
        WorktreeSendView::Failed { .. } => "Choose how to continue above.",
        _ => "Sending…",
    };
    Some(text(words).key(FIRST_SEND_STATUS_KEY).role("status").font(t.small).color(p.text2).px(16.0).pb(4.0))
}

/// Cheap O(1) fingerprint of the draft's worktree send view and hint for Find-in-chat empty-state
/// invalidation without constructing any Rune `El`.
pub fn empty_state_fingerprint(s: &App) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut h = DefaultHasher::new();
    if let Some(send) = active(s) {
        1u8.hash(&mut h);
        send.draft_id.hash(&mut h);
        send.text.hash(&mut h);
        send.attachments.len().hash(&mut h);
        status_name(&send.view).hash(&mut h);
        match &send.view {
            WorktreeSendView::Running { progress, request } | WorktreeSendView::Checkout { progress, request } => {
                progress.phase.hash(&mut h);
                progress.branch.hash(&mut h);
                progress.start_point.hash(&mut h);
                request.base_ref.hash(&mut h);
                request.from_origin.hash(&mut h);
            }
            WorktreeSendView::Failed { reason, detail, existing, .. } => {
                reason.hash(&mut h);
                detail.hash(&mut h);
                existing.as_ref().map(|e| e.branch.as_str()).hash(&mut h);
            }
        }
    } else {
        0u8.hash(&mut h);
        std::mem::discriminant(&draft_git_mode(s)).hash(&mut h);
        draft_base_ref(s).hash(&mut h);
    }
    h.finish()
}

/// The New worktree hint under the draft's headline (`[data-draft-worktree-hint]`).
pub fn draft_hint(s: &App) -> Option<El> {
    if s.open_chat_id().is_some() || draft_git_mode(s) != ChatDraftGitMode::Worktree || active(s).is_some() {
        return None;
    }
    let (p, t, _) = kit(s);
    Some(
        text(draft_worktree_hint(draft_base_ref(s).as_deref()))
            .key(crate::workspace_folder::DRAFT_WORKTREE_HINT_KEY)
            .font(t.small)
            .color(p.text2)
            .wrap()
            .align(rune::Align::Center)
            .mt(4.0)
            .max_w(384.0),
    )
}

/// The `RadioRow` of the Work in menu (`min-h-8 rounded-control px-2 gap-2 text-regular`, a
/// 16 pill dot: checked accent with a 6 foreground dot, unchecked `bg-control-hover
/// shadow-control-pressed`).
#[allow(clippy::too_many_arguments, reason = "mirrors RadioRow's props")]
fn radio_row(
    key: String,
    label: &str,
    meta: Option<String>,
    icon: Option<&'static rune::Icon>,
    checked: bool,
    disabled: bool,
    choose: impl Fn(&mut App) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut dot = el().size(16.0, 16.0).radius(RADII.pill).items_center().justify_center().a11y_hidden();
    if checked {
        dot = dot.fill(p.fill_accent.rest).child(el().size(6.0, 6.0).radius(RADII.pill).fill(p.fill_accent.foreground));
    } else {
        dot = dot.fill(p.control_hover);
        for shadow in p.elevation.control_pressed.iter().map(aiden_ui::pal::to_shadow) {
            dot = dot.box_shadow(shadow);
        }
    }
    let name = match &meta {
        Some(meta) => format!("{label} {meta}"),
        None => label.to_owned(),
    };
    let mut r = row()
        .key(key)
        .role("radio")
        .label(name)
        .checked(checked)
        .focusable(!disabled)
        .w_full()
        .min_h(32.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .radius(RADII.control)
        .child(dot);
    if disabled {
        r = r.disabled(true).opacity(0.45);
    } else {
        r = r.hover_fill(p.list_hover).on_press(move |s: &mut App| {
            if !checked {
                choose(s);
            }
        });
    }
    if let Some(icon) = icon {
        r = r.child(rune::icon(icon, 16.0).color(p.text3).a11y_hidden());
    }
    r = r.child(text(label.to_owned()).font(t.regular).color(p.text).truncate().grow(1.0).min_w(0.0).a11y_hidden());
    if let Some(meta) = meta {
        r = r.child(text(meta).font(t.small).color(p.text3).truncate().max_w(144.0).a11y_hidden());
    }
    r
}

fn separator(p: &Pal) -> El {
    el().h(1.0).mx(8.0).my(4.0).fill(p.separator).a11y_hidden()
}

fn section_label(words: &str, p: &Pal, t: &Type) -> El {
    text(words.to_owned()).font(t.small).color(p.text3).px(8.0).pt(6.0).pb(2.0).a11y_hidden()
}

/// `BranchNameRow`.
fn branch_name_row(s: &App, branch_name: Option<&str>, disabled: bool, p: &Pal, t: &Type) -> El {
    if let Some(edit) = &s.worktree_sends.branch_name_edit {
        let invalid = s.worktree_sends.branch_name_invalid;
        let mut wrap = col()
            .gap(4.0)
            .px(8.0)
            .py(4.0)
            .child(text("Branch name (↵ to save, blank = auto)").font(t.small).color(p.text3).a11y_hidden());
        wrap = wrap.child(
            rune::text_input(edit, t.regular)
                .key(BRANCH_NAME_INPUT_KEY)
                .role("textbox")
                .label("Branch name (↵ to save, blank = auto)")
                .placeholder("aiden/…", p.text3)
                .single_line()
                .color(p.text)
                .padding(8.0)
                .radius(RADII.control)
                .fill(p.input)
                .on_edit(|s: &mut App| {
                    s.worktree_sends.branch_name_invalid = false;
                    s.worktree_sends.branch_name_edit.get_or_insert_with(TextEdit::default)
                })
                .on_submit(|s: &mut App, tx| finish_branch_name(s, true, tx))
                .on_key(|s: &mut App, ev, tx| {
                    if ev.key == Key::Escape {
                        finish_branch_name(s, false, tx);
                        return true;
                    }
                    false
                })
                .autofocus(),
        );
        if invalid {
            wrap = wrap.child(
                text("Enter a valid Git branch name.").font(t.small).color(p.status(Tone::Red).ink).role("alert"),
            );
        }
        return wrap;
    }
    let shown = branch_name.map_or_else(|| "Auto (from first message)".to_owned(), str::to_owned);
    let mut r = row()
        .key(BRANCH_NAME_ROW_KEY)
        .role("button")
        .label(format!("Branch name {shown}"))
        .focusable(!disabled)
        .w_full()
        .min_h(32.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .radius(RADII.control)
        .child(rune::icon(&lucide::PENCIL_LINE, 16.0).color(p.text3).a11y_hidden())
        .child(text("Branch name").font(t.regular).color(p.text).a11y_hidden())
        .child(text(shown).font(t.small).color(p.text3).truncate().grow(1.0).min_w(0.0).align(rune::Align::End));
    if disabled {
        r = r.disabled(true).opacity(0.45);
    } else {
        let current = branch_name.map(str::to_owned);
        r = r.hover_fill(p.list_hover).on_press(move |s: &mut App, tx: &mut Tx| {
            s.worktree_sends.branch_name_edit = Some(TextEdit::new(current.as_deref().unwrap_or_default()));
            s.worktree_sends.branch_name_invalid = false;
            tx.focus(BRANCH_NAME_INPUT_KEY, false);
        });
    }
    r
}

fn finish_branch_name(s: &mut App, save: bool, tx: &mut Tx) {
    let name = s.worktree_sends.branch_name_edit.as_ref().map(|e| e.text.trim().to_owned()).unwrap_or_default();
    if save && !name.is_empty() && !aiden_worktrees::params::is_valid_branch_name(&name) {
        s.worktree_sends.branch_name_invalid = true;
        return;
    }
    if save {
        update_worktree(s, None, None, Some((!name.is_empty()).then_some(name.as_str())));
    }
    s.worktree_sends.branch_name_invalid = false;
    s.worktree_sends.branch_name_edit = None;
    tx.focus(BRANCH_NAME_ROW_KEY, false);
}

/// `DraftWorkIn`: the branch menu's draft-only section.
fn draft_work_in(s: &App, ws: &str, current: &str, uncommitted: u64, unborn: bool, p: &Pal, t: &Type) -> Option<El> {
    let options = draft_work_in_options(&all_workspace_records(s), Some(ws));
    options.source.as_ref()?;
    let disabled = active(s).is_some();
    let mode = if options.selected_worktree_id.is_some() {
        "existing"
    } else if draft_git_mode(s) == ChatDraftGitMode::Worktree {
        "worktree"
    } else {
        "checkout"
    };
    let checkout_meta = if options.selected_worktree_id.is_some() {
        options.source.as_ref().map(|(_, name)| name.clone()).unwrap_or_default()
    } else {
        let mut parts = vec![current.to_owned()];
        if uncommitted > 0 {
            parts.push(format!("{uncommitted} change{}", if uncommitted == 1 { "" } else { "s" }));
        }
        parts.join(" · ")
    };
    let mut group = col().key(WORK_IN_GROUP_KEY).role("radiogroup").label("Work in").gap(2.0).focus_group();
    group = group.child(radio_row(
        "work-in-checkout".to_owned(),
        "This checkout",
        Some(checkout_meta),
        None,
        mode == "checkout",
        disabled,
        select_checkout,
        p,
        t,
    ));
    group = group.child(radio_row(
        "work-in-new-worktree".to_owned(),
        "New worktree",
        Some(if unborn { "No commits yet" } else { "created on send" }.to_owned()),
        None,
        mode == "worktree",
        disabled || unborn,
        select_new_worktree,
        p,
        t,
    ));
    for (id, branch) in &options.worktrees {
        let target = id.clone();
        group = group.child(radio_row(
            format!("work-in-worktree-{id}"),
            branch,
            Some("worktree".to_owned()),
            Some(&lucide::FOLDER_GIT_2),
            options.selected_worktree_id.as_deref() == Some(id.as_str()),
            disabled,
            move |s: &mut App| select_worktree(s, &target),
            p,
            t,
        ));
    }
    let mut section = col().gap(2.0).padding(4.0).child(section_label("Work in", p, t)).child(group);
    match mode {
        "worktree" => {
            let draft = s.shell_cores.drafts.get(&s.draft_id);
            let worktree = draft.and_then(|d| d.worktree.clone());
            let base = worktree.as_ref().map(|w| w.base_ref.clone());
            section = section.child(separator(p)).child(section_label("Start from", p, t));
            match branches_for(s, ws) {
                Some(branches) => {
                    let mut bases: Vec<String> = Vec::new();
                    if let Some(b) = &base
                        && !branches.branches.contains(b)
                    {
                        bases.push(b.clone());
                    }
                    bases.extend(branches.branches.iter().cloned());
                    let mut start = col()
                        .key(START_FROM_GROUP_KEY)
                        .role("radiogroup")
                        .label("Start from")
                        .gap(2.0)
                        .max_h(160.0)
                        .scroll(rune::ScrollSpec::default())
                        .focus_group();
                    for name in bases {
                        let pick = name.clone();
                        start = start.child(radio_row(
                            format!("base-{name}"),
                            &name,
                            (branches.info.default_branch.as_deref() == Some(name.as_str()))
                                .then(|| "default".to_owned()),
                            None,
                            base.as_deref() == Some(name.as_str()),
                            disabled,
                            move |s: &mut App| update_worktree(s, Some(&pick), None, None),
                            p,
                            t,
                        ));
                    }
                    section = section.child(start);
                    let has_remote = branches.info.has_remote || !branches.remote_branches.is_empty();
                    if has_remote && let Some(b) = &base {
                        let on = worktree.as_ref().is_some_and(|w| w.from_origin);
                        let label = format!("Start from origin/{}", b.strip_prefix("origin/").unwrap_or(b));
                        section = section.child(
                            row()
                                .min_h(32.0)
                                .items_center()
                                .gap(8.0)
                                .px(8.0)
                                .radius(RADII.control)
                                .hover_fill(p.list_hover)
                                .child(
                                    text(label.clone()).font(t.regular).color(p.text).truncate().grow(1.0).min_w(0.0),
                                )
                                .child(aiden_ui::components::controls::switch::<App>(
                                    FROM_ORIGIN_SWITCH_KEY,
                                    &label,
                                    on,
                                    move |s: &mut App| update_worktree(s, None, Some(!on), None),
                                    p,
                                )),
                        );
                    }
                }
                None => {
                    section = section
                        .child(text("Loading branches…").role("status").font(t.small).color(p.text3).px(8.0).py(6.0));
                }
            }
            section = section.child(separator(p)).child(branch_name_row(
                s,
                worktree.as_ref().and_then(|w| w.branch_name.as_deref()),
                disabled || base.is_none(),
                p,
                t,
            ));
        }
        "existing" => {
            let branch = options
                .worktrees
                .iter()
                .find(|(id, _)| Some(id) == options.selected_worktree_id.as_ref())
                .map_or(current, |(_, b)| b.as_str());
            section = section.child(separator(p)).child(
                text(format!("Runs in the worktree for {branch} as it is now."))
                    .font(t.small)
                    .color(p.text2)
                    .px(8.0)
                    .py(6.0)
                    .wrap(),
            );
        }
        _ => section = section.child(el().h(1.0).mx(8.0).mt(4.0).fill(p.separator).a11y_hidden()),
    }
    Some(section)
}

/// `max-w-[14rem]` on the composer branch chip.
pub const CHIP_MAX_W: f32 = 224.0;

/// The composer's branch chip and its menu on a draft (`GitBranchPicker` with `draft`).
pub fn composer_branch_control(s: &App, branch: &str, managed_worktree: bool, p: &Pal, t: &Type) -> El {
    let ws = s.composer_snap.active_workspace_id.clone().unwrap_or_default();
    let branches = branches_for(s, &ws);
    // The closed menu's branches read goes stale, so the count follows Git status when it has one.
    let probe = &s.environment_ui.git_probe;
    let probed = probe.is_repo && probe.folder.as_deref().map(Path::new) == folder_of(s, &ws).as_deref();
    let uncommitted = if probed { probe.changed_files as u64 } else { branches.map_or(0, |b| b.info.uncommitted) };
    let unborn = branches.is_some_and(|b| b.info.unborn);
    let current = branches.and_then(|b| b.current.clone()).unwrap_or_else(|| branch.to_owned());
    let mode = draft_git_mode(s);
    let base = draft_base_ref(s);
    let chip = branch_chip_state(&current, uncommitted, Some(mode), base.as_deref(), managed_worktree);
    let m = aiden_ui::Motion::new(s.applied.reduce_motion);
    let accent = p.status(Tone::Accent);
    let new_worktree = chip.kind == "new-worktree";
    let ink = if new_worktree { accent.ink } else { p.text3 };
    // NOTE S-final3: `composer-branch-trigger`'s `min-w-0 max-w-[14rem] shrink` with the label in a
    // `min-w-0 truncate text-small` span, so "New worktree · from main" ellipsizes instead of
    // running past the composer.
    let mut trigger = Button::new(crate::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY, chip.label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(m.reduced)
        .icon(if chip.kind == "checkout" { &lucide::GIT_BRANCH } else { &lucide::FOLDER_GIT_2 })
        .content(text(chip.label.clone()).font(t.small).color(ink).nowrap().truncate().min_w(0.0).shrink())
        .gap(6.0)
        .padding(8.0)
        .disabled(active(s).is_some())
        .on_press(|s: &mut App, _| {
            let open = !s.workspace_folder.branch_menu_open;
            s.workspace_folder.branch_menu_open = open;
            s.workspace_folder.branch_menu_programmatic = false;
            s.worktree_sends.branch_name_edit = None;
            if open {
                refresh_branches(s);
                ensure_draft_worktree_defaults(s);
            }
        });
    if let Some(label) = &chip.aria_label {
        trigger = trigger.aria_label(label.clone());
    }
    trigger = trigger.tint(ink);
    let mut built = trigger.build(p, t).max_w(CHIP_MAX_W).min_w(0.0).shrink();
    if new_worktree {
        // `bg-accent-surface` on the New worktree chip.
        built = el()
            .radius(aiden_ui::components::button::BUTTON_CORNER)
            .fill(accent.surface)
            .max_w(CHIP_MAX_W)
            .min_w(0.0)
            .shrink()
            .child(built);
    }
    let mut wrap = el().key("composer-branch-wrap").min_w(0.0).shrink().child(built);
    if s.workspace_folder.branch_menu_open {
        let mut menu = col()
            .key(WORK_IN_MENU_KEY)
            .role("menu")
            .label(chip.aria_label.clone().unwrap_or_else(|| chip.label.clone()))
            .focusable(true)
            .tab_index(-1)
            .autofocus()
            .w(320.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .anchored(crate::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY, rune::Side::Top, rune::Align::Start, 6.0)
            .raise()
            .on_key(|s: &mut App, ev, tx| {
                if ev.key == Key::Escape {
                    s.workspace_folder.branch_menu_open = false;
                    s.worktree_sends.branch_name_edit = None;
                    // Escape returns focus to where the menu came from (`GitBranchPicker`'s
                    // `onCloseAutoFocus`): the composer for a programmatic `/worktree` open, else
                    // the branch trigger.
                    if s.workspace_folder.branch_menu_programmatic {
                        s.workspace_folder.branch_menu_programmatic = false;
                        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
                    } else {
                        tx.focus(crate::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY, true);
                    }
                    return true;
                }
                false
            });
        for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
            menu = menu.box_shadow(shadow);
        }
        if let Some(section) = draft_work_in(s, &ws, &current, uncommitted, unborn, p, t) {
            menu = menu.child(section);
        }
        if mode == ChatDraftGitMode::Checkout
            && draft_work_in_options(&all_workspace_records(s), Some(&ws)).selected_worktree_id.is_none()
        {
            menu = menu.child(branch_list(s, &current, branches, p, t));
        }
        wrap = wrap.child(menu);
    }
    wrap
}

/// The checkout branch list under Work in (`Local branches`; a branch switches this checkout).
fn branch_list(s: &App, current: &str, branches: Option<&GitBranches>, p: &Pal, t: &Type) -> El {
    let mut list = col().role("listbox").label("Branches").gap(2.0).padding(4.0);
    list = list.child(text("Local branches").font(t.small).color(p.text3).px(8.0).pt(4.0).pb(2.0).a11y_hidden());
    let dirty = branches.is_some_and(|b| b.info.uncommitted > 0);
    let uncommitted = branches.map_or(0, |b| b.info.uncommitted);
    if dirty {
        // `draftDirty`: other branches cannot be checked out here, so the escape hatch creates a
        // worktree instead (`GitBranchPicker`'s `data-dirty-checkout-note`).
        let warning = p.status(Tone::Warning);
        list = list.child(
            col()
                .key("draft-dirty-checkout-note")
                .role("status")
                .gap(6.0)
                .mx(8.0)
                .my(4.0)
                .padding(10.0)
                .radius(RADII.control)
                .fill(warning.surface)
                .child(
                    text(format!(
                        "{uncommitted} uncommitted change{}. Commit or stash them to switch branches here.",
                        if uncommitted == 1 { "" } else { "s" }
                    ))
                    .font(t.small)
                    .color(warning.ink)
                    .wrap(),
                )
                .child(
                    Button::new("draft-use-new-worktree", "Use a new worktree instead")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|s: &mut App, _| select_new_worktree(s))
                        .build(p, t),
                ),
        );
    }
    for name in branches.map(|b| b.branches.clone()).unwrap_or_default() {
        let active = name == current;
        let target = name.clone();
        let disabled = dirty && !active;
        let mut option = row()
            .key(format!("draft-branch-{name}"))
            .role("option")
            .label(name.clone())
            .focus_selected(active)
            .min_h(32.0)
            .items_center()
            .gap(8.0)
            .px(8.0)
            .radius(RADII.control)
            .child(rune::icon(&lucide::GIT_BRANCH, 16.0).color(p.text3).a11y_hidden())
            .child(text(name.clone()).font(t.small_strong).color(p.text).truncate().grow(1.0).min_w(0.0));
        if active {
            option = option.child(rune::icon(&lucide::CHECK, 16.0).color(p.accent_text).a11y_hidden());
        }
        if disabled {
            option = option.disabled(true).opacity(0.45);
        } else {
            option = option.hover_fill(p.list_hover).on_press(move |s: &mut App| {
                if !active {
                    s.checkout_branch(&target);
                    s.workspace_folder.cached_branch = None;
                    refresh_branches(s);
                }
                s.workspace_folder.branch_menu_open = false;
                s.sync();
            });
        }
        list = list.child(option);
    }
    let _ = s;
    list
}

/// The workspace record's `managedWorktree` (TS `Workspace["managedWorktree"]`), or `Err(())`
/// when the record is there but malformed (admission then fails closed).
fn managed_worktree_of(workspace: &Object) -> Result<Option<ManagedWorktree>, ()> {
    let Some(value) = workspace.get("managedWorktree") else {
        return Ok(None);
    };
    if matches!(value, Value::Null) {
        return Ok(None);
    }
    let record = value.as_object().ok_or(())?;
    let string = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned).ok_or(());
    let integer = |key: &str| match record.get(key) {
        Some(Value::Number(n)) if n.fract() == 0.0 => Ok(*n as i64),
        // A record without a captured identity is out of the safe-integer range: admission refuses it.
        _ => Ok(i64::MAX),
    };
    Ok(Some(ManagedWorktree {
        repository_path: PathBuf::from(string("repositoryPath")?),
        worktree_path: PathBuf::from(string("worktreePath")?),
        branch: string("branch")?,
        worktree_git_dir: PathBuf::from(string("worktreeGitDir")?),
        ownership_token: string("ownershipToken")?,
        worktree_device: integer("worktreeDevice")?,
        worktree_inode: integer("worktreeInode")?,
        created_from_head: record.get("createdFromHead").and_then(Value::as_str).unwrap_or_default().to_owned(),
    }))
}

/// `gitManagedWorktreeDeletionPending`: a removal journal `<parent>/.aiden-removing-<token>.json`
/// next to the checkout means a deletion started and has not finished. Any error other than
/// "not there" counts as pending (fail closed).
fn managed_worktree_deletion_pending(managed: &ManagedWorktree) -> Result<bool, String> {
    let parent = managed.worktree_path.parent().ok_or_else(|| "worktree path has no parent".to_owned())?;
    let journal = parent.join(format!(".aiden-removing-{}.json", managed.ownership_token));
    match std::fs::symlink_metadata(&journal) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

/// `assertManagedWorktreeAdmission(workspace)` for the chat application service: a managed
/// worktree workspace is admitted only while its owner marker, Git registration, identity and
/// nested scope all still hold (`main/services/managed-worktree-admission.ts`).
pub fn assert_workspace_admission(workspace: &Object) -> Result<(), String> {
    static VERIFIER: std::sync::OnceLock<aiden_worktrees::FsWorktreeVerifier> = std::sync::OnceLock::new();
    let managed = managed_worktree_of(workspace).map_err(|()| aiden_worktrees::UNAVAILABLE.to_owned())?;
    let folder = workspace.get("folderPath").and_then(Value::as_str).map(Path::new);
    let verifier = VERIFIER.get_or_init(|| {
        aiden_worktrees::FsWorktreeVerifier::with_git_binary("git", Arc::new(aiden_core::EnvSnapshot::capture_all))
    });
    aiden_worktrees::assert_managed_worktree_admission(
        folder,
        managed.as_ref(),
        &mut |managed| verifier.verify(managed),
        &mut managed_worktree_deletion_pending,
    )
    .map_err(|error| error.0)
}

/// `slashCommandAvailability`'s `worktreeBlockedReason`: why `/worktree` cannot start here.
pub fn worktree_blocked_reason(s: &App) -> Option<String> {
    let ws = s.composer_snap.active_workspace_id.clone()?;
    let branches = branches_for(s, &ws)?;
    if !branches.info.is_repo {
        return Some("This workspace is not a Git repository.".to_owned());
    }
    if branches.info.unborn {
        return Some("Make the first commit before creating a worktree.".to_owned());
    }
    None
}

//! Artifacts panel (`renderer/components/artifacts-panel.tsx`): the Tools panel's Artifacts tab,
//! showing one workspace's saved pages with live data, approval review, action confirmation,
//! earlier versions history/restore, rename/delete, export/import preview, and New page drafting.

use std::collections::BTreeMap;

use aiden_artifacts::types::{
    WorkspaceArtifactCommandEntry, WorkspaceArtifactImportPreview, WorkspaceArtifactPermission,
    WorkspaceArtifactRevisionSummary, WorkspaceArtifactView,
};
use aiden_artifacts::view::{
    ArtifactWorkspaceRef, WorkspaceArtifactImportAccess, pick_workspace_artifact, workspace_artifact_can_refresh,
};
use aiden_ui::toast::{ToastId, ToastSpec};
use rune::{TextEdit, Tx};

fn text_edit(value: impl Into<String>) -> TextEdit {
    let mut edit = TextEdit::default();
    edit.text = value.into();
    edit
}

mod dialogs;
mod running;
mod tab;
mod view;

pub use dialogs::artifacts_panel_dialogs;
pub use running::{
    ActionSaid, ArtifactAction, ArtifactWork, artifact_action_ended, artifact_refresh_ended,
    handle_artifact_page_action,
};
pub use tab::ArtifactsTabController;
pub use view::artifacts_panel_view;

use crate::host::TranscriptHost;
use crate::visuals::{AidenUiEvaluatedAction, strip_ipc_error_prefix};

/// A page refreshed this recently (say, by the chat that just made it) is not re-read on open.
pub const FRESH_ENOUGH_MS: u64 = 15_000;

/// Workspace metadata needed by [`artifacts_panel_view`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactsWorkspace {
    pub id: String,
    pub name: String,
    pub folder_path: Option<String>,
    pub permission: WorkspaceArtifactPermission,
}

impl ArtifactsWorkspace {
    /// Converts to the minimal ref expected by `aiden-artifacts::view`.
    pub fn as_ref(&self) -> ArtifactWorkspaceRef {
        ArtifactWorkspaceRef { permission: self.permission, folder_path: self.folder_path.clone() }
    }
}

/// Snapshot of one workspace's loaded artifact views (`WorkspaceArtifactsState`).
#[derive(Debug, Clone, Default)]
pub struct ArtifactsState {
    pub workspace_id: Option<String>,
    pub views: Vec<WorkspaceArtifactView>,
    pub loaded: bool,
    pub error: Option<String>,
}

/// Pinned approval review snapshot (`Review…` dialog).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalDialog {
    pub artifact_id: String,
    pub title: String,
    pub digest: String,
    pub commands: Vec<WorkspaceArtifactCommandEntry>,
}

/// Pinned action confirmation dialog (`run()` under Ask).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingActionDialog {
    pub artifact_id: String,
    pub digest: String,
    pub action_name: String,
    pub label: String,
    pub command_preview: String,
    pub args: Vec<serde_json::Value>,
}

/// Pinned Delete AlertDialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDeleteDialog {
    pub artifact_id: String,
    pub title: String,
}

/// Pinned Rename dialog.
#[derive(Debug, Clone)]
pub struct PendingRenameDialog {
    pub artifact_id: String,
    pub value: TextEdit,
}

/// Pinned Earlier versions dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryDialog {
    pub artifact_id: String,
    pub title: String,
    pub entries: Vec<WorkspaceArtifactRevisionSummary>,
    pub restoring_revision: Option<u64>,
    pub error: Option<String>,
}

/// Pinned Import page preview dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreviewDialog {
    pub token: String,
    pub title: String,
    pub description: Option<String>,
    pub commands: Vec<WorkspaceArtifactCommandEntry>,
    pub files: Vec<String>,
    pub interval_seconds: Option<u64>,
    /// `refresh.onOpen`: the page reads its sources as it opens.
    pub on_open: bool,
    pub shell_sources: bool,
    pub opener_key: Option<String>,
}

/// New page dialog state.
#[derive(Debug, Clone)]
pub struct NewPageDialog {
    pub subject: TextEdit,
    pub opener_key: Option<String>,
}

/// Local view state owned by [`artifacts_panel_view`].
#[derive(Debug, Clone, Default)]
pub struct ArtifactsPanelUi {
    /// Whether the page's `"Actions for <title>"` menu is open.
    pub menu_open: bool,
    /// The actions menu row the pointer highlights.
    pub menu_highlighted: Option<usize>,
    /// Whether the page picker's list is open, and its highlighted row.
    pub select_open: bool,
    pub select_highlighted: Option<usize>,
    /// Whether the open dialog's text field has focus.
    pub field_focused: bool,
    /// Open `"New page"` dialog.
    pub new_page: Option<NewPageDialog>,
    /// Open `"Review…"` command approval dialog.
    pub approve: Option<PendingApprovalDialog>,
    /// Open action `"Run"` confirmation dialog.
    pub confirm_action: Option<PendingActionDialog>,
    /// Open `"Delete"` AlertDialog.
    pub delete: Option<PendingDeleteDialog>,
    /// Open `"Rename"` dialog.
    pub rename: Option<PendingRenameDialog>,
    /// Open `"Earlier versions"` dialog.
    pub history: Option<HistoryDialog>,
    /// Open `"Import"` preview dialog.
    pub import_preview: Option<ImportPreviewDialog>,
    /// The Import file dialog is up (`choosingRef`): a second press opens no other.
    pub import_choosing: bool,
    /// Transient toast/error banner text.
    pub notice: Option<String>,
    /// The refreshes and the button that run.
    pub work: ArtifactWork,
    /// Last seen `(artifact_id, revision, approved, active)` for auto-refresh edge detection.
    pub last_refresh_key: Option<(String, u64, bool, bool)>,
    /// The interval of the page on screen (`setInterval` in `useArtifactRefresh`).
    pub interval: Option<RefreshInterval>,
    /// Local page state remembered per `artifact_id` (`(revision, state)`).
    pub remembered_state: BTreeMap<String, (u64, BTreeMap<String, serde_json::Value>)>,
    /// Active `(artifact_id, revision)` currently rendered, to detect page/revision switches.
    pub rendered_page: Option<(String, u64)>,
    /// The workspace of `rendered_page`: its state is saved there, whatever is on screen by then.
    pub rendered_workspace: Option<String>,
    /// What the person changed on the page on screen, and when, until it is saved.
    unsaved: Option<(BTreeMap<String, serde_json::Value>, u64)>,
    /// A page brought back to an older version: its sources are read once that revision is here.
    awaiting: Option<(String, u64)>,
}

/// A shown page's running interval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshInterval {
    workspace_id: String,
    artifact_id: String,
    seconds: u64,
    /// When it next comes due, on the host's clock.
    due_ms: u64,
}

/// What the Artifacts panel reads from and asks its host to do.
pub trait ArtifactsPanelHost: TranscriptHost {
    fn artifacts_workspace(&self) -> Option<&ArtifactsWorkspace>;
    fn artifacts_active(&self) -> bool;
    fn artifacts_state(&self) -> &ArtifactsState;
    fn artifacts_selected_id(&self) -> Option<&str>;
    fn artifacts_ui(&self) -> &ArtifactsPanelUi;
    fn artifacts_ui_mut(&mut self) -> &mut ArtifactsPanelUi;
    /// Whether the host can draft a New page request into a chat composer (`onDraftNewPage` present).
    fn artifacts_can_draft_new_page(&self) -> bool {
        false
    }
    /// Why New page cannot draft right now (e.g., no chat in this workspace).
    fn artifacts_new_page_unavailable(&self) -> Option<&str> {
        None
    }
    /// Focus key of the chat composer input, if mounted on screen (`[data-focus-region="composer"]`).
    fn artifacts_composer_focus_key(&self) -> Option<&str> {
        None
    }

    /// Shows `toast`, in the place of `before` if that is still there, and returns its id.
    fn artifacts_toast(&mut self, _toast: ToastSpec, _before: Option<ToastId>) -> Option<ToastId> {
        None
    }

    fn artifacts_select(&mut self, _artifact_id: &str, _tx: &mut Tx) {}
    fn artifacts_reload(&mut self, _tx: &mut Tx) {}
    fn artifacts_refresh(&mut self, _workspace_id: &str, _artifact_id: &str) {}
    fn artifacts_approve(&mut self, _workspace_id: &str, _artifact_id: &str, _digest: &str) {}
    fn artifacts_rename(&mut self, _workspace_id: &str, _artifact_id: &str, _title: &str) -> Result<(), String> {
        Ok(())
    }
    fn artifacts_delete(&mut self, _workspace_id: &str, _artifact_id: &str) {}
    fn artifacts_history(
        &mut self,
        _workspace_id: &str,
        _artifact_id: &str,
    ) -> Result<Vec<WorkspaceArtifactRevisionSummary>, String> {
        Ok(Vec::new())
    }
    fn artifacts_restore(&mut self, _workspace_id: &str, _artifact_id: &str, _revision: u64) -> Result<bool, String> {
        // Returns Ok(true) when synchronously completed, Ok(false) when async/in-flight.
        Ok(true)
    }
    /// Runs a page's button and answers with [`artifact_action_ended`].
    fn artifacts_run_action(&mut self, _action: &ArtifactAction) {}
    fn artifacts_save_state(
        &mut self,
        _workspace_id: &str,
        _artifact_id: &str,
        _revision: u64,
        _state: &BTreeMap<String, serde_json::Value>,
    ) {
    }
    fn artifacts_export(&mut self, _workspace_id: &str, _artifact_id: &str) {}
    fn artifacts_import_preview(&mut self, _workspace_id: &str) -> Result<WorkspaceArtifactImportPreview, String> {
        Ok(WorkspaceArtifactImportPreview::Cancelled)
    }
    fn artifacts_import_confirm(&mut self, _workspace_id: &str, _token: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn artifacts_import_discard(&mut self, _workspace_id: &str, _token: &str) {}
    /// `Export page…`: `exportPage(workspaceId, artifactId)`. A host with native dialogs shows its
    /// save dialog here; the default asks [`ArtifactsPanelHost::artifacts_export`].
    fn artifacts_export_page(&mut self, workspace_id: &str, artifact_id: &str, _tx: &mut Tx) {
        self.artifacts_export(workspace_id, artifact_id);
    }
    /// `Import page…`: `importPreview(workspaceId)`. A host with native dialogs shows its open
    /// dialog here and hands the result to [`show_import_preview`]; the default asks
    /// [`ArtifactsPanelHost::artifacts_import_preview`] at once.
    fn artifacts_start_import(&mut self, workspace_id: &str, opener_key: Option<String>, _tx: &mut Tx)
    where
        Self: Sized,
    {
        let result = self.artifacts_import_preview(workspace_id);
        show_import_preview(self, result, opener_key);
    }
    fn artifacts_ask_aiden(&mut self, _view: &WorkspaceArtifactView, _tx: &mut Tx) {}
    fn artifacts_draft_new_page(&mut self, _request: &str, _tx: &mut Tx) {}
    fn artifacts_on_ui_action(&mut self, _view: &WorkspaceArtifactView, _action: AidenUiEvaluatedAction, _tx: &mut Tx) {
    }
}

/// `"every 5 minutes"`, `"every minute"`, or `"every 90 seconds"`.
pub fn format_refresh_interval(seconds: u64) -> String {
    if seconds.is_multiple_of(60) {
        let minutes = seconds / 60;
        if minutes == 1 { "every minute".to_owned() } else { format!("every {minutes} minutes") }
    } else {
        format!("every {seconds} seconds")
    }
}

/// What the Import preview says happens to a page here.
pub struct ImportPreviewCopy {
    pub file_note: &'static str,
    pub command_note: String,
    /// The commands may run without being asked for: Full access.
    pub runs: bool,
    pub confirm: &'static str,
}

/// `ArtifactImportDetails`' notes and the confirm button's label.
pub fn import_preview_copy(
    access: WorkspaceArtifactImportAccess,
    shell_sources: bool,
    on_open: bool,
    interval_seconds: Option<u64>,
) -> ImportPreviewCopy {
    let runs = access == WorkspaceArtifactImportAccess::Run;
    let command_note = match access {
        WorkspaceArtifactImportAccess::NeedsApproval => {
            "You\u{2019}ll be asked to allow these before they run.".to_owned()
        }
        WorkspaceArtifactImportAccess::Run => {
            full_access_command_note(shell_sources, on_open, interval_seconds.filter(|_| shell_sources))
        }
        WorkspaceArtifactImportAccess::Off => "These won\u{2019}t run while workspace access is off.".to_owned(),
        WorkspaceArtifactImportAccess::NoFolder => {
            "This workspace has no folder, so these won\u{2019}t run.".to_owned()
        }
    };
    // Files are read under Ask too: only commands wait to be allowed.
    let file_note = match access {
        WorkspaceArtifactImportAccess::NeedsApproval | WorkspaceArtifactImportAccess::Run if on_open => {
            "Aiden reads these files as soon as the page opens."
        }
        WorkspaceArtifactImportAccess::NeedsApproval | WorkspaceArtifactImportAccess::Run => {
            "Aiden reads these files when the page refreshes."
        }
        WorkspaceArtifactImportAccess::Off => "Aiden won\u{2019}t read these files while workspace access is off.",
        WorkspaceArtifactImportAccess::NoFolder => {
            "This workspace has no folder, so Aiden won\u{2019}t read these files."
        }
    };
    let confirm = if runs && shell_sources && on_open { "Import and run" } else { "Import" };
    ImportPreviewCopy { file_note, command_note, runs, confirm }
}

/// `fullAccessCommandNote`: when an imported page's commands run once it is here.
fn full_access_command_note(shell_sources: bool, on_open: bool, interval: Option<u64>) -> String {
    match (shell_sources && on_open, interval.map(format_refresh_interval)) {
        (true, Some(every)) => format!("These run as soon as you import it, then {every}."),
        (true, None) => "These run as soon as you import it.".to_owned(),
        (false, Some(every)) => {
            format!("These run {every} once you import it, and its buttons run theirs when pressed.")
        }
        (false, None) if shell_sources => "These run when you refresh the page or press its buttons.".to_owned(),
        (false, None) => "These run when you press the page\u{2019}s buttons.".to_owned(),
    }
}

/// Synchronizes panel lifecycle effects after a state or selection update:
/// - closes page-bound dialogs (`delete`, `approve`, `history`, `rename`) when their page leaves;
/// - flushes dirty page state tagged with its revision on page switch or revision change;
/// - restores per-page visual state into `TranscriptUi::visual_states` when returning to a page;
/// - triggers auto-refresh when the tab is active and data is missing, stale, for an older
///   revision, or newly approved.
pub fn artifacts_panel_sync(host: &mut dyn ArtifactsPanelHost) {
    let ws = host.artifacts_workspace().cloned();
    let active = host.artifacts_active();
    let now_ms = host.now_ms().max(0.0) as u64;
    let current_ws = ws.as_ref().map(|w| w.id.as_str());
    let state = host.artifacts_state().clone();
    let matches_workspace = state.workspace_id.as_deref() == current_ws;
    let views = if matches_workspace { state.views } else { Vec::new() };
    let selected_id = host.artifacts_selected_id().map(str::to_owned);
    let active_id = pick_workspace_artifact(&views, selected_id.as_deref()).map(str::to_owned);
    let current_view = active_id.as_deref().and_then(|id| views.iter().find(|v| v.artifact.id == id)).cloned();

    // 1. Flush dirty state against its original revision when leaving a page or when revision bumps.
    let next_rendered = current_view.as_ref().map(|v| (v.artifact.id.clone(), v.artifact.revision));
    let prev_rendered = host.artifacts_ui().rendered_page.clone();
    if prev_rendered != next_rendered {
        artifacts_panel_flush(host);
        // When revision bumped on the same page, reset to the new revision's saved state.
        if let (Some((prev_id, prev_rev)), Some((next_id, next_rev))) = (&prev_rendered, &next_rendered)
            && prev_id == next_id
            && prev_rev != next_rev
        {
            host.artifacts_ui_mut().remembered_state.remove(next_id);
            host.transcript_ui_mut().visual_states.remove(next_id);
        }
        // When returning to a page whose state was remembered for this revision, re-seed visual_states.
        if let Some((next_id, next_rev)) = &next_rendered
            && let Some((rem_rev, rem_state)) = host.artifacts_ui().remembered_state.get(next_id).cloned()
        {
            if rem_rev == *next_rev {
                host.transcript_ui_mut().visual_states.insert(next_id.clone(), rem_state);
            } else {
                host.artifacts_ui_mut().remembered_state.remove(next_id);
                host.transcript_ui_mut().visual_states.remove(next_id);
            }
        }
        let ui = host.artifacts_ui_mut();
        ui.rendered_workspace = next_rendered.is_some().then(|| current_ws.map(str::to_owned)).flatten();
        ui.rendered_page = next_rendered;
    }

    // 2. Close page-bound dialogs if the active page changed or vanished.
    let active_id_ref = current_view.as_ref().map(|v| v.artifact.id.as_str());
    {
        let ui = host.artifacts_ui_mut();
        if ui.delete.as_ref().is_some_and(|d| Some(d.artifact_id.as_str()) != active_id_ref) {
            ui.delete = None;
        }
        if ui.approve.as_ref().is_some_and(|d| Some(d.artifact_id.as_str()) != active_id_ref) {
            ui.approve = None;
        }
        if ui.history.as_ref().is_some_and(|d| Some(d.artifact_id.as_str()) != active_id_ref) {
            ui.history = None;
        }
        if ui.rename.as_ref().is_some_and(|d| Some(d.artifact_id.as_str()) != active_id_ref) {
            ui.rename = None;
        }
        if ui.confirm_action.as_ref().is_some_and(|d| Some(d.artifact_id.as_str()) != active_id_ref) {
            ui.confirm_action = None;
        }
    }

    // 3. Auto-refresh on open / revision change / approval transition.
    let (Some(ws_ref), Some(view)) = (ws.as_ref(), current_view.as_ref()) else {
        // Nothing is shown: the next page shown counts as opened.
        host.artifacts_ui_mut().last_refresh_key = None;
        return;
    };
    // A version that was brought back reads its sources once its tab is on screen: what was read
    // before is another version's.
    let restored = match host.artifacts_ui().awaiting.as_ref() {
        Some((page, _)) if page != &view.artifact.id => {
            host.artifacts_ui_mut().awaiting = None;
            false
        }
        Some((_, revision)) => active && view.artifact.revision >= *revision,
        None => false,
    };
    let approved = view.artifact.approved_digest.as_deref() == Some(view.digest.as_str());
    let next_key = (view.artifact.id.clone(), view.artifact.revision, approved, active);
    let prev_key = host.artifacts_ui().last_refresh_key.clone();
    if restored {
        let ui = host.artifacts_ui_mut();
        ui.awaiting = None;
        ui.last_refresh_key = Some(next_key);
        if workspace_artifact_can_refresh(view, Some(&ws_ref.as_ref())) {
            host.artifacts_refresh(&ws_ref.id, &view.artifact.id);
        }
        return;
    }
    if prev_key.as_ref() == Some(&next_key) {
        return;
    }
    let newly_approved = prev_key.as_ref().is_some_and(|(pid, prev_rev, prev_approved, _)| {
        pid == &view.artifact.id && *prev_rev == view.artifact.revision && !prev_approved && approved
    });
    host.artifacts_ui_mut().last_refresh_key = Some(next_key);
    // Allowing the page's commands loads what they read, also on a page that does not refresh when opened.
    if !active || !(view.artifact.refresh.on_open || newly_approved) {
        return;
    }
    let ws_access = ws_ref.as_ref();
    if !workspace_artifact_can_refresh(view, Some(&ws_access)) {
        return;
    }
    let should_refresh = if newly_approved {
        true
    } else {
        match view.snapshot.as_ref() {
            None => true,
            Some(snap) => {
                snap.revision != view.artifact.revision || now_ms.saturating_sub(snap.refreshed_at) > FRESH_ENOUGH_MS
            }
        }
    };
    if should_refresh {
        host.artifacts_refresh(&ws_ref.id, &view.artifact.id);
    }
}

/// How long what a person changes on a page rests before it is saved (`STATE_SAVE_DELAY_MS`).
const STATE_SAVE_DELAY_MS: u64 = 400;

/// What the person changed on the page on screen and nobody saved yet.
fn unsaved_state(host: &dyn ArtifactsPanelHost) -> Option<BTreeMap<String, serde_json::Value>> {
    let ui = host.artifacts_ui();
    let (page, revision) = ui.rendered_page.as_ref()?;
    let live = host.transcript_ui().visual_states.get(page)?;
    let saved = ui.remembered_state.get(page).is_some_and(|(at, state)| at == revision && state == live);
    (!saved).then(|| live.clone())
}

/// Saves what the person changed on the page on screen, in the workspace the page belongs to.
pub fn artifacts_panel_flush(host: &mut dyn ArtifactsPanelHost) {
    let unsaved = unsaved_state(host);
    let ui = host.artifacts_ui_mut();
    ui.unsaved = None;
    let (Some(state), Some((page, revision))) = (unsaved, ui.rendered_page.clone()) else { return };
    ui.remembered_state.insert(page.clone(), (revision, state.clone()));
    if let Some(workspace) = ui.rendered_workspace.clone() {
        host.artifacts_save_state(&workspace, &page, revision, &state);
    }
}

/// Saves a change on the page on screen once it rested. Returns how many milliseconds are left, for
/// the host to call this again.
pub fn artifacts_panel_save_due(host: &mut dyn ArtifactsPanelHost) -> Option<u64> {
    let now_ms = host.now_ms().max(0.0) as u64;
    let Some(state) = unsaved_state(host) else {
        host.artifacts_ui_mut().unsaved = None;
        return None;
    };
    let ui = host.artifacts_ui_mut();
    let since = ui.unsaved.take().filter(|(seen, _)| *seen == state).map_or(now_ms, |(_, since)| since.min(now_ms));
    let left = (since + STATE_SAVE_DELAY_MS).saturating_sub(now_ms);
    if left == 0 {
        artifacts_panel_flush(host);
        return None;
    }
    ui.unsaved = Some((state, since));
    Some(left)
}

/// Re-reads the shown page's sources each time its `refresh.intervalSeconds` have passed while its tab is
/// active; an interval that comes due while the window is hidden is skipped. Returns how many
/// milliseconds from now the next one comes due, for the host to call this again.
pub fn artifacts_panel_interval(host: &mut dyn ArtifactsPanelHost, window_visible: bool) -> Option<u64> {
    let now_ms = host.now_ms().max(0.0) as u64;
    let shown = running_interval(host);
    let previous = host.artifacts_ui_mut().interval.take();
    let (workspace_id, artifact_id, seconds) = shown?;
    let period_ms = seconds.saturating_mul(1_000);
    let mut due_ms = previous
        .filter(|p| p.workspace_id == workspace_id && p.artifact_id == artifact_id && p.seconds == seconds)
        // A clock set back must not hold the page for longer than its interval.
        .map_or(now_ms + period_ms, |p| p.due_ms.min(now_ms + period_ms));
    let due = now_ms >= due_ms;
    if due {
        due_ms = now_ms + period_ms;
    }
    host.artifacts_ui_mut().interval =
        Some(RefreshInterval { workspace_id: workspace_id.clone(), artifact_id: artifact_id.clone(), seconds, due_ms });
    if due && window_visible {
        host.artifacts_refresh(&workspace_id, &artifact_id);
    }
    Some(due_ms - now_ms)
}

/// `(workspace, page, seconds)` of the shown page, when it has an interval and may read its sources.
fn running_interval(host: &dyn ArtifactsPanelHost) -> Option<(String, String, u64)> {
    let workspace = host.artifacts_workspace().filter(|_| host.artifacts_active())?;
    let state = host.artifacts_state();
    if state.workspace_id.as_deref() != Some(workspace.id.as_str()) {
        return None;
    }
    let shown = pick_workspace_artifact(&state.views, host.artifacts_selected_id())?;
    let view = state.views.iter().find(|view| view.artifact.id == shown)?;
    let seconds = view.artifact.refresh.interval_seconds.filter(|seconds| *seconds > 0)?;
    workspace_artifact_can_refresh(view, Some(&workspace.as_ref()))
        .then(|| (workspace.id.clone(), view.artifact.id.clone(), seconds))
}

/// Shows what `importPreview` answered: a ready page opens the preview dialog (focus returns to
/// `opener_key` when it closes), a cancelled file dialog does nothing, and a failure is shown.
pub fn show_import_preview(
    host: &mut dyn ArtifactsPanelHost,
    result: Result<WorkspaceArtifactImportPreview, String>,
    opener_key: Option<String>,
) {
    match result {
        Ok(WorkspaceArtifactImportPreview::Cancelled) => {}
        Ok(WorkspaceArtifactImportPreview::Ready {
            token,
            title,
            description,
            commands,
            files,
            refresh,
            shell_sources,
        }) => {
            host.artifacts_ui_mut().import_preview = Some(ImportPreviewDialog {
                token,
                title,
                description,
                commands,
                files,
                interval_seconds: refresh.as_ref().and_then(|r| r.interval_seconds),
                on_open: refresh.is_some_and(|r| r.on_open),
                shell_sources,
                opener_key,
            });
        }
        Err(err) => {
            host.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
        }
    }
}

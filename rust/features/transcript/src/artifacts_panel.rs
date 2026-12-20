//! Artifacts panel (`renderer/components/artifacts-panel.tsx`): the Tools panel's Artifacts tab,
//! showing one workspace's saved pages with live data, approval review, action confirmation,
//! earlier versions history/restore, rename/delete, export/import preview, and New page drafting.

use std::collections::BTreeMap;

use aiden_artifacts::types::{
    WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactChangeReason, WorkspaceArtifactCommandEntry,
    WorkspaceArtifactImportPreview, WorkspaceArtifactPermission, WorkspaceArtifactRevisionSummary,
    WorkspaceArtifactSourceAccess, WorkspaceArtifactSourceStatus, WorkspaceArtifactView,
    WorkspaceArtifactsChangedEvent, resolve_workspace_artifact_command, workspace_artifact_command_list,
};
use aiden_artifacts::view::{
    ArtifactWorkspaceRef, WORKSPACE_ARTIFACT_PAGE_IDEAS, WorkspaceArtifactImportAccess, pick_workspace_artifact,
    reveals_workspace_artifact, workspace_artifact_can_refresh, workspace_artifact_import_access,
    workspace_artifact_new_page_request, workspace_artifact_page, workspace_artifact_page_access,
    workspace_artifact_problems, workspace_artifact_revision_waits_for_approval,
};
use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::space::{S1, S1_5, S2, S3, S4};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row, text, text_input};

fn text_edit(value: impl Into<String>) -> TextEdit {
    let mut edit = TextEdit::default();
    edit.text = value.into();
    edit
}

use crate::host::TranscriptHost;
use crate::visuals::{AidenUiEvaluatedAction, artifact_page_visual_body, strip_ipc_error_prefix};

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
    /// Last seen `(artifact_id, revision, approved, active)` for auto-refresh edge detection.
    pub last_refresh_key: Option<(String, u64, bool, bool)>,
    /// Local page state remembered per `artifact_id` (`(revision, state)`).
    pub remembered_state: BTreeMap<String, (u64, BTreeMap<String, serde_json::Value>)>,
    /// Active `(artifact_id, revision)` currently rendered, to detect page/revision switches.
    pub rendered_page: Option<(String, u64)>,
    /// Pending unsaved state `(artifact_id, revision, state)` waiting to flush.
    pub dirty_state: Option<(String, u64, BTreeMap<String, serde_json::Value>)>,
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
    fn artifacts_run_action(
        &mut self,
        _workspace_id: &str,
        _artifact_id: &str,
        _action_name: &str,
        _args: &[serde_json::Value],
        _digest: &str,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }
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

/// Computes the exact command note, file note, and confirm button label for the Import preview dialog.
pub fn import_preview_copy(
    access: WorkspaceArtifactImportAccess,
    shell_sources: bool,
    interval_seconds: Option<u64>,
) -> (&'static str, String, &'static str) {
    let command_note = match access {
        WorkspaceArtifactImportAccess::NeedsApproval => {
            "You\u{2019}ll be asked to allow these before they run.".to_owned()
        }
        WorkspaceArtifactImportAccess::Run => {
            if shell_sources {
                if let Some(secs) = interval_seconds {
                    format!("These run as soon as you import it, then {}.", format_refresh_interval(secs))
                } else {
                    "These run as soon as you import it.".to_owned()
                }
            } else {
                "These run when you press the page\u{2019}s buttons.".to_owned()
            }
        }
        WorkspaceArtifactImportAccess::Off => "These won\u{2019}t run while workspace access is off.".to_owned(),
        WorkspaceArtifactImportAccess::NoFolder => {
            "This workspace has no folder, so these won\u{2019}t run.".to_owned()
        }
    };
    let file_note = match access {
        WorkspaceArtifactImportAccess::NeedsApproval | WorkspaceArtifactImportAccess::Run => {
            "Aiden reads these files as soon as the page opens."
        }
        WorkspaceArtifactImportAccess::Off => "Aiden won\u{2019}t read these files while workspace access is off.",
        WorkspaceArtifactImportAccess::NoFolder => {
            "This workspace has no folder, so Aiden won\u{2019}t read these files."
        }
    };
    let confirm =
        if access == WorkspaceArtifactImportAccess::Run && shell_sources { "Import and run" } else { "Import" };
    (file_note, command_note, confirm)
}

/// Synchronizes panel lifecycle effects after a state or selection update:
/// - closes page-bound dialogs (`delete`, `approve`, `history`, `rename`) when their page leaves;
/// - flushes dirty page state tagged with its revision on page switch or revision change;
/// - restores per-page visual state into `TranscriptUi::visual_states` when returning to a page;
/// - triggers auto-refresh when the tab is active and data is missing, stale, for an older
///   revision, or newly approved.
pub fn artifacts_panel_sync<H: ArtifactsPanelHost>(host: &mut H) {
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
        // Capture any live visual state change from TranscriptUi before switching.
        if let Some((prev_id, prev_rev)) = prev_rendered.as_ref()
            && let Some(live_state) = host.transcript_ui().visual_states.get(prev_id).cloned()
        {
            let already = host.artifacts_ui().remembered_state.get(prev_id).map(|(r, s)| (*r, s.clone()));
            if already.as_ref() != Some(&(*prev_rev, live_state.clone())) {
                host.artifacts_ui_mut().remembered_state.insert(prev_id.clone(), (*prev_rev, live_state.clone()));
                host.artifacts_ui_mut().dirty_state = Some((prev_id.clone(), *prev_rev, live_state));
            }
        }
        if let Some((dirty_id, dirty_rev, dirty_map)) = host.artifacts_ui_mut().dirty_state.take()
            && let Some(ws_ref) = ws.as_ref()
        {
            host.artifacts_save_state(&ws_ref.id, &dirty_id, dirty_rev, &dirty_map);
        }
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
        host.artifacts_ui_mut().rendered_page = next_rendered;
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
    let Some(ws_ref) = ws.as_ref() else { return };
    let Some(view) = current_view.as_ref() else { return };
    let approved = view.artifact.approved_digest.as_deref() == Some(view.digest.as_str());
    let next_key = (view.artifact.id.clone(), view.artifact.revision, approved, active);
    let prev_key = host.artifacts_ui().last_refresh_key.clone();
    if prev_key.as_ref() == Some(&next_key) {
        return;
    }
    let newly_approved = prev_key.as_ref().is_some_and(|(pid, prev_rev, prev_approved, _)| {
        pid == &view.artifact.id && *prev_rev == view.artifact.revision && !prev_approved && approved
    });
    host.artifacts_ui_mut().last_refresh_key = Some(next_key);
    if !active || !view.artifact.refresh.on_open {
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

/// Handles a `run()`, `compose()`, or `sendPrompt()` action originating from the active artifact
/// page (`AidenUiBlock::onAction`).
pub fn handle_artifact_page_action<H: ArtifactsPanelHost>(host: &mut H, action: AidenUiEvaluatedAction, tx: &mut Tx) {
    let Some(ws) = host.artifacts_workspace().cloned() else { return };
    let state = host.artifacts_state().clone();
    if state.workspace_id.as_deref() != Some(ws.id.as_str()) {
        return;
    }
    let selected = host.artifacts_selected_id().map(str::to_owned);
    let Some(active_id) = pick_workspace_artifact(&state.views, selected.as_deref()).map(str::to_owned) else {
        return;
    };
    let Some(view) = state.views.iter().find(|v| v.artifact.id == active_id).cloned() else {
        return;
    };
    match action {
        AidenUiEvaluatedAction::Compose { text } => {
            host.artifacts_on_ui_action(&view, AidenUiEvaluatedAction::Compose { text }, tx);
        }
        AidenUiEvaluatedAction::Run { name, args } => {
            let ws_ref = ws.as_ref();
            let access = workspace_artifact_page_access(&view, Some(&ws_ref));
            if access != Some(WorkspaceArtifactSourceAccess::Run) {
                // Waiting for approval or workspace access off: never runs.
                return;
            }
            let Some(def) = view.artifact.actions.iter().find(|a| a.name == name) else {
                host.artifacts_ui_mut().notice =
                    Some(format!("This page has no button named \u{201c}{name}\u{201d}. Ask Aiden to change it."));
                return;
            };
            let preview = match resolve_workspace_artifact_command(def, &args) {
                Ok(cmd) => cmd.preview().to_owned(),
                Err(err) => {
                    host.artifacts_ui_mut().notice = Some(err);
                    return;
                }
            };
            if ws.permission == WorkspaceArtifactPermission::Full {
                match host.artifacts_run_action(&ws.id, &view.artifact.id, &name, &args, &view.digest) {
                    Ok(Some(out)) if !out.is_empty() => {
                        host.artifacts_ui_mut().notice = Some(out);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        host.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
                    }
                }
            } else {
                host.artifacts_ui_mut().confirm_action = Some(PendingActionDialog {
                    artifact_id: view.artifact.id.clone(),
                    digest: view.digest.clone(),
                    action_name: name,
                    label: def.label.clone(),
                    command_preview: preview,
                    args,
                });
            }
        }
    }
}

/// Shows what `importPreview` answered: a ready page opens the preview dialog (focus returns to
/// `opener_key` when it closes), a cancelled file dialog does nothing, and a failure is shown.
pub fn show_import_preview<H: ArtifactsPanelHost>(
    host: &mut H,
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
                interval_seconds: refresh.and_then(|r| r.interval_seconds),
                shell_sources,
                opener_key,
            });
        }
        Err(err) => {
            host.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
        }
    }
}

/// Renders the Artifacts panel (`ArtifactsPanel` in `renderer/components/artifacts-panel.tsx`).
pub fn artifacts_panel_view<H: ArtifactsPanelHost + 'static>(host: &H, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let ws = host.artifacts_workspace();
    let state = host.artifacts_state();
    let ui = host.artifacts_ui();
    let can_draft = host.artifacts_can_draft_new_page();
    let unavailable = host.artifacts_new_page_unavailable().map(str::to_owned);

    let current = state.workspace_id.as_deref() == ws.map(|w| w.id.as_str());
    let views = if current { state.views.as_slice() } else { &[] };
    let active_id = pick_workspace_artifact(views, host.artifacts_selected_id());
    let current_view = active_id.and_then(|id| views.iter().find(|v| v.artifact.id == id));

    let mut root = col().key("artifacts-panel").w_full().min_w(0.0).gap(S3).padding(S3);

    // Loading guard: never display another workspace's pages.
    let Some(ws) = ws.filter(|_| current && state.loaded) else {
        root = root.child(
            col()
                .key("artifacts-panel-loading")
                .role("status")
                .label("Loading artifacts")
                .busy(true)
                .w_full()
                .padding(S4)
                .child(text("Loading artifacts").font(t.small).color(p.text3)),
        );
        return root;
    };

    let ws_id = ws.id.clone();

    // Error state.
    if let Some(err) = state.error.as_deref() {
        root = root.child(
            col()
                .key("artifacts-panel-error")
                .w_full()
                .gap(S2)
                .padding(S4)
                .child(text(err.to_owned()).font(t.small).color(p.status[Tone::Red as usize].ink).wrap())
                .child(
                    Button::<H>::new("artifacts-panel-retry", "Try again")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(|h, tx| h.artifacts_reload(tx))
                        .build(p, t),
                ),
        );
    } else if views.is_empty() {
        // Empty workspace state.
        let mut actions = row().gap(S2).items_center();
        if can_draft {
            actions = actions.child(
                Button::<H>::new("artifacts-new-page-empty", "New page\u{2026}")
                    .icon(&lucide::PLUS)
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(|h, tx| {
                        h.artifacts_ui_mut().new_page = Some(NewPageDialog {
                            subject: TextEdit::default(),
                            opener_key: Some("artifacts-new-page-empty".to_owned()),
                        });
                        tx.focus("artifacts-new-page-input", false);
                    })
                    .build(p, t),
            );
        }
        let ws_id_imp = ws_id.clone();
        actions = actions.child(
            Button::<H>::new("artifacts-import-empty", "Import page\u{2026}")
                .icon(&lucide::UPLOAD)
                .variant(Variant::Filled)
                .size(Size::Small)
                .reduced(theme.reduced_motion)
                .on_press(move |h, tx| {
                    h.artifacts_start_import(&ws_id_imp, Some("artifacts-import-empty".to_owned()), tx);
                })
                .build(p, t),
        );
        root = root.child(
            col()
                .key("artifacts-panel-empty")
                .w_full()
                .gap(S2)
                .padding(S4)
                .items_center()
                .child(text("No artifacts yet").font(t.strong).color(p.text))
                .child(
                    text("Ask Aiden to make one, like a page of this repository's open pull requests.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
                .child(actions),
        );
    } else if let Some(view) = current_view {
        // Header bar: page title / selector, New page…, Refresh, Actions menu.
        let mut header = row().key("artifacts-panel-header").w_full().items_center().gap(S2);
        header = header.child(
            text(view.artifact.visual.title.clone())
                .key("artifacts-panel-title")
                .font(t.strong)
                .color(p.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
        if views.len() > 1 {
            let mut switcher = row().key("artifacts-panel-switcher").gap(S1).items_center();
            for entry in views {
                let eid = entry.artifact.id.clone();
                let is_sel = eid == view.artifact.id;
                switcher = switcher.child(
                    Button::<H>::new(format!("artifacts-select-{eid}"), entry.artifact.visual.title.clone())
                        .variant(if is_sel { Variant::Filled } else { Variant::Transparent })
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| h.artifacts_select(&eid, tx))
                        .build(p, t),
                );
            }
            header = header.child(switcher);
        }
        if can_draft {
            header = header.child(
                Button::<H>::new("artifacts-new-page-btn", "New page\u{2026}")
                    .icon(&lucide::PLUS)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(|h, tx| {
                        h.artifacts_ui_mut().new_page = Some(NewPageDialog {
                            subject: TextEdit::default(),
                            opener_key: Some("artifacts-new-page-btn".to_owned()),
                        });
                        tx.focus("artifacts-new-page-input", false);
                    })
                    .build(p, t),
            );
        }
        let ws_ref = ws.as_ref();
        let can_refresh = workspace_artifact_can_refresh(view, Some(&ws_ref));
        if can_refresh {
            let ws_r = ws_id.clone();
            let art_r = view.artifact.id.clone();
            header = header.child(
                Button::<H>::new(
                    format!("artifacts-refresh-{}", view.artifact.id),
                    format!("Refresh {}", view.artifact.visual.title),
                )
                .icon(&lucide::REFRESH_CW)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(theme.reduced_motion)
                .on_press(move |h, _tx| h.artifacts_refresh(&ws_r, &art_r))
                .build(p, t),
            );
        }
        let actions_trigger_key = format!("artifacts-actions-{}", view.artifact.id);
        header = header.child(aiden_ui::components::overlay::menu_trigger(
            Button::<H>::new(actions_trigger_key.clone(), format!("Actions for {}", view.artifact.visual.title))
                .icon(&lucide::ELLIPSIS)
                .icon_only()
                .variant(Variant::Transparent)
                .size(Size::Small)
                .reduced(theme.reduced_motion)
                .on_press(|h, _tx| {
                    let ui = h.artifacts_ui_mut();
                    ui.menu_open = !ui.menu_open;
                    ui.menu_highlighted = None;
                })
                .build(p, t),
            ui.menu_open,
        ));
        root = root.child(header);

        // Page actions: React's `DropdownMenu` (`align="end"`), a popover anchored to the trigger.
        if ui.menu_open {
            root =
                root.child(artifact_actions_menu::<H>(view, &ws_id, &actions_trigger_key, ui.menu_highlighted, theme));
        }

        // Access banner: Blocked ("Workspace access is off") or NeedsApproval ("Review…").
        let access = workspace_artifact_page_access(view, Some(&ws_ref));
        match access {
            Some(WorkspaceArtifactSourceAccess::Blocked) => {
                let msg = if ws.folder_path.as_deref().is_none_or(str::is_empty) {
                    "This workspace has no folder, so live data cannot run."
                } else {
                    "Workspace access is off. Live data and buttons are paused."
                };
                root = root.child(
                    row()
                        .key("artifacts-access-blocked")
                        .w_full()
                        .padding(S2)
                        .radius(RADII.card)
                        .fill(p.well)
                        .child(text(msg).font(t.small).color(p.text2).wrap()),
                );
            }
            Some(WorkspaceArtifactSourceAccess::NeedsApproval) => {
                let cmds = workspace_artifact_command_list(&view.artifact.sources, &view.artifact.actions);
                let art_app = view.artifact.id.clone();
                let title_app = view.artifact.visual.title.clone();
                let digest_app = view.digest.clone();
                root = root.child(
                    row()
                        .key("artifacts-access-approval")
                        .w_full()
                        .items_center()
                        .gap(S2)
                        .padding(S2)
                        .radius(RADII.card)
                        .fill(p.status[Tone::Warning as usize].surface)
                        .child(
                            text("This page runs commands to load data.")
                                .font(t.small)
                                .color(p.status[Tone::Warning as usize].ink)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            Button::<H>::new("artifacts-review-btn", "Review\u{2026}")
                                .variant(Variant::Filled)
                                .size(Size::Small)
                                .reduced(theme.reduced_motion)
                                .on_press(move |h, _tx| {
                                    h.artifacts_ui_mut().approve = Some(PendingApprovalDialog {
                                        artifact_id: art_app.clone(),
                                        title: title_app.clone(),
                                        digest: digest_app.clone(),
                                        commands: cmds.clone(),
                                    });
                                })
                                .build(p, t),
                        ),
                );
            }
            _ => {}
        }

        // Source problems (excluding Blocked, which the access notice explains).
        let problems: Vec<_> = workspace_artifact_problems(view)
            .into_iter()
            .filter(|pr| pr.status != WorkspaceArtifactSourceStatus::Blocked)
            .collect();
        if !problems.is_empty() {
            let mut list = col()
                .key("artifacts-source-problems")
                .role("list")
                .label("Sources that didn\u{2019}t load")
                .w_full()
                .gap(S1)
                .padding(S2)
                .radius(RADII.card)
                .fill(p.status[Tone::Red as usize].surface);
            for pr in problems {
                list = list.child(
                    row().key(format!("artifacts-problem-{}", pr.name)).role("listitem").child(
                        text(format!("{}: {}", pr.name, pr.message))
                            .font(t.small)
                            .color(p.status[Tone::Red as usize].ink)
                            .wrap(),
                    ),
                );
            }
            root = root.child(list);
        }

        // Native visual body (`AidenUiBlock`).
        let page_visual = workspace_artifact_page(view);
        root = root.child(
            col()
                .key(format!("artifacts-page-{}", view.artifact.id))
                .role("figure")
                .label(view.artifact.visual.title.clone())
                .w_full()
                .min_w(0.0)
                .child(artifact_page_visual_body::<H>(host, &page_visual, theme)),
        );

        // Updated footer when a snapshot exists.
        if view.snapshot.is_some() {
            root = root.child(text("Updated just now").key("artifacts-updated-footer").font(t.small).color(p.text3));
        }
    }

    // Transient notice / toast error banner.
    if let Some(msg) = ui.notice.as_deref() {
        root = root.child(
            row()
                .key("artifacts-panel-notice")
                .role("status")
                .w_full()
                .padding(S2)
                .radius(RADII.card)
                .fill(p.well)
                .child(text(msg.to_owned()).font(t.small).color(p.text2).wrap()),
        );
    }

    // -------------------------------------------------------------------------
    // Dialogs
    // -------------------------------------------------------------------------

    // 1. New page dialog.
    if let Some(dialog) = ui.new_page.as_ref() {
        let trimmed = dialog.subject.text.trim();
        let can_submit = !trimmed.is_empty() && unavailable.is_none();
        let desc = unavailable
            .clone()
            .unwrap_or_else(|| "Aiden adds the request to your chat so you can review and send it.".to_owned());
        let opener_cancel = dialog.opener_key.clone();
        let submit_subject = dialog.subject.text.clone();
        let submit_disabled = !can_submit;
        let enter_disabled = !can_submit;
        let enter_subject = dialog.subject.text.clone();

        let mut suggestions = row().key("artifacts-new-page-suggestions").role("group").label("Suggestions").gap(S1);
        for idea in WORKSPACE_ARTIFACT_PAGE_IDEAS {
            let subj = idea.subject;
            suggestions = suggestions.child(
                Button::<H>::new(format!("artifacts-idea-{}", idea.label), format!("Use: {}", idea.label))
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(theme.reduced_motion)
                    .on_press(move |h, tx| {
                        if let Some(d) = h.artifacts_ui_mut().new_page.as_mut() {
                            d.subject = text_edit(subj);
                        }
                        tx.focus("artifacts-new-page-input", false);
                    })
                    .build(p, t),
            );
        }

        let confirm_btn = Button::<H>::new("artifacts-new-page-confirm", "Draft in chat")
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(submit_disabled)
            .reduced(theme.reduced_motion)
            .on_press(move |h, tx| {
                if submit_disabled {
                    return;
                }
                let req = workspace_artifact_new_page_request(&submit_subject);
                if req.is_empty() {
                    return;
                }
                h.artifacts_ui_mut().new_page = None;
                h.artifacts_draft_new_page(&req, tx);
                if let Some(composer_key) = h.artifacts_composer_focus_key().map(str::to_owned) {
                    tx.focus(&composer_key, false);
                }
            })
            .build(p, t);

        let cancel_btn = Button::<H>::new("artifacts-new-page-cancel", "Cancel")
            .variant(Variant::Filled)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
            .on_press(move |h, tx| {
                h.artifacts_ui_mut().new_page = None;
                if let Some(opener) = opener_cancel.as_deref() {
                    tx.focus(opener, false);
                }
            })
            .build(p, t);

        root = root.child(
            col()
                .key("artifacts-new-page-dialog")
                .role("dialog")
                .label("New page")
                .description(desc.clone())
                .w_full()
                .gap(S2)
                .padding(S3)
                .radius(RADII.card)
                .fill(p.popover)
                .child(text("New page").font(t.strong).color(p.text))
                .child(text(desc).key("artifacts-new-page-desc").font(t.small).color(p.text2).wrap())
                .child(
                    text_input(&dialog.subject, t.regular)
                        .key("artifacts-new-page-input")
                        .label("What should it show?")
                        .single_line()
                        .placeholder("What should it show?", p.text3)
                        .caret(p.text, p.list_selection)
                        .color(p.text)
                        .w_full()
                        .h(32.0)
                        .px(S2)
                        .radius(RADII.control)
                        .fill(p.input)
                        .border(1.0, p.border_field)
                        .on_edit(|h: &mut H| {
                            &mut h
                                .artifacts_ui_mut()
                                .new_page
                                .get_or_insert_with(|| NewPageDialog { subject: TextEdit::default(), opener_key: None })
                                .subject
                        })
                        .on_input_key(move |h: &mut H, k: &KeyEvent, tx: &mut Tx| {
                            if k.key == Key::Enter {
                                if !enter_disabled {
                                    let req = workspace_artifact_new_page_request(&enter_subject);
                                    if !req.is_empty() {
                                        h.artifacts_ui_mut().new_page = None;
                                        h.artifacts_draft_new_page(&req, tx);
                                        if let Some(composer_key) = h.artifacts_composer_focus_key().map(str::to_owned)
                                        {
                                            tx.focus(&composer_key, false);
                                        }
                                    }
                                }
                                return true;
                            }
                            false
                        }),
                )
                .child(suggestions)
                .child(row().gap(S2).child(cancel_btn).child(confirm_btn)),
        );
    }

    // 2. Command approval dialog (`Review…`).
    if let Some(dialog) = ui.approve.as_ref() {
        let changed = current_view.is_none_or(|v| v.artifact.id != dialog.artifact_id || v.digest != dialog.digest);
        let ws_a = ws_id.clone();
        let art_a = dialog.artifact_id.clone();
        let dig_a = dialog.digest.clone();
        let mut body = col()
            .key("artifacts-approve-dialog")
            .role("dialog")
            .label(format!("Allow commands for {}", dialog.title))
            .w_full()
            .gap(S2)
            .padding(S3)
            .radius(RADII.card)
            .fill(p.popover)
            .child(text(format!("Allow commands for \u{201c}{}\u{201d}?", dialog.title)).font(t.strong).color(p.text));
        for (i, entry) in dialog.commands.iter().enumerate() {
            body = body.child(
                row()
                    .key(format!("artifacts-approve-cmd-{i}"))
                    .gap(S2)
                    .child(text(entry.label.clone()).font(t.small).color(p.text2))
                    .child(text(entry.command.clone()).font(t.code).color(p.text)),
            );
        }
        if changed {
            body = body.child(
                row()
                    .key("artifacts-approve-changed")
                    .role("alert")
                    .padding(S2)
                    .radius(RADII.card)
                    .fill(p.status[Tone::Warning as usize].surface)
                    .child(
                        text("This page changed while you were reading. Close and review it again.")
                            .font(t.small)
                            .color(p.status[Tone::Warning as usize].ink)
                            .wrap(),
                    ),
            );
        }
        body = body.child(
            row()
                .gap(S2)
                .child(
                    Button::<H>::new("artifacts-approve-cancel", "Cancel")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(|h, _tx| h.artifacts_ui_mut().approve = None)
                        .build(p, t),
                )
                .child(
                    Button::<H>::new("artifacts-approve-allow", "Allow")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .disabled(changed)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, _tx| {
                            if changed {
                                return;
                            }
                            h.artifacts_ui_mut().approve = None;
                            h.artifacts_approve(&ws_a, &art_a, &dig_a);
                        })
                        .build(p, t),
                ),
        );
        root = root.child(body);
    }

    // 3. Action confirmation dialog (`run()` under Ask).
    if let Some(dialog) = ui.confirm_action.as_ref() {
        let changed = current_view.is_none_or(|v| v.artifact.id != dialog.artifact_id || v.digest != dialog.digest);
        let ws_r = ws_id.clone();
        let art_r = dialog.artifact_id.clone();
        let act_r = dialog.action_name.clone();
        let args_r = dialog.args.clone();
        let dig_r = dialog.digest.clone();
        let mut body = col()
            .key("artifacts-action-dialog")
            .role("dialog")
            .label(dialog.label.clone())
            .w_full()
            .gap(S2)
            .padding(S3)
            .radius(RADII.card)
            .fill(p.popover)
            .child(text(dialog.label.clone()).font(t.strong).color(p.text))
            .child(text(dialog.command_preview.clone()).font(t.code).color(p.text));
        if changed {
            body = body.child(
                row()
                    .key("artifacts-action-changed")
                    .role("alert")
                    .padding(S2)
                    .radius(RADII.card)
                    .fill(p.status[Tone::Warning as usize].surface)
                    .child(
                        text("This page changed while you were reading. Close and try again.")
                            .font(t.small)
                            .color(p.status[Tone::Warning as usize].ink)
                            .wrap(),
                    ),
            );
        }
        body = body.child(
            row()
                .gap(S2)
                .child(
                    Button::<H>::new("artifacts-action-cancel", "Cancel")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(|h, _tx| h.artifacts_ui_mut().confirm_action = None)
                        .build(p, t),
                )
                .child(
                    Button::<H>::new("artifacts-action-run", "Run")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .disabled(changed)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, _tx| {
                            if changed {
                                return;
                            }
                            h.artifacts_ui_mut().confirm_action = None;
                            if let Err(err) = h.artifacts_run_action(&ws_r, &art_r, &act_r, &args_r, &dig_r) {
                                h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
                            }
                        })
                        .build(p, t),
                ),
        );
        root = root.child(body);
    }

    // 4. Delete AlertDialog.
    if let Some(dialog) = ui.delete.as_ref() {
        let ws_d = ws_id.clone();
        let art_d = dialog.artifact_id.clone();
        root = root.child(
            col()
                .key("artifacts-delete-dialog")
                .role("alertdialog")
                .label(format!("Delete \u{201c}{}\u{201d}?", dialog.title))
                .w_full()
                .gap(S2)
                .padding(S3)
                .radius(RADII.card)
                .fill(p.popover)
                .child(text(format!("Delete \u{201c}{}\u{201d}?", dialog.title)).font(t.strong).color(p.text))
                .child(
                    row()
                        .gap(S2)
                        .child(
                            Button::<H>::new("artifacts-delete-cancel", "Cancel")
                                .variant(Variant::Filled)
                                .size(Size::Small)
                                .reduced(theme.reduced_motion)
                                .on_press(|h, _tx| h.artifacts_ui_mut().delete = None)
                                .build(p, t),
                        )
                        .child(
                            Button::<H>::new("artifacts-delete-confirm", "Delete")
                                .variant(Variant::Destructive)
                                .size(Size::Small)
                                .reduced(theme.reduced_motion)
                                .on_press(move |h, _tx| {
                                    h.artifacts_ui_mut().delete = None;
                                    h.artifacts_delete(&ws_d, &art_d);
                                })
                                .build(p, t),
                        ),
                ),
        );
    }

    // 5. Earlier versions dialog.
    if let Some(dialog) = ui.history.as_ref() {
        let ws_ref = ws.as_ref();
        let mut body = col()
            .key("artifacts-history-dialog")
            .role("dialog")
            .label(format!("Earlier versions of \u{201c}{}\u{201d}", dialog.title))
            .w_full()
            .gap(S2)
            .padding(S3)
            .radius(RADII.card)
            .fill(p.popover)
            .child(text(format!("Earlier versions of \u{201c}{}\u{201d}", dialog.title)).font(t.strong).color(p.text));
        if dialog.entries.is_empty() {
            body = body.child(
                text(format!(
                    "No earlier versions yet. Aiden keeps the last {} versions of a page.",
                    WORKSPACE_ARTIFACT_LIMITS.history
                ))
                .font(t.small)
                .color(p.text2)
                .wrap(),
            );
        } else {
            let mut list = col().key("artifacts-history-list").role("list").label("Earlier versions").gap(S1_5);
            for entry in &dialog.entries {
                let waits = workspace_artifact_revision_waits_for_approval(entry, Some(&ws_ref));
                let ws_res = ws_id.clone();
                let art_res = dialog.artifact_id.clone();
                let rev = entry.revision;
                let busy = dialog.restoring_revision == Some(rev);
                let mut item = row()
                    .key(format!("artifacts-history-rev-{rev}"))
                    .role("listitem")
                    .w_full()
                    .items_center()
                    .gap(S2)
                    .child(text(format!("Revision {rev}")).font(t.small).color(p.text));
                if entry.title != dialog.title {
                    item =
                        item.child(text(format!("Named \u{201c}{}\u{201d}", entry.title)).font(t.small).color(p.text2));
                }
                if waits {
                    item = item.child(
                        text("Different commands \u{2014} needs allowing again")
                            .font(t.small)
                            .color(p.status[Tone::Warning as usize].ink),
                    );
                }
                let btn_text = if busy { "Restoring\u{2026}" } else { "Restore" };
                item = item.child(
                    Button::<H>::new(format!("artifacts-restore-rev-{rev}"), btn_text)
                        .aria_label(format!("Restore revision {rev}"))
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(busy)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, _tx| {
                            if let Some(d) = h.artifacts_ui_mut().history.as_mut() {
                                d.restoring_revision = Some(rev);
                                d.error = None;
                            }
                            match h.artifacts_restore(&ws_res, &art_res, rev) {
                                Ok(true) => {
                                    if h.artifacts_ui().history.as_ref().is_some_and(|d| d.artifact_id == art_res) {
                                        h.artifacts_ui_mut().history = None;
                                    }
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    let clean = strip_ipc_error_prefix(&err).to_owned();
                                    if let Some(d) = h.artifacts_ui_mut().history.as_mut()
                                        && d.artifact_id == art_res
                                    {
                                        d.restoring_revision = None;
                                        d.error = Some(clean.clone());
                                    }
                                    h.artifacts_ui_mut().notice = Some(clean);
                                }
                            }
                        })
                        .build(p, t),
                );
                list = list.child(item);
            }
            body = body.child(list);
        }
        if let Some(err) = dialog.error.as_deref() {
            body = body.child(text(err.to_owned()).font(t.small).color(p.status[Tone::Red as usize].ink).wrap());
        }
        body = body.child(
            Button::<H>::new("artifacts-history-close", "Close")
                .variant(Variant::Filled)
                .size(Size::Small)
                .reduced(theme.reduced_motion)
                .on_press(|h, _tx| h.artifacts_ui_mut().history = None)
                .build(p, t),
        );
        root = root.child(body);
    }

    // 6. Import preview dialog.
    if let Some(dialog) = ui.import_preview.as_ref() {
        let ws_ref = ws.as_ref();
        let access = workspace_artifact_import_access(Some(&ws_ref));
        let (file_note, command_note, confirm_label) =
            import_preview_copy(access, dialog.shell_sources, dialog.interval_seconds);
        let ws_c = ws_id.clone();
        let tok_c = dialog.token.clone();
        let ws_x = ws_id.clone();
        let tok_x = dialog.token.clone();
        let opener_x = dialog.opener_key.clone();

        let mut body = col()
            .key("artifacts-import-dialog")
            .role("dialog")
            .label(format!("Import \u{201c}{}\u{201d}?", dialog.title))
            .w_full()
            .mt(S2)
            .gap(S2)
            .padding(S3)
            .radius(RADII.card)
            .border(1.0, p.separator)
            .fill(p.popover);
        for sh in p.elevation.dialog {
            body = body.box_shadow(aiden_ui::pal::to_shadow(sh));
        }
        body = body
            .child(text(format!("Import \u{201c}{}\u{201d}?", dialog.title)).font(t.strong).color(p.text))
            .child(text(format!("Adds this page to {}.", ws.name)).font(t.small).color(p.text2));

        if let Some(desc) = dialog.description.as_deref() {
            body = body.child(text(format!("The file describes it as: {desc}")).font(t.small).color(p.text2).wrap());
        }
        if !dialog.commands.is_empty() {
            let mut cmd_list = col().key("artifacts-import-commands").role("list").label("Commands").gap(S1);
            for (i, entry) in dialog.commands.iter().enumerate() {
                cmd_list = cmd_list.child(
                    row()
                        .key(format!("artifacts-import-cmd-{i}"))
                        .role("listitem")
                        .child(text(format!("{}{}", entry.label, entry.command)).font(t.small).color(p.text)),
                );
            }
            body = body.child(cmd_list).child(text(command_note).font(t.small).color(p.text2));
        }
        if !dialog.files.is_empty() {
            let mut file_list = col().key("artifacts-import-files").role("list").label("Files").gap(S1);
            for (i, path) in dialog.files.iter().enumerate() {
                file_list = file_list.child(
                    row()
                        .key(format!("artifacts-import-file-{i}"))
                        .role("listitem")
                        .child(text(path.clone()).font(t.code).color(p.text)),
                );
            }
            body = body.child(file_list).child(text(file_note).font(t.small).color(p.text2));
        }
        body = body.child(
            row()
                .gap(S2)
                .child(
                    Button::<H>::new("artifacts-import-cancel", "Cancel")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| {
                            h.artifacts_ui_mut().import_preview = None;
                            h.artifacts_import_discard(&ws_x, &tok_x);
                            if let Some(opener) = opener_x.as_deref() {
                                tx.focus(opener, false);
                            }
                        })
                        .build(p, t),
                )
                .child(
                    Button::<H>::new("artifacts-import-confirm", confirm_label)
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| {
                            h.artifacts_ui_mut().import_preview = None;
                            match h.artifacts_import_confirm(&ws_c, &tok_c) {
                                Ok(Some(new_id)) => h.artifacts_select(&new_id, tx),
                                Ok(None) => {}
                                Err(err) => {
                                    h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
                                }
                            }
                        })
                        .build(p, t),
                ),
        );
        root = root.child(body);
    }

    // 7. Rename dialog.
    if let Some(dialog) = ui.rename.as_ref() {
        let ws_n = ws_id.clone();
        let art_n = dialog.artifact_id.clone();
        let next_title = dialog.value.text.clone();
        let mut rename_card = col()
            .key("artifacts-rename-dialog")
            .role("dialog")
            .label("Rename page")
            .w_full()
            .mt(S2)
            .gap(S2)
            .padding(S3)
            .radius(RADII.card)
            .border(1.0, p.separator)
            .fill(p.popover);
        for sh in p.elevation.dialog {
            rename_card = rename_card.box_shadow(aiden_ui::pal::to_shadow(sh));
        }
        root = root.child(
            rename_card
                .child(
                    text_input(&dialog.value, t.regular)
                        .key("artifacts-rename-input")
                        .label("Page title")
                        .single_line()
                        .caret(p.text, p.list_selection)
                        .color(p.text)
                        .w_full()
                        .h(32.0)
                        .px(S2)
                        .radius(RADII.control)
                        .fill(p.input)
                        .border(1.0, p.border_field)
                        .on_edit(|h: &mut H| {
                            &mut h
                                .artifacts_ui_mut()
                                .rename
                                .get_or_insert_with(|| PendingRenameDialog {
                                    artifact_id: String::new(),
                                    value: TextEdit::default(),
                                })
                                .value
                        }),
                )
                .child(
                    row()
                        .gap(S2)
                        .child(
                            Button::<H>::new("artifacts-rename-cancel", "Cancel")
                                .variant(Variant::Filled)
                                .size(Size::Small)
                                .reduced(theme.reduced_motion)
                                .on_press(|h, _tx| h.artifacts_ui_mut().rename = None)
                                .build(p, t),
                        )
                        .child(
                            Button::<H>::new("artifacts-rename-save", "Save")
                                .variant(Variant::Accent)
                                .size(Size::Small)
                                .reduced(theme.reduced_motion)
                                .on_press(move |h, _tx| {
                                    h.artifacts_ui_mut().rename = None;
                                    if let Err(err) = h.artifacts_rename(&ws_n, &art_n, &next_title) {
                                        h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
                                    }
                                })
                                .build(p, t),
                        ),
                ),
        );
    }

    root
}

/// `Actions for <title>` (`artifacts-panel.tsx` `DropdownMenuContent align="end" className="w-56"`):
/// Ask Aiden to change this, Rename…, Earlier versions… | Export page…, Import page… | Delete….
fn artifact_actions_menu<H: ArtifactsPanelHost + 'static>(
    view: &WorkspaceArtifactView,
    ws_id: &str,
    trigger_key: &str,
    highlighted: Option<usize>,
    theme: &MarkdownTheme,
) -> El {
    use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, MenuTone, menu};
    let entries = vec![
        MenuEntry::item(MenuItem::new("ask", "Ask Aiden to change this").icon(&lucide::MESSAGE_SQUARE_PLUS)),
        MenuEntry::item(MenuItem::new("rename", "Rename\u{2026}").icon(&lucide::PENCIL)),
        MenuEntry::item(MenuItem::new("history", "Earlier versions\u{2026}").icon(&lucide::HISTORY)),
        MenuEntry::Separator,
        MenuEntry::item(MenuItem::new("export", "Export page\u{2026}").icon(&lucide::DOWNLOAD)),
        MenuEntry::item(MenuItem::new("import", "Import page\u{2026}").icon(&lucide::UPLOAD)),
        MenuEntry::Separator,
        MenuEntry::item(MenuItem::new("delete", "Delete\u{2026}").icon(&lucide::TRASH_2).tone(MenuTone::Red)),
    ];
    let label = format!("Actions for {}", view.artifact.visual.title);
    let view = view.clone();
    let ws_id = ws_id.to_owned();
    let trigger = trigger_key.to_owned();
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
            {
                let ui = h.artifacts_ui_mut();
                ui.menu_open = false;
                ui.menu_highlighted = None;
            }
            let art_id = view.artifact.id.clone();
            let title = view.artifact.visual.title.clone();
            match id {
                "ask" => {
                    h.artifacts_ask_aiden(&view, tx);
                    // After Ask Aiden, focus follows the request to the message box.
                    if let Some(composer_key) = h.artifacts_composer_focus_key().map(str::to_owned) {
                        tx.focus(&composer_key, false);
                    } else {
                        tx.focus(&trigger, false);
                    }
                }
                "rename" => {
                    h.artifacts_ui_mut().rename =
                        Some(PendingRenameDialog { artifact_id: art_id, value: text_edit(title) });
                }
                "history" => match h.artifacts_history(&ws_id, &art_id) {
                    Ok(entries) => {
                        h.artifacts_ui_mut().history = Some(HistoryDialog {
                            artifact_id: art_id,
                            title,
                            entries,
                            restoring_revision: None,
                            error: None,
                        });
                    }
                    Err(err) => {
                        h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&err).to_owned());
                    }
                },
                "export" => h.artifacts_export_page(&ws_id, &art_id, tx),
                "import" => h.artifacts_start_import(&ws_id, Some(trigger.clone()), tx),
                "delete" => {
                    h.artifacts_ui_mut().delete = Some(PendingDeleteDialog { artifact_id: art_id, title });
                }
                _ => {}
            }
        }),
        highlight: std::rc::Rc::new(|h: &mut H, row: Option<usize>| h.artifacts_ui_mut().menu_highlighted = row),
        dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
            let ui = h.artifacts_ui_mut();
            ui.menu_open = false;
            ui.menu_highlighted = None;
        }),
    };
    let motion = aiden_ui::Motion::new(theme.reduced_motion);
    // Radix labels the content by its trigger; `w-56` is 224 pt.
    menu("artifacts-menu", trigger_key, &entries, highlighted, handlers, &motion, &theme.pal, &theme.ty)
        .label(label)
        .w(224.0)
        .anchored(trigger_key.to_owned(), rune::Side::Bottom, rune::Align::End, 6.0)
}

/// Environment-panel controller for the Artifacts tab (`EnvironmentPanelProvider` artifacts slice):
/// - reveals the tab and selects the new page when created in the active chat;
/// - closes the tab when the last page is deleted (unless explicitly opened empty);
/// - preserves a restored Artifacts tab while workspaces load or when list reading fails.
#[derive(Debug, Clone, Default)]
pub struct ArtifactsTabController {
    pub tools_open: bool,
    pub active_tab: String,
    pub open_tabs: Vec<String>,
    pub selected_artifact_id: Option<String>,
    pub active_chat_id: Option<String>,
    pub active_workspace_id: Option<String>,
    pub opened_empty: bool,
    pub artifacts: ArtifactsState,
}

impl ArtifactsTabController {
    /// Sets the active chat and workspace.
    pub fn set_active_chat(&mut self, chat_id: Option<String>, workspace_id: Option<String>) {
        if self.active_workspace_id != workspace_id {
            self.opened_empty = false;
        }
        self.active_chat_id = chat_id;
        self.active_workspace_id = workspace_id;
    }

    /// Explicitly opens the Artifacts tab (from the launcher).
    pub fn open_artifacts_tab(&mut self) {
        self.tools_open = true;
        self.active_tab = "artifacts".to_owned();
        if !self.open_tabs.iter().any(|t| t == "artifacts") {
            self.open_tabs.push("artifacts".to_owned());
        }
        if self.artifacts.views.is_empty() {
            self.opened_empty = true;
        }
    }

    /// Restores a persisted Artifacts tab at launch before workspaces have loaded.
    pub fn restore_open_artifacts_tab(&mut self) {
        self.tools_open = true;
        self.active_tab = "artifacts".to_owned();
        if !self.open_tabs.iter().any(|t| t == "artifacts") {
            self.open_tabs.push("artifacts".to_owned());
        }
    }

    /// Applies a loaded list result (or error) for `workspace_id`.
    pub fn apply_list_result(&mut self, workspace_id: &str, result: Result<Vec<WorkspaceArtifactView>, String>) {
        self.artifacts.workspace_id = Some(workspace_id.to_owned());
        self.artifacts.loaded = true;
        match result {
            Ok(views) => {
                let had_error = self.artifacts.error.is_some();
                self.artifacts.error = None;
                self.artifacts.views = views;
                if self.artifacts.views.is_empty() && had_error && self.open_tabs.iter().any(|t| t == "artifacts") {
                    self.opened_empty = true;
                }
            }
            Err(err) => {
                self.artifacts.error = Some(err);
            }
        }
    }

    /// Applies a `workspaces:artifacts-changed` notification together with the refreshed list.
    pub fn on_changed(&mut self, event: &WorkspaceArtifactsChangedEvent, views: Vec<WorkspaceArtifactView>) {
        if self.active_workspace_id.as_deref() != Some(event.workspace_id.as_str()) {
            return;
        }
        self.artifacts.workspace_id = Some(event.workspace_id.clone());
        self.artifacts.loaded = true;
        self.artifacts.error = None;
        self.artifacts.views = views;

        if reveals_workspace_artifact(event, self.active_chat_id.as_deref(), self.active_workspace_id.as_deref()) {
            self.tools_open = true;
            self.active_tab = "artifacts".to_owned();
            if !self.open_tabs.iter().any(|t| t == "artifacts") {
                self.open_tabs.push("artifacts".to_owned());
            }
            self.selected_artifact_id = Some(event.artifact_id.clone());
            self.opened_empty = false;
            return;
        }

        if event.reason == WorkspaceArtifactChangeReason::Deleted
            && self.artifacts.views.is_empty()
            && !self.opened_empty
        {
            self.open_tabs.retain(|t| t != "artifacts");
            if self.active_tab == "artifacts" {
                self.active_tab = self.open_tabs.first().cloned().unwrap_or_else(|| "new-tab".to_owned());
            }
            self.selected_artifact_id = None;
        }
    }

    /// Whether the Workspace Tool Launcher offers the Artifacts entry (`artifacts` prop).
    pub fn launcher_offers_artifacts(&self) -> bool {
        self.artifacts.loaded && self.artifacts.workspace_id == self.active_workspace_id
    }
}

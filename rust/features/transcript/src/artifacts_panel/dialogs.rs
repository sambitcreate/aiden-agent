//! The panel's dialogs (`Dialog` and `AlertDialog` in `renderer/components/artifacts-panel.tsx`).
//! They stand over the whole window, so the host mounts them above everything else.

use aiden_artifacts::types::{WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactCommandEntry, WorkspaceArtifactView};
use aiden_artifacts::view::{
    WORKSPACE_ARTIFACT_PAGE_IDEAS, pick_workspace_artifact, workspace_artifact_import_access,
    workspace_artifact_new_page_request, workspace_artifact_revision_waits_for_approval,
};
use aiden_markdown::MarkdownTheme;
use aiden_shared::relative_time::format_relative_time;
use aiden_theme::generated::RADII;
use aiden_ui::Motion;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::input_with;
use aiden_ui::components::overlay::{
    AlertFrame, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog, dialog,
};
use aiden_ui::pal::Tone;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row, text};

use super::view::{NEW_PAGE_INPUT, callout, small};
use super::{
    ArtifactAction, ArtifactsPanelHost, ArtifactsWorkspace, HistoryDialog, ImportPreviewDialog, NewPageDialog,
    PendingActionDialog, PendingApprovalDialog, PendingDeleteDialog, PendingRenameDialog, import_preview_copy, running,
    text_edit,
};
use crate::visuals::strip_ipc_error_prefix;

pub(super) const RENAME_INPUT: &str = "artifacts-rename-input";

/// What every dialog is drawn with.
struct Look<'a> {
    theme: &'a MarkdownTheme,
    viewport: (f32, f32),
}

/// An open dialog whose focus goes back to `opener`.
fn open_state(opener: Option<&str>) -> DialogState {
    let mut state = DialogState::new();
    state.open = true;
    state.opener = opener.map(str::to_owned);
    state
}

impl Look<'_> {
    #[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
    fn dialog<H: 'static>(
        &self,
        key: &str,
        title: &str,
        description: Option<&str>,
        size: DialogSize,
        opener: Option<&str>,
        body: El,
        footer: El,
        dismiss: impl Fn(&mut H, &mut Tx) + 'static,
    ) -> El {
        let frame = DialogFrame { key, title, description, size, layer: DialogLayer::Modal, viewport: self.viewport };
        let state = open_state(opener);
        let motion = Motion::new(self.theme.reduced_motion);
        dialog(frame, &state, body, Some(footer), dismiss, &motion, &self.theme.pal, &self.theme.ty)
    }

    fn button<H: 'static>(&self, key: &str, label: &str, variant: Variant) -> Button<H> {
        Button::<H>::new(key, label).variant(variant).reduced(self.theme.reduced_motion)
    }

    /// The footer: Cancel, then the action.
    fn footer<H: 'static>(
        &self,
        cancel: (&str, impl Fn(&mut H, &mut Tx) + 'static),
        action: (&str, &str, Variant, bool),
        run: impl Fn(&mut H, &mut Tx) + 'static,
    ) -> El {
        let (p, t) = (&self.theme.pal, &self.theme.ty);
        let (key, label, variant, disabled) = action;
        row()
            .gap(8.0)
            .child(self.button::<H>(cancel.0, "Cancel", Variant::Filled).on_press(cancel.1).build(p, t))
            .child(self.button::<H>(key, label, variant).disabled(disabled).on_press(run).build(p, t))
    }

    fn mono(&self, words: &str) -> El {
        text(words.to_owned()).font(self.theme.ty.small.mono()).color(self.theme.pal.text).wrap()
    }

    /// `rounded-card bg-well p-3`.
    fn card(&self) -> El {
        col().w_full().min_w(0.0).radius(RADII.card).fill(self.theme.pal.well).padding(12.0)
    }

    /// `ArtifactCommandList`: each command, labelled and verbatim, as the person allows it.
    fn commands(&self, key: &str, commands: &[WorkspaceArtifactCommandEntry]) -> El {
        let mut list = col().key(format!("{key}s")).role("list").label("Commands").w_full().gap(8.0);
        for (i, entry) in commands.iter().enumerate() {
            let name = text(entry.label.clone()).font(self.theme.ty.small_strong).color(self.theme.pal.text).wrap();
            list = list.child(
                self.card()
                    .key(format!("{key}-{i}"))
                    .role("listitem")
                    .gap(4.0)
                    .child(name)
                    .child(self.mono(&entry.command)),
            );
        }
        list
    }

    fn changed(&self, key: &str, words: &str) -> El {
        callout(key, true, self.theme).role("alert").child(small(words, self.theme))
    }
}

/// The dialog the panel has open. `viewport` is the window's size.
pub fn artifacts_panel_dialogs<H: ArtifactsPanelHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Vec<El> {
    let look = Look { theme, viewport };
    let state = host.artifacts_state();
    let Some(ws) = host.artifacts_workspace() else { return Vec::new() };
    if !state.loaded || state.workspace_id.as_deref() != Some(ws.id.as_str()) {
        return Vec::new();
    }
    let active = pick_workspace_artifact(&state.views, host.artifacts_selected_id());
    let view = active.and_then(|id| state.views.iter().find(|view| view.artifact.id == id));
    // What a dialog shows is what was there when it opened; an allowed or pressed command must
    // still be that one.
    let changed = |page: &str, digest: &str| view.is_none_or(|v| v.artifact.id != page || v.digest != digest);
    let ui = host.artifacts_ui();
    let mut out = Vec::new();
    if let Some(dialog) = &ui.new_page {
        out.push(new_page(host, dialog, &look));
    }
    if let Some(dialog) = &ui.approve {
        out.push(approve::<H>(ws, dialog, changed(&dialog.artifact_id, &dialog.digest), &look));
    }
    if let Some(dialog) = &ui.confirm_action {
        out.push(confirm_action::<H>(ws, dialog, changed(&dialog.artifact_id, &dialog.digest), &look));
    }
    if let Some(dialog) = &ui.delete {
        out.push(delete::<H>(ws, dialog, &look));
    }
    if let Some(dialog) = &ui.history {
        out.push(history(host, ws, dialog, view, &look));
    }
    if let Some(dialog) = &ui.import_preview {
        out.push(import_preview::<H>(ws, dialog, &look));
    }
    if let Some(dialog) = &ui.rename {
        out.push(rename(host, ws, dialog, &look));
    }
    out
}

/// `NewArtifactPageDialog`: what the page should show, drafted into the chat's message box.
fn new_page<H: ArtifactsPanelHost + 'static>(host: &H, dialog: &NewPageDialog, look: &Look<'_>) -> El {
    let (p, t) = (&look.theme.pal, &look.theme.ty);
    let unavailable = host.artifacts_new_page_unavailable();
    let description =
        unavailable.unwrap_or("Aiden adds the request to your chat\u{2019}s message box. Review it there, then send.");
    let request = workspace_artifact_new_page_request(&dialog.subject.text);
    let disabled = request.is_empty() || unavailable.is_some();
    let draft = move |h: &mut H, tx: &mut Tx| {
        if disabled {
            return;
        }
        h.artifacts_ui_mut().new_page = None;
        h.artifacts_draft_new_page(&request, tx);
        if let Some(composer) = h.artifacts_composer_focus_key().map(str::to_owned) {
            tx.focus(&composer, false);
        }
    };
    let opener = dialog.opener_key.clone();
    let cancel = move |h: &mut H, tx: &mut Tx| {
        h.artifacts_ui_mut().new_page = None;
        if let Some(opener) = opener.as_deref() {
            tx.focus(opener, false);
        }
    };
    let enter = draft.clone();
    let input = input_with(
        NEW_PAGE_INPUT,
        "What should it show?",
        None,
        &dialog.subject,
        "For example, failing tests on this branch",
        host.artifacts_ui().field_focused,
        false,
        |h: &mut H| {
            let blank = || NewPageDialog { subject: TextEdit::default(), opener_key: None };
            &mut h.artifacts_ui_mut().new_page.get_or_insert_with(blank).subject
        },
        |h: &mut H, focused, _tx| h.artifacts_ui_mut().field_focused = focused,
        submit_on_enter(enter),
        p,
        t,
    );
    let mut ideas =
        row().key("artifacts-new-page-suggestions").role("group").label("Suggestions").w_full().flex_wrap().gap(8.0);
    for idea in WORKSPACE_ARTIFACT_PAGE_IDEAS {
        ideas = ideas.child(
            look.button::<H>(&format!("artifacts-idea-{}", idea.label), idea.label, Variant::Muted)
                .aria_label(format!("Use: {}", idea.label))
                .size(Size::Small)
                .on_press(|h, tx| {
                    if let Some(dialog) = h.artifacts_ui_mut().new_page.as_mut() {
                        dialog.subject = text_edit(idea.subject);
                    }
                    tx.focus(NEW_PAGE_INPUT, false);
                })
                .build(p, t),
        );
    }
    let body = col()
        .w_full()
        .child(text("What should it show?").font(t.regular).color(p.text))
        .child(input.mt(6.0))
        .child(ideas.mt(12.0));
    let footer = look.footer(
        ("artifacts-new-page-cancel", cancel.clone()),
        ("artifacts-new-page-confirm", "Draft in chat", Variant::Accent, disabled),
        draft,
    );
    let opener = dialog.opener_key.as_deref();
    let size = DialogSize::Default;
    look.dialog("artifacts-new-page-dialog", "New page", Some(description), size, opener, body, footer, cancel)
}

/// `submitOnEnter`.
fn submit_on_enter<H>(run: impl Fn(&mut H, &mut Tx)) -> impl Fn(&mut H, &KeyEvent, &mut Tx) -> bool {
    move |h, key, tx| {
        let enter = key.key == Key::Enter;
        if enter {
            run(h, tx);
        }
        enter
    }
}

/// Allow these commands: exactly the ones shown (`ArtifactAccessNotice`'s dialog).
fn approve<H: ArtifactsPanelHost + 'static>(
    ws: &ArtifactsWorkspace,
    dialog: &PendingApprovalDialog,
    changed: bool,
    look: &Look<'_>,
) -> El {
    let mut body = col().w_full().gap(12.0);
    if changed {
        body = body.child(look.changed(
            "artifacts-approve-changed",
            "This page\u{2019}s commands changed while you were reading. Close this and review them again.",
        ));
    }
    let body = body.child(look.commands("artifacts-approve-cmd", &dialog.commands));
    let (workspace, page, digest) = (ws.id.clone(), dialog.artifact_id.clone(), dialog.digest.clone());
    let close = |h: &mut H, _tx: &mut Tx| h.artifacts_ui_mut().approve = None;
    let footer = look.footer(
        ("artifacts-approve-cancel", close),
        ("artifacts-approve-allow", "Allow", Variant::Accent, changed),
        move |h: &mut H, _tx| {
            h.artifacts_ui_mut().approve = None;
            h.artifacts_approve(&workspace, &page, &digest);
        },
    );
    let description = format!(
        "\u{201c}{}\u{201d} runs these in {} when it refreshes or you press its buttons. Changing any of them asks \
         again.",
        dialog.title, ws.name
    );
    let opener = Some("artifacts-review-btn");
    let title = "Allow these commands?";
    look.dialog("artifacts-approve-dialog", title, Some(&description), DialogSize::Large, opener, body, footer, close)
}

/// A page's button under Ask: the exact command, before it runs.
fn confirm_action<H: ArtifactsPanelHost + 'static>(
    ws: &ArtifactsWorkspace,
    dialog: &PendingActionDialog,
    changed: bool,
    look: &Look<'_>,
) -> El {
    let mut body = col().w_full().gap(12.0);
    if changed {
        body = body.child(look.changed(
            "artifacts-action-changed",
            "This page changed after you pressed the button. Close this and press it again.",
        ));
    }
    let body = body.child(look.card().child(look.mono(&dialog.command_preview)));
    let action = ArtifactAction {
        workspace_id: ws.id.clone(),
        artifact_id: dialog.artifact_id.clone(),
        name: dialog.action_name.clone(),
        label: dialog.label.clone(),
        args: dialog.args.clone(),
        digest: dialog.digest.clone(),
    };
    let close = |h: &mut H, _tx: &mut Tx| h.artifacts_ui_mut().confirm_action = None;
    let footer = look.footer(
        ("artifacts-action-cancel", close),
        ("artifacts-action-run", "Run", Variant::Accent, changed),
        move |h: &mut H, _tx| {
            h.artifacts_ui_mut().confirm_action = None;
            running::start_action(h, action.clone());
        },
    );
    let title = format!("{}?", dialog.label);
    let description = format!("This runs in {}:", ws.name);
    look.dialog("artifacts-action-dialog", &title, Some(&description), DialogSize::Large, None, body, footer, close)
}

/// `DeleteArtifactDialog`.
fn delete<H: ArtifactsPanelHost + 'static>(
    ws: &ArtifactsWorkspace,
    dialog: &PendingDeleteDialog,
    look: &Look<'_>,
) -> El {
    let (workspace, page) = (ws.id.clone(), dialog.artifact_id.clone());
    let close = |h: &mut H, _tx: &mut Tx| h.artifacts_ui_mut().delete = None;
    let footer = look.footer(
        ("artifacts-delete-cancel", close),
        ("artifacts-delete-confirm", "Delete", Variant::Destructive, false),
        move |h: &mut H, _tx| {
            h.artifacts_ui_mut().delete = None;
            h.artifacts_delete(&workspace, &page);
        },
    );
    let title = format!("Delete \u{201c}{}\u{201d}?", dialog.title);
    let frame = AlertFrame {
        key: "artifacts-delete-dialog",
        title: &title,
        description: Some(
            "The page and its saved data are removed from this workspace for every chat. Chats keep their history.",
        ),
        layer: DialogLayer::Modal,
        viewport: look.viewport,
    };
    let state = open_state(Some(&actions_opener(&dialog.artifact_id)));
    let motion = Motion::new(look.theme.reduced_motion);
    alert_dialog(frame, &state, None, footer, close, &motion, &look.theme.pal, &look.theme.ty)
}

/// The key of the button whose menu opens a page's dialogs.
fn actions_opener(page: &str) -> String {
    format!("artifacts-actions-{page}")
}

/// `ArtifactHistoryDialog`: the versions kept, newest first, each with Restore.
fn history<H: ArtifactsPanelHost + 'static>(
    host: &H,
    ws: &ArtifactsWorkspace,
    dialog: &HistoryDialog,
    view: Option<&WorkspaceArtifactView>,
    look: &Look<'_>,
) -> El {
    let (p, t) = (&look.theme.pal, &look.theme.ty);
    let mut body = col().w_full().gap(12.0);
    if let Some(error) = &dialog.error {
        body = body.child(look.changed("artifacts-history-error", error));
    }
    if dialog.entries.is_empty() {
        let kept = WORKSPACE_ARTIFACT_LIMITS.history;
        let words = format!("No earlier versions yet. Aiden keeps the last {kept} versions of a page.");
        body = body.child(text(words).font(t.small).color(p.text2).wrap());
    } else {
        let mut list = col().key("artifacts-history-list").role("list").label("Earlier versions").w_full().gap(8.0);
        for entry in &dialog.entries {
            let revision = entry.revision;
            let saved = format_relative_time(entry.saved_at as i64, host.now_ms() as i64);
            let mut about = col().min_w(0.0).grow(1.0).child(
                row()
                    .gap(4.0)
                    .child(text(format!("Revision {revision}")).font(t.small_strong).color(p.text))
                    .child(text(format!("\u{b7} {saved}")).font(t.small).color(p.text3)),
            );
            if entry.title != dialog.title {
                let named = format!("Named \u{201c}{}\u{201d}", entry.title);
                about = about.child(text(named).font(t.small).color(p.text2).truncate());
            }
            if workspace_artifact_revision_waits_for_approval(entry, Some(&ws.as_ref())) {
                let words = "Different commands \u{2014} needs allowing again";
                about = about.child(text(words).font(t.small).color(p.status(Tone::Warning).ink).wrap());
            }
            let restoring = dialog.restoring_revision == Some(revision);
            let (workspace, page) = (ws.id.clone(), dialog.artifact_id.clone());
            let label = if restoring { "Restoring\u{2026}" } else { "Restore" };
            let restore = look
                .button::<H>(&format!("artifacts-restore-rev-{revision}"), label, Variant::Filled)
                .aria_label(format!("Restore revision {revision}"))
                .size(Size::Small)
                .disabled(restoring)
                .on_press(move |h, _tx| restore_revision(h, &workspace, &page, revision))
                .build(p, t);
            let entry = row()
                .key(format!("artifacts-history-rev-{revision}"))
                .role("listitem")
                .w_full()
                .items_center()
                .gap(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .padding(12.0);
            list = list.child(entry.child(about).child(restore));
        }
        body = body.child(list);
    }
    let close = |h: &mut H, _tx: &mut Tx| h.artifacts_ui_mut().history = None;
    let footer = look.button::<H>("artifacts-history-close", "Close", Variant::Filled).on_press(close).build(p, t);
    let title = view.map_or(dialog.title.as_str(), |view| view.artifact.visual.title.as_str());
    let description = format!(
        "Restore an earlier version of \u{201c}{title}\u{201d}. It keeps its current name, and you can undo a restore \
         here too."
    );
    let opener = actions_opener(&dialog.artifact_id);
    let size = DialogSize::Default;
    let key = "artifacts-history-dialog";
    look.dialog(key, "Earlier versions", Some(&description), size, Some(&opener), body, footer, close)
}

fn restore_revision<H: ArtifactsPanelHost>(h: &mut H, workspace: &str, page: &str, revision: u64) {
    if let Some(dialog) = h.artifacts_ui_mut().history.as_mut() {
        dialog.restoring_revision = Some(revision);
        dialog.error = None;
    }
    // A restore makes a new revision of the page (`refreshAtRevision`).
    let now = h.artifacts_state().views.iter().find(|view| view.artifact.id == page);
    let next = now.map(|view| (page.to_owned(), view.artifact.revision + 1));
    h.artifacts_ui_mut().awaiting = next;
    let result = h.artifacts_restore(workspace, page, revision);
    let ui = h.artifacts_ui_mut();
    if !matches!(result, Ok(true)) {
        ui.awaiting = None;
    }
    let here = ui.history.as_ref().is_some_and(|dialog| dialog.artifact_id == page);
    match result {
        Ok(true) if here => ui.history = None,
        Ok(_) => {}
        Err(error) => {
            let words = strip_ipc_error_prefix(&error).to_owned();
            if let Some(dialog) = ui.history.as_mut().filter(|_| here) {
                dialog.restoring_revision = None;
                dialog.error = Some(words.clone());
            }
            ui.notice = Some(words);
        }
    }
}

/// `ArtifactImportDetails`: what an imported page can run and read here, before it is added.
fn import_preview<H: ArtifactsPanelHost + 'static>(
    ws: &ArtifactsWorkspace,
    dialog: &ImportPreviewDialog,
    look: &Look<'_>,
) -> El {
    let (p, t) = (&look.theme.pal, &look.theme.ty);
    let access = workspace_artifact_import_access(Some(&ws.as_ref()));
    let copy = import_preview_copy(access, dialog.shell_sources, dialog.on_open, dialog.interval_seconds);
    let mut body = col().w_full().gap(12.0);
    if let Some(description) = dialog.description.as_deref() {
        body = body.child(small(format!("The file describes it as: {description}"), look.theme));
    }
    if dialog.commands.is_empty() && dialog.files.is_empty() {
        let words = "It runs no commands and reads no workspace files.";
        body = body.child(text(words).font(t.small).color(p.text2).wrap());
    }
    if !dialog.commands.is_empty() {
        body = body
            .child(small(format!("It can run these commands in {}:", ws.name), look.theme))
            .child(look.commands("artifacts-import-command", &dialog.commands))
            .child(
                callout("artifacts-import-command-note", copy.runs, look.theme)
                    .child(small(copy.command_note, look.theme)),
            );
    }
    if !dialog.files.is_empty() {
        let mut files = col().key("artifacts-import-files").role("list").label("Files").w_full().gap(8.0);
        for (i, path) in dialog.files.iter().enumerate() {
            let card = look.card().key(format!("artifacts-import-file-{i}")).role("listitem");
            files = files.child(card.child(look.mono(path)));
        }
        body = body
            .child(small(format!("It reads these files in {}:", ws.name), look.theme))
            .child(files)
            .child(callout("artifacts-import-file-note", false, look.theme).child(small(copy.file_note, look.theme)));
    }
    let (workspace, token, opener) = (ws.id.clone(), dialog.token.clone(), dialog.opener_key.clone());
    let cancel = move |h: &mut H, tx: &mut Tx| {
        h.artifacts_ui_mut().import_preview = None;
        h.artifacts_import_discard(&workspace, &token);
        if let Some(opener) = opener.as_deref() {
            tx.focus(opener, false);
        }
    };
    let (workspace, token) = (ws.id.clone(), dialog.token.clone());
    let footer = look.footer(
        ("artifacts-import-cancel", cancel.clone()),
        ("artifacts-import-confirm", copy.confirm, Variant::Accent, false),
        move |h: &mut H, tx| {
            h.artifacts_ui_mut().import_preview = None;
            match h.artifacts_import_confirm(&workspace, &token) {
                Ok(Some(page)) => h.artifacts_select(&page, tx),
                Ok(None) => {}
                Err(error) => h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&error).to_owned()),
            }
        },
    );
    let title = format!("Import \u{201c}{}\u{201d}?", dialog.title);
    // Aiden's own words; the file's description is shown as the file's, above.
    let description = format!("Adds this page to {}.", ws.name);
    let size = if dialog.commands.is_empty() { DialogSize::Default } else { DialogSize::Large };
    let opener = dialog.opener_key.as_deref();
    look.dialog("artifacts-import-dialog", &title, Some(&description), size, opener, body, footer, cancel)
}

/// `RenameArtifactDialog`.
fn rename<H: ArtifactsPanelHost + 'static>(
    host: &H,
    ws: &ArtifactsWorkspace,
    dialog: &PendingRenameDialog,
    look: &Look<'_>,
) -> El {
    let title = dialog.value.text.trim().to_owned();
    let too_long = title.encode_utf16().count() > WORKSPACE_ARTIFACT_LIMITS.title_chars;
    let disabled = title.is_empty() || too_long;
    let (workspace, page) = (ws.id.clone(), dialog.artifact_id.clone());
    let save = move |h: &mut H, _tx: &mut Tx| {
        if disabled {
            return;
        }
        h.artifacts_ui_mut().rename = None;
        if let Err(error) = h.artifacts_rename(&workspace, &page, &title) {
            h.artifacts_ui_mut().notice = Some(strip_ipc_error_prefix(&error).to_owned());
        }
    };
    let input = input_with(
        RENAME_INPUT,
        "Artifact name",
        None,
        &dialog.value,
        "",
        host.artifacts_ui().field_focused,
        false,
        |h: &mut H| {
            let blank = || PendingRenameDialog { artifact_id: String::new(), value: TextEdit::default() };
            &mut h.artifacts_ui_mut().rename.get_or_insert_with(blank).value
        },
        |h: &mut H, focused, _tx| h.artifacts_ui_mut().field_focused = focused,
        submit_on_enter(save.clone()),
        &look.theme.pal,
        &look.theme.ty,
    );
    let close = |h: &mut H, _tx: &mut Tx| h.artifacts_ui_mut().rename = None;
    let footer = look.footer(
        ("artifacts-rename-cancel", close),
        ("artifacts-rename-save", "Rename", Variant::Accent, disabled),
        save,
    );
    let opener = actions_opener(&dialog.artifact_id);
    let size = DialogSize::Default;
    let body = col().w_full().child(input);
    look.dialog("artifacts-rename-dialog", "Rename artifact", None, size, Some(&opener), body, footer, close)
}

//! Desktop wiring for chat copy/export (`aiden_chats::export`), the `/fork` turn picker dialog
//! (`renderer/components/composer.tsx`), the "Fork with summary…" dialog and `ForkSummaryCard`
//! (`renderer/components/fork-summary-card.tsx`, `renderer/main/chat-pane.tsx`).

use std::path::Path;

use aiden_chats::contracts::{MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS, parse_chat_fork_summary_v1};
use aiden_chats::export::{safe_export_file_name, write_aiden_chat_export_for_renderer};
use aiden_feature_transcript::fork_summary::{
    ForkSummary, ForkSummaryAction, ForkSummaryCardOptions, ForkSummaryFiles, ForkSummaryState,
};
use aiden_json::Value;
use aiden_markdown::MarkdownTheme;
use aiden_theme::generated::RADII;
use aiden_transcript_core::chat_copy_view::{
    ForkTurnOptions, MAX_FORK_QUERY_CODE_UNITS, filter_fork_turn_choices, fork_summary_rows, fork_turn_eligibility,
};
use aiden_transcript_core::effects::ForkPosition;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::toast::ToastKind;
use rune::{El, LiveRegion, TextEdit, Tx, col, row, text, text_input};

use crate::app::App;
use crate::hosts::kit;

/// Error shown when trying to export an unsent draft chat (`chat-pane.tsx:1820`).
pub const EXPORT_DRAFT_ERROR: &str = "Send the first message before exporting this chat.";
/// Toast shown after a successful chat export (`composer.tsx:1603`, `toast.success`).
pub const EXPORT_SUCCESS_TOAST: &str = "Aiden chat exported";
/// `chats:export` refuses a second export while one is open (`main/handlers/chats.ts`).
pub const EXPORT_BUSY_ERROR: &str = "Another chat export is already in progress.";
/// `chats:export` refuses while a reply or approval runs (`llmClient.beginChatExport`).
pub const EXPORT_LIVE_ERROR: &str = "Finish the current response or approval before exporting this chat.";
/// Composer session status while the export save dialog is open (`composer.tsx:1600`).
pub const EXPORTING_CHAT_STATUS: &str = "Exporting chat…";
/// Toast after `/copy` (`composer.tsx` `copyLatestResponse`).
pub const COPY_LATEST_TOAST: &str = "Latest response copied";
/// Toast after the title menu's Copy title (`chat-top-bar.tsx` `copyToClipboard(title, "Chat title")`).
pub const COPY_TITLE_TOAST: &str = "Chat title copied";
/// Toast after `chat.copyLink` (`chat-pane.tsx` `"Chat link copied"`).
pub const COPY_LINK_TOAST: &str = "Chat link copied";
/// Toast after "Fork with summary…" (`chat-pane.tsx` `forkWithSummary`).
pub const FORK_SUMMARY_TOAST: &str = "Forked — Aiden is summarizing the original chat";
/// Toast after "Edit in fork with summary…" (`chat-pane.tsx` `forkWithSummary`).
pub const FORK_SUMMARY_EDIT_TOAST: &str = "Forked — Aiden is summarizing the original chat. Edit your message and send";
/// Key for the `/fork` turn picker's search input.
pub const FORK_PICKER_SEARCH_KEY: &str = "fork-picker-search-input";
/// Key for the "Fork with summary…" dialog's instructions textarea.
pub const FORK_SUMMARY_INSTRUCTIONS_KEY: &str = "fork-summary-instructions-input";

/// A session slash command (`/copy`, `/export`, `/fork`) waiting for the next frame's `Tx`: the
/// composer's `run_slash_command` has none, and the clipboard, save dialog, and focus management
/// need one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingChatAction {
    /// `/copy`: the newest assistant reply with text.
    CopyLatest(String),
    /// `/export` (and the palette's / app menu's Export chat) for this chat.
    Export(String),
    /// `/fork` (and the palette's / app menu's Fork from a turn) for this chat.
    ForkPicker(String),
}

/// Open state for the `/fork` completed-turn picker dialog (`composer.tsx:4026-4120`).
#[derive(Debug, Clone, Default)]
pub struct ForkPickerState {
    pub chat_id: String,
    pub query: TextEdit,
    pub query_focused: bool,
    pub busy: bool,
    pub dialog_state: DialogState,
}

/// Open state for the "Fork with summary…" confirmation dialog (`fork-summary-card.tsx:159-202`).
#[derive(Debug, Clone)]
pub struct ForkSummaryDialogState {
    pub chat_id: String,
    pub message_id: String,
    pub position: ForkPosition,
    pub instructions: TextEdit,
    pub instructions_focused: bool,
    pub busy: bool,
    pub dialog_state: DialogState,
}

/// Desktop copy/export/fork-dialog state.
#[derive(Debug, Default)]
pub struct ChatCopyExportState {
    pub pending: Option<PendingChatAction>,
    /// `chatExportActive`: a save dialog or write is in flight.
    pub export_active: bool,
    /// Open `/fork` turn picker dialog, if any.
    pub fork_picker: Option<ForkPickerState>,
    /// Open "Fork with summary…" confirmation dialog, if any.
    pub fork_summary_dialog: Option<ForkSummaryDialogState>,
}

impl ChatCopyExportState {
    /// True while either the `/fork` picker or the "Fork with summary…" dialog is open.
    #[must_use]
    pub fn modal_open(&self) -> bool {
        self.fork_picker.is_some() || self.fork_summary_dialog.is_some()
    }
}

/// Runs a queued `/copy`, `/export`, `/fork`, or pending Find-in-chat scroll with this frame's
/// `Tx` (called from `app::poll`).
pub fn tick(app: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    if app.transcript_ui.find.pending_scroll {
        app.transcript_ui.find.scroll_to_current(tx);
        changed = true;
    }
    if let Some(action) = app.chat_copy_export.pending.take() {
        match action {
            PendingChatAction::CopyLatest(chat_id) => copy_latest_response(app, &chat_id, tx),
            PendingChatAction::Export(chat_id) => export_chat(app, &chat_id, tx),
            PendingChatAction::ForkPicker(chat_id) => open_fork_picker_for(app, &chat_id, tx),
        }
        changed = true;
    }
    changed
}

/// Whether the open chat has at least one completed turn eligible for `/fork`.
#[must_use]
pub fn has_completed_fork_turn(app: &App) -> bool {
    if app.open_chat_id().is_none() {
        return false;
    }
    let eligibility = fork_turn_eligibility(&app.transcript.messages, ForkTurnOptions { edit_in_fork: true });
    !eligibility.turns.is_empty() && !eligibility.clone_blocked
}

/// Whether duplicating the open chat is blocked by the message-count cap (`cloneBlocked`).
#[must_use]
pub fn is_clone_blocked(app: &App) -> bool {
    if app.open_chat_id().is_none() {
        return false;
    }
    fork_turn_eligibility(&app.transcript.messages, ForkTurnOptions { edit_in_fork: true }).clone_blocked
}

/// Opens the `/fork` turn picker for the open chat.
pub fn open_fork_picker(app: &mut App, tx: &mut Tx) {
    let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return };
    open_fork_picker_for(app, &chat_id, tx);
}

fn open_fork_picker_for(app: &mut App, chat_id: &str, tx: &mut Tx) {
    if app.open_chat_id() != Some(chat_id) {
        return;
    }
    if let Some(reason) = app.transcript.fork_busy_reason.clone() {
        app.toast_error_now(&format!("{reason}."), None);
        return;
    }
    let mut dialog_state = DialogState::new();
    dialog_state.open = true;
    dialog_state.sync(&mut app.shell.layers);
    app.chat_copy_export.fork_picker = Some(ForkPickerState {
        chat_id: chat_id.to_owned(),
        query: TextEdit::default(),
        query_focused: true,
        busy: false,
        dialog_state,
    });
    tx.focus(FORK_PICKER_SEARCH_KEY, false);
}

/// Closes the `/fork` turn picker and returns focus to the composer.
pub fn close_fork_picker(app: &mut App, tx: &mut Tx) {
    let Some(mut state) = app.chat_copy_export.fork_picker.take() else { return };
    state.dialog_state.open = false;
    state.dialog_state.sync(&mut app.shell.layers);
    tx.return_focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
}

/// Opens the "Fork with summary…" confirmation dialog (`ForkSummaryDialog`).
pub fn open_fork_summary_dialog(
    app: &mut App,
    chat_id: String,
    message_id: String,
    position: ForkPosition,
    tx: &mut Tx,
) {
    let mut dialog_state = DialogState::new();
    dialog_state.open = true;
    dialog_state.sync(&mut app.shell.layers);
    app.chat_copy_export.fork_summary_dialog = Some(ForkSummaryDialogState {
        chat_id,
        message_id,
        position,
        instructions: TextEdit::default(),
        instructions_focused: true,
        busy: false,
        dialog_state,
    });
    tx.focus(FORK_SUMMARY_INSTRUCTIONS_KEY, false);
}

/// Closes the "Fork with summary…" dialog.
pub fn close_fork_summary_dialog(app: &mut App, _tx: &mut Tx) {
    let Some(mut state) = app.chat_copy_export.fork_summary_dialog.take() else { return };
    state.dialog_state.open = false;
    state.dialog_state.sync(&mut app.shell.layers);
}

fn confirm_fork_summary(app: &mut App, tx: &mut Tx) {
    let Some((chat_id, message_id, position, instructions)) = app
        .chat_copy_export
        .fork_summary_dialog
        .as_ref()
        .map(|d| (d.chat_id.clone(), d.message_id.clone(), d.position, d.instructions.text.clone()))
    else {
        return;
    };
    if instructions.encode_utf16().count() > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS {
        return;
    }
    if let Some(d) = &mut app.chat_copy_export.fork_summary_dialog {
        d.busy = true;
    }
    let focus = {
        let trimmed = instructions.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    };
    // NOTE O-peers3: on a remote chat the fork is made on its host, which answers later.
    let answered = move |app: &mut App, tx: &mut Tx, result| fork_summary_made(app, tx, position, result);
    match crate::remote_chat::fork_with_summary(app, &message_id, position, focus, answered) {
        Some(Ok(())) => {}
        Some(Err(refused)) => fork_summary_made(app, tx, position, Err(refused)),
        None => {
            let made = crate::turns::fork::fork_with_summary(app, &chat_id, &message_id, position, focus).map(drop);
            fork_summary_made(app, tx, position, made);
        }
    }
}

/// The fork was made, which ends the dialog, or refused, which keeps it for another try.
fn fork_summary_made(app: &mut App, tx: &mut Tx, position: ForkPosition, result: Result<(), String>) {
    match result {
        Ok(()) => {
            close_fork_summary_dialog(app, tx);
            let toast = if position == ForkPosition::Before { FORK_SUMMARY_EDIT_TOAST } else { FORK_SUMMARY_TOAST };
            app.toast_now(ToastKind::Success, toast, None);
        }
        Err(err) => {
            if let Some(d) = &mut app.chat_copy_export.fork_summary_dialog {
                d.busy = false;
            }
            app.toast_error_now(&err, None);
        }
    }
}

/// A Bot has one canonical chat, so its forks may only keep a reply (`editInFork: !botId`).
fn open_chat_is_bot(app: &App) -> bool {
    app.open_chat_id()
        .and_then(|id| app.services.chats.get(id).ok().flatten())
        .is_some_and(|chat| chat.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty()))
}

/// Keeps at most `max` UTF-16 code units of `text` (an `<input maxLength>`), on a char boundary.
fn clamp_utf16(text: &str, max: usize) -> Option<String> {
    if text.encode_utf16().count() <= max {
        return None;
    }
    let mut units = 0;
    Some(
        text.chars()
            .take_while(|ch| {
                units += ch.len_utf16();
                units <= max
            })
            .collect(),
    )
}

fn format_turn_timestamp(ms: f64) -> String {
    let secs = (ms / 1000.0).floor() as i64;
    if secs <= 0 {
        return String::new();
    }
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hours = rem / 3_600;
    let mins = (rem % 3_600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {hours:02}:{mins:02}")
}

/// Renders the `/fork` completed-turn picker dialog (`composer.tsx:4026-4120`).
pub fn fork_picker_dialog(s: &App) -> Option<El> {
    let state = s.chat_copy_export.fork_picker.as_ref()?;
    let (p, t, m) = kit(s);
    let bot_chat = open_chat_is_bot(s);
    let eligibility = fork_turn_eligibility(&s.transcript.messages, ForkTurnOptions { edit_in_fork: !bot_chat });
    let completed = eligibility.turns;
    let visible = filter_fork_turn_choices(&completed, &state.query.text);
    let summary_ids = fork_summary_rows(&s.transcript.messages);
    let busy = state.busy;

    let search = text_input(&state.query, t.regular)
        .key(FORK_PICKER_SEARCH_KEY)
        .role("textbox")
        .label("Search completed turns")
        .single_line()
        .placeholder("Search completed turns", p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .w_full()
        .h(36.0)
        .px(12.0)
        .radius(RADII.control)
        .fill(if state.query_focused { p.control } else { p.input })
        .border(1.0, p.border_field)
        .on_focus_change(|app: &mut App, on, _| {
            if let Some(d) = &mut app.chat_copy_export.fork_picker {
                d.query_focused = on;
            }
        })
        .on_edit(|app: &mut App| {
            &mut app.chat_copy_export.fork_picker.get_or_insert_with(ForkPickerState::default).query
        })
        .on_input_change(|app: &mut App, _| {
            if let Some(d) = &mut app.chat_copy_export.fork_picker
                && let Some(truncated) = clamp_utf16(&d.query.text, MAX_FORK_QUERY_CODE_UNITS)
            {
                d.query = TextEdit::new(truncated);
            }
        });

    let status_text = if visible.len() == completed.len() {
        format!("{} completed {}", completed.len(), if completed.len() == 1 { "turn" } else { "turns" })
    } else {
        format!("{} shown · search by text or turn number", visible.len())
    };
    let status = text(status_text)
        .key("fork-picker-status")
        .role("status")
        .live_region(LiveRegion::Polite)
        .font(t.small)
        .color(p.text3)
        .mt(8.0)
        .mb(8.0);

    let mut list = col().key("fork-picker-list").role("list").label("Completed turns").w_full().gap(4.0);
    if visible.is_empty() {
        let empty_msg = if !state.query.text.trim().is_empty() {
            "No completed turns match that search."
        } else {
            "This chat does not have a completed assistant turn yet."
        };
        list = list.child(text(empty_msg).font(t.small).color(p.text2).wrap());
    } else {
        let chat_id = state.chat_id.clone();
        for turn in visible {
            let turn_num = turn.turn_number;
            let turn_id = turn.id.clone();
            let chat_for_fork = chat_id.clone();
            let completed_ts = format_turn_timestamp(turn.created_at);
            let mut item_row =
                row().key(format!("fork-turn-{}", turn.id)).role("listitem").w_full().items_center().gap(4.0);
            let main_btn =
                Button::<App>::new(format!("fork-turn-pick-{turn_num}"), format!("Turn {turn_num}: {}", turn.label))
                    .variant(Variant::Transparent)
                    .disabled(busy)
                    .content(
                        col()
                            .min_w(0.0)
                            .w_full()
                            .child(
                                text(format!("Turn {turn_num}: {}", turn.label))
                                    .font(t.small_strong)
                                    .color(p.text)
                                    .truncate()
                                    .min_w(0.0),
                            )
                            .child(
                                text(format!("Completed {completed_ts}"))
                                    .font(t.small)
                                    .color(p.text3)
                                    .truncate()
                                    .min_w(0.0),
                            ),
                    )
                    .on_press(move |app: &mut App, tx| {
                        match crate::turns::fork::fork_or_duplicate(
                            app,
                            &chat_for_fork,
                            Some((&turn_id, ForkPosition::At)),
                        ) {
                            Ok(_) => {
                                close_fork_picker(app, tx);
                                app.toast_now(ToastKind::Success, "Chat forked", None);
                            }
                            Err(err) => app.toast_error_now(&err, None),
                        }
                    })
                    .build(&p, &t)
                    .min_h(44.0)
                    .grow(1.0)
                    .min_w(0.0);
            item_row = item_row.child(main_btn);

            if let Some(uid) = turn.user_message_id.clone() {
                let chat_for_edit = chat_id.clone();
                let edit_btn = Button::<App>::new(format!("fork-turn-edit-{turn_num}"), "Edit in fork")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .aria_label(format!("Edit turn {turn_num} prompt in a fork"))
                    .disabled(busy)
                    .on_press(move |app: &mut App, tx| {
                        match crate::turns::fork::fork_or_duplicate(
                            app,
                            &chat_for_edit,
                            Some((&uid, ForkPosition::Before)),
                        ) {
                            Ok(_) => {
                                close_fork_picker(app, tx);
                                app.toast_now(ToastKind::Success, "Forked — edit your message and send", None);
                            }
                            Err(err) => app.toast_error_now(&err, None),
                        }
                    })
                    .build(&p, &t);
                item_row = item_row.child(edit_btn);
            }

            if summary_ids.contains(&turn.id) {
                let chat_for_summary = chat_id.clone();
                let msg_for_summary = turn.id.clone();
                let summary_btn = Button::<App>::new(format!("fork-turn-summary-{turn_num}"), "With summary…")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .aria_label(format!("Fork from turn {turn_num} with a summary of what followed"))
                    .disabled(busy)
                    .on_press(move |app: &mut App, tx| {
                        close_fork_picker(app, tx);
                        open_fork_summary_dialog(
                            app,
                            chat_for_summary.clone(),
                            msg_for_summary.clone(),
                            ForkPosition::At,
                            tx,
                        );
                    })
                    .build(&p, &t);
                item_row = item_row.child(summary_btn);
            }

            list = list.child(item_row);
        }
    }

    let body = col().w_full().child(search).child(status).child(list);
    let description = if bot_chat {
        "Fork keeps visible messages and attachments through the selected response. Private reasoning, tool state, and subagent runtime records are omitted."
    } else {
        "Fork keeps visible messages and attachments through the selected response. Edit in fork keeps everything before that turn's prompt and puts the prompt in the composer. Private reasoning, tool state, and subagent runtime records are omitted."
    };
    let footer = dialog_footer(
        DialogActions {
            key: "fork-picker-dialog",
            cancel_label: Some("Cancel"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: true,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, tx: &mut Tx| close_fork_picker(app, tx)),
            on_confirm: Box::new(|_, _| {}),
        },
        &state.dialog_state,
        &p,
        &t,
    );
    Some(dialog(
        DialogFrame {
            key: "fork-picker-dialog",
            title: "Fork from a completed turn",
            description: Some(description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state.dialog_state,
        body,
        Some(footer),
        |app: &mut App, tx: &mut Tx| close_fork_picker(app, tx),
        &m,
        &p,
        &t,
    ))
}

/// Renders the "Fork with summary…" confirmation dialog (`ForkSummaryDialog`).
pub fn fork_summary_dialog(s: &App) -> Option<El> {
    let state = s.chat_copy_export.fork_summary_dialog.as_ref()?;
    let (p, t, m) = kit(s);
    let too_long = state.instructions.text.encode_utf16().count() > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS;
    let title = if state.position == ForkPosition::Before { "Edit in fork with summary" } else { "Fork with summary" };
    let description = "The new chat keeps the conversation up to this point. Aiden summarizes what happened after it in the original chat and gives that summary to the model.";

    let input = text_input(&state.instructions, t.regular)
        .key(FORK_SUMMARY_INSTRUCTIONS_KEY)
        .role("textbox")
        .label("Focus the summary on (optional)")
        .placeholder("For example: the decisions about the parser", p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .w_full()
        .min_h(76.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(if state.instructions_focused { p.control } else { p.input })
        .border(1.0, p.border_field)
        .on_focus_change(|app: &mut App, on, _| {
            if let Some(d) = &mut app.chat_copy_export.fork_summary_dialog {
                d.instructions_focused = on;
            }
        })
        .on_edit(|app: &mut App| {
            &mut app
                .chat_copy_export
                .fork_summary_dialog
                .get_or_insert_with(|| ForkSummaryDialogState {
                    chat_id: String::new(),
                    message_id: String::new(),
                    position: ForkPosition::At,
                    instructions: TextEdit::default(),
                    instructions_focused: false,
                    busy: false,
                    dialog_state: DialogState::default(),
                })
                .instructions
        })
        // `<Textarea maxLength={MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS}>`.
        .on_input_change(|app: &mut App, _| {
            if let Some(d) = &mut app.chat_copy_export.fork_summary_dialog
                && let Some(truncated) = clamp_utf16(&d.instructions.text, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS)
            {
                d.instructions = TextEdit::new(truncated);
            }
        });

    let body = col()
        .w_full()
        .gap(6.0)
        .child(text("Focus the summary on (optional)").font(t.small_strong).color(p.text))
        .child(input);

    let footer = dialog_footer(
        DialogActions {
            key: "fork-summary-dialog",
            cancel_label: Some("Cancel"),
            confirm_label: Some("Fork"),
            confirm_hidden: false,
            confirm_disabled: too_long || state.busy,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, tx: &mut Tx| close_fork_summary_dialog(app, tx)),
            on_confirm: Box::new(|app: &mut App, tx: &mut Tx| confirm_fork_summary(app, tx)),
        },
        &state.dialog_state,
        &p,
        &t,
    );
    Some(dialog(
        DialogFrame {
            key: "fork-summary-dialog",
            title,
            description: Some(description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state.dialog_state,
        body,
        Some(footer),
        |app: &mut App, tx: &mut Tx| close_fork_summary_dialog(app, tx),
        &m,
        &p,
        &t,
    ))
}

/// Returns the copyable `aiden://chat/<id>` deep link for the currently open chat, or `None` when
/// the open chat is unsaved, Temporary, Assistant, Bot, feature-owned, or in a removed workspace.
#[must_use]
pub fn copyable_open_chat_link(app: &App) -> Option<String> {
    let chat_id = app.open_chat_id()?;
    if app.is_draft(chat_id) {
        return None;
    }
    let meta = app.services.chats.get_meta(chat_id).ok().flatten()?;
    let workspace_id =
        aiden_chats::search::persisted_chat_workspace_id(meta.get("workspaceId").and_then(Value::as_str));
    let has_workspace = app.workspace_by_id(workspace_id).is_some();
    aiden_chats::search::format_copyable_chat_deep_link(Some(&meta), has_workspace)
}

/// Copies the open chat's `aiden://chat/<id>` link (`chat.copyLink`) when eligible.
pub fn copy_open_chat_link(app: &mut App, tx: &mut Tx) {
    let Some(link) = copyable_open_chat_link(app) else { return };
    tx.copy(link);
    app.toast_now(ToastKind::Success, COPY_LINK_TOAST, None);
}

/// `copyLatestResponse`: the newest assistant message with non-blank text goes to the
/// clipboard and a success toast follows; nothing happens without one.
pub fn copy_latest_response(app: &mut App, chat_id: &str, tx: &mut Tx) {
    if app.open_chat_id() != Some(chat_id) {
        return;
    }
    let latest = app
        .transcript
        .messages
        .iter()
        .rev()
        .find(|m| m.role == aiden_protocol::ChatRole::Assistant && !m.content.trim().is_empty())
        .map(|m| m.content.clone());
    let Some(text) = latest else { return };
    tx.copy(text);
    app.toast_now(ToastKind::Success, COPY_LATEST_TOAST, None);
}

/// Exports the open chat through the save dialog (`chats:export`).
pub fn export_open_chat(app: &mut App, tx: &mut Tx) {
    let Some(chat_id) = app.open_chat_id().map(str::to_owned) else {
        app.toast_error_now(EXPORT_DRAFT_ERROR, None);
        return;
    };
    export_chat(app, &chat_id, tx);
}

/// `exportChat` + `chats:export`: a draft is refused, then the main-process guards (one export at
/// a time, no live turn), then the save dialog (`Export Aiden chat`, default name
/// `safeExportFileName(title)`, `Aiden chat` JSON filter); the chat is re-read after the dialog and
/// written owner-only. A saved file shows `Aiden chat exported`; a cancelled dialog shows nothing.
pub fn export_chat(app: &mut App, chat_id: &str, tx: &mut Tx) {
    if app.is_draft(chat_id) {
        app.toast_error_now(EXPORT_DRAFT_ERROR, None);
        return;
    }
    if app.chat_copy_export.export_active {
        app.toast_error_now(EXPORT_BUSY_ERROR, None);
        return;
    }
    if app.turns.live.contains_key(chat_id) {
        app.toast_error_now(EXPORT_LIVE_ERROR, None);
        return;
    }
    let chat = match app.services.chats.get(chat_id) {
        Ok(Some(chat)) => chat,
        Ok(None) => {
            app.toast_error_now("The chat is no longer available.", None);
            return;
        }
        Err(err) => {
            app.toast_error_now(&err.to_string(), None);
            return;
        }
    };
    let title = chat.get("title").and_then(Value::as_str).unwrap_or_default();
    let options = rune::FileDialogOptions {
        title: "Export Aiden chat".to_owned(),
        file_name: Some(safe_export_file_name(title, None, None)),
        filters: vec![("Aiden chat".to_owned(), vec!["json".to_owned()])],
        ..rune::FileDialogOptions::default()
    };
    app.chat_copy_export.export_active = true;
    app.composer_snap.session_command_status = Some(EXPORTING_CHAT_STATUS.to_owned());
    let chat_id = chat_id.to_owned();
    tx.save_file(options, move |s: &mut App, result, tx: &mut Tx| {
        s.chat_copy_export.export_active = false;
        s.composer_snap.session_command_status = None;
        match result {
            Ok(Some(path)) => match export_chat_to_path(s, &chat_id, &path) {
                Ok(()) => s.toast_now(ToastKind::Success, EXPORT_SUCCESS_TOAST, None),
                Err(err) => s.toast_error_now(&err, None),
            },
            Ok(None) => {}
            Err(err) => s.toast_error_now(&err.to_string(), None),
        }
        tx.return_focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    });
}

/// Writes `chat_id` as a versioned `.aiden-chat.json` export file at `path`.
pub fn export_chat_to_path(app: &App, chat_id: &str, path: &Path) -> Result<(), String> {
    let chat = app
        .services
        .chats
        .get(chat_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The chat is no longer available.".to_owned())?;
    write_aiden_chat_export_for_renderer(path, &chat)
}

pub(crate) fn summary_from_json(value: &Value) -> Option<ForkSummary> {
    let parsed = parse_chat_fork_summary_v1(value)?;
    let obj = parsed.as_object()?;
    let state = match obj.get("state")?.as_str()? {
        "pending" => ForkSummaryState::Pending,
        "ready" => ForkSummaryState::Ready,
        "failed" => ForkSummaryState::Failed,
        _ => return None,
    };
    let after_message_id = obj.get("afterMessageId")?.as_str()?.to_owned();
    let instructions = obj.get("instructions").and_then(Value::as_str).map(str::to_owned);
    let text = obj.get("text").and_then(Value::as_str).map(str::to_owned);
    let error = obj.get("error").and_then(Value::as_str).map(str::to_owned);
    let files = obj.get("files").and_then(Value::as_object).map(|f| {
        let list = |k: &str| {
            f.get(k)
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default()
        };
        ForkSummaryFiles { read: list("read"), modified: list("modified") }
    });
    Some(ForkSummary { state, after_message_id, instructions, text, files, error })
}

/// Renders the `ForkSummaryCard` after `after_message_id` when the open chat carries a fork summary
/// anchored to that message (`TranscriptHost::fork_summary_slot`).
///
/// Uses the in-memory summary cached on [`App::open_chat_fork_summary`] by [`App::reload_transcript`]
/// so neither painting nor per-tick Find-in-chat fingerprinting reads the chat JSON from disk.
pub fn fork_summary_slot(app: &App, after_message_id: &str) -> Option<El> {
    let summary = app.open_chat_fork_summary.as_ref()?;
    if summary.after_message_id != after_message_id {
        return None;
    }
    let open = app.transcript_ui.fork_summary_open.contains(&summary.after_message_id);
    let options =
        ForkSummaryCardOptions { busy: app.transcript_ui.fork_summary_busy, open, now_s: (app.now() as f64) / 1_000.0 };
    let theme = MarkdownTheme::new(&app.applied, app.applied.reduce_motion);
    let anchor = summary.after_message_id.clone();
    Some(aiden_feature_transcript::fork_summary::view(summary, options, &theme, move |s: &mut App, action, tx| {
        handle_fork_summary_action(s, &anchor, action, tx);
    }))
}

/// Cheap O(1) in-memory fingerprint of the open local chat's fork-summary card state without
/// building a Rune `El` or reading the chat JSON from disk.
pub fn fork_summary_fingerprint(app: &App) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut h = DefaultHasher::new();
    let Some(chat_id) = app.open_chat_id() else {
        0u8.hash(&mut h);
        return h.finish();
    };
    let Some(summary) = app.open_chat_fork_summary.as_ref() else {
        0u8.hash(&mut h);
        return h.finish();
    };
    1u8.hash(&mut h);
    chat_id.hash(&mut h);
    summary.after_message_id.hash(&mut h);
    std::mem::discriminant(&summary.state).hash(&mut h);
    summary.instructions.hash(&mut h);
    summary.text.hash(&mut h);
    summary.error.hash(&mut h);
    if let Some(files) = &summary.files {
        files.read.hash(&mut h);
        files.modified.hash(&mut h);
    }
    h.finish()
}

/// `runForkSummaryAction` (`chat-pane.tsx`): Cancel stops the running attempt (main publishes the
/// failed state; nothing running reads `The summary already finished.`), Retry and Continue without
/// summary go through the fork-summary service, which publishes the new lineage to the window.
fn handle_fork_summary_action(app: &mut App, after_message_id: &str, action: ForkSummaryAction, _tx: &mut Tx) {
    let service_action = match action {
        ForkSummaryAction::ToggleOpen => {
            if !app.transcript_ui.fork_summary_open.remove(after_message_id) {
                app.transcript_ui.fork_summary_open.insert(after_message_id.to_owned());
            }
            return;
        }
        other => other,
    };
    let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return };
    let Some(service) = app.services.fork_summaries.get() else {
        app.toast_error_now(FORK_SUMMARY_ACTION_ERROR, None);
        return;
    };
    app.transcript_ui.fork_summary_busy = true;
    let outcome = match service_action {
        ForkSummaryAction::Cancel => {
            if !service.cancel(&chat_id) {
                app.toast_now(ToastKind::Info, FORK_SUMMARY_ALREADY_FINISHED, None);
            }
            Ok(())
        }
        ForkSummaryAction::Retry => service.retry(&chat_id).map(drop),
        ForkSummaryAction::Skip => service.skip(&chat_id).map(drop),
        ForkSummaryAction::ToggleOpen => Ok(()),
    };
    app.transcript_ui.fork_summary_busy = false;
    match outcome {
        Ok(()) => {
            app.reload_chats();
            app.sync();
        }
        Err(err) => app.toast_error_now(&err.to_string(), None),
    }
}

/// `toast.info` when Cancel finds no running attempt.
pub const FORK_SUMMARY_ALREADY_FINISHED: &str = "The summary already finished.";
/// `toast.error` fallback for a failed summary action.
pub const FORK_SUMMARY_ACTION_ERROR: &str = "Couldn't update the fork's summary.";

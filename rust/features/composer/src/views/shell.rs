//! `Composer` (`composer.tsx`): the shell, the message box (spellcheck on, D28), attachment
//! chips, the slash palette, status lines, the footer (attach, context meter, thinking and model
//! slots, Send / Queue / Steer / Stop, D9) and the docked rows above it.

use aiden_composer_core::draft_store::{DraftDelivery, merge_restored_guidance, merge_staged_composer_text};
use aiden_composer_core::history::dismiss_composer_history;
use aiden_composer_core::mentions::message_with_mentions;
use aiden_composer_core::placeholder::{PlaceholderInput, composer_placeholder};
use aiden_composer_core::queue::{
    can_steer_queued_message, committed_run_input_notice, late_steer_queued_notice, steer_rejection_message,
};
use aiden_composer_core::submission::BusySendMode;
use aiden_icons::lucide;
use aiden_protocol::chat_message_contract::MAX_CHAT_MESSAGE_CONTENT_BYTES;
use aiden_shared::text_match::{byte_range, title_ranges};
use aiden_slash::catalog::{
    SLASH_COMMANDS, SkillCatalogEntry, SkillInvocationV1, SlashCommandDefinition, SlashCommandIcon,
};
use aiden_slash::core::{
    SelectedSkillComposerAction, SelectedSkillInvocation, SelectedSkillStatus, SkillCatalogState, SlashResult,
    SlashSession, SlashSessionKind, SlashTriggerInput, complete_slash_command_token, consume_slash_token,
    derive_slash_session, rank_slash_results, selected_skill_composer_reducer, selected_skill_status,
    slash_command_waits_for_argument,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Density, Focus, textarea};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, PopupMotion, dialog, dialog_footer, menu_trigger,
    popup_motion,
};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use aiden_ui::{FocusExt, Motion, Pal, Type};
use rune::{Align, Cx, El, Key, KeyEvent, LiveRegion, Side, TextHighlight, Tx, col, el, icon, row, text, text_input};

use super::approvals::approvals_chip;
use super::headline::new_chat_headline;
use super::history::{
    HISTORY_LIST_KEY, active_history_option_key, commit_history, detach_history, escape_history, history_popover,
    step_history_down, step_history_up, unwind_blocked_history,
};
use super::mentions::{
    MENTION_LIST_KEY, announce_mention, drop_foreign_mentions, mention_chips, mention_option_key, mention_picker,
    mention_session, mentions_are_foreign, pick_mention, refresh_mention_dismissal,
};
use super::meter::context_meter_with_compact;
use super::notices::{ExpiryNotice, ask_user_question_countdown, expired_cache_offer, expiry_notice, spending_notice};
use super::picker::{close_picker, open_picker, workspace_picker};
use super::question::{ask_user_question_composer_within, focus_proxy};
use super::sr_only;
use super::todo::todo_panel;
use super::{css_mix, kit, shadows};
use crate::design::{
    DesignCommentSendToken, DesignCommentTray, DesignModeControls, DesignModeSource, MarkDesignCommentsResult,
    design_comment_attachments, design_element_attachments, empty_design_chips_sentence,
    empty_design_comments_sentence,
};
use crate::state::PendingDesignCommentSave;
use crate::{ComposerHost, ComposerSlot, SendMode, SubmittedDraft};

/// The message box's key.
pub const COMPOSER_INPUT_KEY: &str = "composer-input";
/// The shell's key.
pub const COMPOSER_KEY: &str = "composer";
const SLASH_KEY: &str = "slash-palette";

/// Whether an async `mark_design_comments_sent` save is pending for the currently open chat.
pub(crate) fn comment_send_pending_for_open_chat(h: &dyn ComposerHost) -> bool {
    let state = h.composer();
    if !state.comment_send_pending {
        return false;
    }
    match &state.pending_comment_save {
        Some(prepared) => prepared.chat_id == h.snapshot().chat_id,
        None => true,
    }
}

/// Observes the open chat's workspace in the design element chip store outside of render, clearing
/// chips if the chat moved to another workspace (`noteDesignElementChipsWorkspace`).
pub fn sync_design_chip_workspace(h: &mut dyn ComposerHost) {
    let chat_id = h.snapshot().chat_id.clone();
    let workspace_id = h.snapshot().active_workspace_id.clone();
    if let Some(store) = h.design_element_chip_store() {
        store.borrow_mut().note_workspace(&chat_id, workspace_id.as_deref());
    }
}

/// Active design mode controls for the open chat (`useDesignModeControls(chatId)`).
pub(crate) fn active_design_controls(h: &dyn ComposerHost) -> Option<DesignModeControls> {
    let controls = h.design_mode_controls()?;
    (controls.chat_id == h.snapshot().chat_id).then_some(controls)
}

/// Active queued design comments tray for the open chat (`useDesignCommentTray(chatId)`).
pub(crate) fn active_design_comment_tray(h: &dyn ComposerHost) -> Option<DesignCommentTray> {
    let tray = h.design_comment_tray()?;
    (tray.chat_id == h.snapshot().chat_id && !tray.comments.is_empty()).then_some(tray)
}

/// Whether pointed-at design element chips count, show and send (`designLive && designControls?.on`).
pub(crate) fn element_chips_live(h: &dyn ComposerHost) -> bool {
    h.design_live() && active_design_controls(h).is_some_and(|c| c.on)
}

pub(crate) fn has_active_design_comments(h: &dyn ComposerHost) -> bool {
    active_design_comment_tray(h).is_some()
}

pub(crate) fn has_active_design_element_chips(h: &dyn ComposerHost) -> bool {
    element_chips_live(h)
        && h.design_element_chip_store().is_some_and(|store| !store.borrow().chips(&h.snapshot().chat_id).is_empty())
}

/// The commands v0.1 runs (the rest of the catalog is hidden, D10), plus the v0.2/v0.3 ones a
/// desktop host runs (`visualize`, `btw`, `clone`, `copy`, `export`, `fork`, `worktree`, `goal`,
/// `until`, `follow`), plus `/design` when design mode is available for this chat.
fn active_commands_for(h: &dyn ComposerHost) -> Vec<SlashCommandDefinition> {
    if !h.surfaces().slash_commands {
        return Vec::new();
    }
    let arg_cmds = h.supports_argument_slash_commands();
    let design_offered = active_design_controls(h).is_some();
    SLASH_COMMANDS
        .iter()
        .filter(|c| {
            c.active_in_v0_1()
                || (design_offered && c.name == "design")
                || (arg_cmds
                    && matches!(
                        c.name,
                        "visualize"
                            | "btw"
                            | "compact-LLM"
                            | "compact-VCC"
                            | "clone"
                            | "copy"
                            | "export"
                            | "fork"
                            | "worktree"
                            | "goal"
                            | "until"
                            | "follow"
                    ))
        })
        .copied()
        .collect()
}

fn active_skill_catalog(h: &dyn ComposerHost) -> (Option<String>, Vec<SkillCatalogEntry>) {
    if let Some(host_skills) = h.host_skills() {
        let _ = h.read_local_skills(None);
        (Some(host_skills.scope_id), host_skills.skills)
    } else {
        let scope = h.skill_workspace_id();
        let skills = h.read_local_skills(scope.as_deref());
        (scope, skills)
    }
}

/// The palette's session for the current draft, unless Esc dismissed its token or prompt history
/// suppressed palettes.
/// Whether Send would run the draft as a slash command instead of sending it to the model.
pub(crate) fn submits_slash_command(h: &dyn ComposerHost) -> bool {
    let text = &h.composer().edit.text;
    h.surfaces().slash_commands
        && text.starts_with('/')
        && aiden_slash::core::parse_submitted_slash_command(text, &active_commands_for(h)).is_some()
}

pub(crate) fn slash_session(h: &dyn ComposerHost) -> Option<SlashSession> {
    let state = h.composer();
    if h.slash_palette_blocked()
        || state.history.open
        || h.composer_history_blocked()
        || state.history_palette_suppress.as_deref() == Some(state.edit.text.as_str())
    {
        return None;
    }
    let edit = &state.edit;
    let session = derive_slash_session(&SlashTriggerInput {
        draft: &edit.text,
        selection_start: edit.anchor.min(edit.focus),
        selection_end: edit.anchor.max(edit.focus),
        composing: edit.is_composing() && edit.text.is_empty(),
        tracker: None,
    })?;
    if !h.surfaces().slash_commands && session.kind != SlashSessionKind::Skill {
        return None;
    }
    if session.kind == SlashSessionKind::Skill && !h.surfaces().slash_commands && h.host_skills().is_none() {
        return None;
    }
    if h.composer().slash.dismissed.as_deref() == Some(session.token.as_str()) {
        return None;
    }
    Some(session)
}

fn skill_source_label(source: &str) -> &'static str {
    match source {
        "configured" => "Configured",
        "workspace" => "Workspace",
        _ => "Global",
    }
}

/// The palette's rows for command mode: `(option id, command)`.
fn slash_rows(session: &SlashSession, commands: &[SlashCommandDefinition]) -> Vec<(String, SlashCommandDefinition)> {
    rank_slash_results(&session.query, &[], SlashSessionKind::Command, commands)
        .map(|ranked| {
            ranked
                .results
                .into_iter()
                .filter_map(|r| match r {
                    SlashResult::Command { id, command, .. } => Some((id, *command)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The palette's rows for `$` skill mode: `(option id, skill entry)`.
fn skill_rows(session: &SlashSession, skills: &[SkillCatalogEntry]) -> Vec<(String, SkillCatalogEntry)> {
    rank_slash_results(&session.query, skills, SlashSessionKind::Skill, &[])
        .map(|ranked| {
            ranked
                .results
                .into_iter()
                .filter_map(|r| match r {
                    SlashResult::Skill { id, skill, .. } => Some((id, skill.clone())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn pick_skill(h: &mut dyn ComposerHost, session: &SlashSession, skill: &SkillCatalogEntry, tx: &mut Tx) {
    if !skill.available {
        return;
    }
    let draft = h.composer().edit.text.clone();
    let rest = consume_slash_token(&draft, session);
    let workspace_id = h.host_skills().map(|hs| hs.scope_id).or_else(|| h.skill_workspace_id()).unwrap_or_default();
    let selected = SelectedSkillInvocation {
        workspace_id,
        invocation: SkillInvocationV1 {
            invocation_id: skill.invocation_id.clone(),
            display_name: skill.name.clone(),
            source: skill.source,
        },
    };
    {
        let state = h.composer_mut();
        state.edit.text = rest.trim_start().to_owned();
        state.edit.set_caret(state.edit.text.len());
        state.skill_selection =
            selected_skill_composer_reducer(&state.skill_selection, SelectedSkillComposerAction::Select(selected));
        state.slash = crate::SlashUi::default();
        state.client_send_blocked_reason = None;
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

fn pick_command(h: &mut dyn ComposerHost, session: &SlashSession, command: &SlashCommandDefinition, tx: &mut Tx) {
    if !h.slash_command_availability(command).available {
        return;
    }
    let draft = h.composer().edit.text.clone();
    // `submitComposerInstruction("btw")`: a side question carries no attachments, grabbed
    // elements or skill.
    if command.name == "btw" && !session.argument.trim().is_empty() {
        let st = h.composer();
        if !st.attachments.is_empty() || !st.grabbed_elements.is_empty() || st.skill_selection.selected.is_some() {
            h.toast(
                "Remove attachments, browser elements, and the selected skill before asking a side question.",
                None,
            );
            return;
        }
    }
    if command.name == "design" {
        let checked = aiden_slash::actions::validate_slash_command_argument(command, &session.argument);
        if !checked.valid {
            let reason = checked.reason.unwrap_or_else(|| "That command argument is invalid.".to_owned());
            h.toast(&reason, None);
            return;
        }
        let on = checked.value.as_deref() != Some("off");
        if h.set_design_mode(on, DesignModeSource::Slash) {
            let next_text = draft.get(..session.token_start).unwrap_or("").to_owned();
            let caret = next_text.len();
            {
                let state = h.composer_mut();
                state.edit = rune::TextEdit::new(&next_text);
                state.edit.set_caret(caret);
                state.slash = crate::SlashUi::default();
                state.send_error = None;
                state.client_send_blocked_reason = None;
            }
            h.persist_draft(&next_text);
        }
        tx.focus(COMPOSER_INPUT_KEY, false);
        return;
    }
    if slash_command_waits_for_argument(command) && session.argument.trim().is_empty() {
        let (completed, caret) = complete_slash_command_token(&draft, session.token_start, command);
        let state = h.composer_mut();
        state.edit.text = completed;
        state.edit.set_caret(caret);
        state.slash.dismissed = Some(format!("/{}", command.name));
        state.slash.selected = None;
    } else if command.name == "visualize" && h.supports_argument_slash_commands() {
        submit(h, tx);
        return;
    } else {
        let rest = consume_slash_token(&draft, session);
        let edit = &mut h.composer_mut().edit;
        edit.text = rest.trim_start().to_owned();
        edit.set_caret(edit.text.len());
        h.composer_mut().slash = crate::SlashUi::default();
        h.run_slash_command(command.name, session.argument.trim());
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// What the composer says when another surface stages text into the draft.
pub const STAGED_TEXT_NOTICE: &str = "A visual added a follow-up to your draft.";

/// Takes a delivery from the draft store into the open composer (`subscribeGuidanceRestore`,
/// `subscribeStagedComposerText`, `subscribeUnsentMessageRestore`): undelivered guidance and
/// unsent text merge after the live draft, staged text says where it came from unless the
/// stager asked for no notice, and an unsent message's attachments come back as chips.
pub fn deliver_draft(h: &mut dyn ComposerHost, delivery: DraftDelivery) {
    if h.composer().sending {
        return;
    }
    // External staged text or restored drafts unwind transient history browsing to the saved draft.
    let current = if h.composer().history.open {
        let mv = dismiss_composer_history(&h.composer().history);
        let state = h.composer_mut();
        state.history = mv.state;
        state.history_palette_suppress = None;
        mv.text
    } else {
        h.composer().edit.text.clone()
    };
    let (text, notice) = match delivery {
        DraftDelivery::Guidance(guidance) => (merge_restored_guidance(&current, &guidance), None),
        DraftDelivery::Staged { text, options } => (
            merge_staged_composer_text(&current, &text, options.once),
            match options.notice {
                None => Some(STAGED_TEXT_NOTICE.to_owned()),
                Some(notice) => notice,
            },
        ),
        DraftDelivery::Restored { text, attachments, grabbed_elements } => {
            let _ = accept_attachments(h, &attachments, true);
            // `restoreUnsentMessage`: its grabbed elements come back as chips, merged with any
            // grabbed since (`mergeFailedSendGrabbedElements`).
            if let Some(values) = grabbed_elements {
                let restored = aiden_shared::browser_element_grab::parse_grabbed_elements(
                    Some(&aiden_json::Value::Array(values)),
                    aiden_shared::browser_element_grab::GrabbedElementsParseMode::Stored,
                )
                .ok()
                .flatten()
                .unwrap_or_default();
                let state = h.composer_mut();
                state.grabbed_elements =
                    crate::grab::merge_failed_send_grabbed_elements(&restored, &state.grabbed_elements);
            }
            (merge_restored_guidance(&current, &[text]), None)
        }
    };
    {
        let state = h.composer_mut();
        state.edit = rune::TextEdit::new(&text);
        state.edit.set_caret(text.len());
        state.history_palette_suppress = None;
        state.client_send_blocked_reason = None;
    }
    h.persist_draft(&text);
    if let Some(notice) = notice {
        h.toast(&notice, None);
    }
}

/// Remaining inline byte capacity for staged attachments.
fn remaining_inline_bytes(attachments: &[aiden_protocol::Attachment]) -> u64 {
    let inline: Vec<aiden_shared::attachment_contract::InlineAttachment<'_>> = attachments
        .iter()
        .map(|a| {
            if a.kind == aiden_protocol::AttachmentKind::Image {
                aiden_shared::attachment_contract::InlineAttachment::Image { size: a.size }
            } else {
                aiden_shared::attachment_contract::InlineAttachment::Text { text: a.text.as_ref().map(|t| t.as_str()) }
            }
        })
        .collect();
    aiden_shared::attachment_contract::attachment_inline_bytes_remaining(&inline)
}

/// Whether attachment intake is currently blocked (in-flight send, active read, or count/byte limits reached).
pub fn attachment_intake_blocked(h: &dyn ComposerHost) -> bool {
    let state = h.composer();
    if state.sending || comment_send_pending_for_open_chat(h) || state.attach_op.is_busy() {
        return true;
    }
    let slots = aiden_shared::attachment_contract::attachment_slots_remaining(state.attachments.len() as f64);
    slots == 0 || remaining_inline_bytes(&state.attachments) == 0
}

/// Begins attachment picking if the composer is not blocked by an in-flight send or full budget.
pub fn request_attach(h: &mut dyn ComposerHost, tx: &mut Tx) {
    if !h.surfaces().attachments {
        return;
    }
    let state = h.composer();
    if state.sending {
        h.toast("Wait for the current message to finish sending before attaching files.", None);
        return;
    }
    if state.attach_op.is_busy() {
        h.toast("Wait for the current attachments to finish loading.", None);
        return;
    }
    if aiden_shared::attachment_contract::attachment_slots_remaining(state.attachments.len() as f64) == 0 {
        h.toast(
            &format!(
                "Up to {} attachments per message.",
                aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE
            ),
            None,
        );
        return;
    }
    if remaining_inline_bytes(&state.attachments) == 0 {
        h.toast("This message has reached the attachment data limit.", None);
        return;
    }
    h.pick_files(tx);
}

/// Accepts newly read attachments into the composer within count and inline-byte budgets, unless a
/// send is currently in flight.
pub fn accept_attachments(
    h: &mut dyn ComposerHost,
    added: &[aiden_protocol::Attachment],
    include_images: bool,
) -> usize {
    if h.composer().sending {
        return 0;
    }
    let accepted =
        aiden_composer_core::attach::accept_composer_attachments(&h.composer().attachments, added, include_images);
    let count = accepted.len();
    h.composer_mut().attachments.extend(accepted);
    count
}

/// Receives dropped paths when attachment intake is open.
pub fn receive_dropped_paths(h: &mut dyn ComposerHost, paths: &[std::path::PathBuf]) {
    if !h.surfaces().attachments
        || h.composer().sending
        || h.composer().attach_op.is_busy()
        || attachment_intake_blocked(h)
    {
        return;
    }
    h.attach_paths(paths);
}

/// Delivers images from an external surface to the single eligible mounted composer (`ImageAttachRegistry`).
pub fn deliver_composer_images(
    h: &mut dyn ComposerHost,
    registry: &aiden_composer_core::attach::ImageAttachRegistry,
    chat_id: &str,
    images: &[aiden_protocol::Attachment],
    include_images: bool,
) -> bool {
    if h.composer().sending || registry.deliver(chat_id, images.len()).is_none() {
        return false;
    }
    accept_attachments(h, images, include_images) > 0
}

/// An in-flight send detached from a composer that unmounted before the host answered.
///
/// Mirrors the mounted `Composer`'s async `submitPayload` continuation (`composer.tsx:1877, 1882-1889,
/// 1928-1930`): once the in-flight `onSend` resolves or rejects, calling [`Self::settle`] settles
/// the chat's `DraftStore` record so a reopened composer loads the right draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedSubmission {
    pub chat_id: String,
    pub submitted_text: String,
    pub current_text: String,
}

impl DetachedSubmission {
    /// Settles this detached submission in `drafts` using the `onSend` outcome.
    ///
    /// - `Ok(())`: accepted by the host (or consumed by `RemoteComposerActions` on `outcome_unknown`
    ///   because the reconciliation banner holds it) — clears `unresolved_text` and keeps any newer
    ///   draft typed while in flight.
    /// - `Err(_)`: definitely refused — restores `failed_send_draft(submitted_text, current_text)`
    ///   into the draft store without clearing `unresolved_text`.
    pub fn settle<S: aiden_composer_core::draft_store::DraftStorage>(
        &self,
        drafts: &mut aiden_composer_core::draft_store::DraftStore<S>,
        outcome: &Result<(), String>,
    ) {
        match outcome {
            Ok(()) => {
                drafts.settle_submission(&self.chat_id, true, &self.current_text);
            }
            Err(_) => {
                let restored = aiden_slash::core::failed_send_draft(&self.submitted_text, &self.current_text);
                drafts.save_text(&self.chat_id, &restored, 0.0);
                drafts.flush(&self.chat_id);
            }
        }
    }
}

/// Captures an in-flight submission (including a parked async design-comment save) when the
/// composer unmounts or switches chats before the host answers, so the pending send continuation
/// can still settle `DraftStore` once it finishes and the newly opened chat is not blocked.
pub fn detach_pending_send(h: &mut dyn ComposerHost) -> Option<DetachedSubmission> {
    sync_design_chip_workspace(h);
    let current_text = h.composer().edit.text.clone();
    let state = h.composer_mut();
    let pending_send = state.pending_send.take();
    state.sending = false;
    let pending_comment = state.pending_comment_save.take();
    state.comment_send_pending = false;
    if let Some(prepared) = pending_comment {
        let detached = DetachedSubmission {
            chat_id: prepared.chat_id.clone(),
            submitted_text: prepared.raw_text.clone(),
            current_text: current_text.clone(),
        };
        state.detached_comment_saves.push_back(prepared);
        return match pending_send {
            Some(pending) => {
                Some(DetachedSubmission { chat_id: pending.chat_id, submitted_text: pending.raw_text, current_text })
            }
            None => Some(detached),
        };
    }
    let pending = pending_send?;
    Some(DetachedSubmission { chat_id: pending.chat_id, submitted_text: pending.raw_text, current_text })
}

/// Settles an in-flight send started by [`submit`]. On `Err`, restores the draft text,
/// `@` mention chips, and attachments within the composer's count and inline-byte budgets, and
/// rolls back any design comments / element chips taken for this send.
pub fn settle_send(h: &mut dyn ComposerHost, result: Result<(), String>, tx: &mut Tx) {
    let pending = h.composer_mut().pending_send.take();
    h.composer_mut().sending = false;
    match result {
        Ok(()) => {
            let current_text = h.composer().edit.text.clone();
            let settled_chat_id = pending.as_ref().map(|p| p.chat_id.clone());
            let comment_send = pending.as_ref().and_then(|p| p.design_comment_send);
            let chip_send = pending.as_ref().and_then(|p| p.design_chip_send);
            let state = h.composer_mut();
            state.send_error = None;
            state.client_send_blocked_reason = None;
            state.slash = crate::SlashUi::default();
            state.mentions.clear();
            state.history_palette_suppress = None;
            if let Some(pending) = pending {
                state.skill_selection = selected_skill_composer_reducer(
                    &state.skill_selection,
                    SelectedSkillComposerAction::SendSucceeded {
                        submitted_revision: pending.optimistic_skill_revision,
                    },
                );
            }
            if let Some(chat_id) = settled_chat_id {
                h.settle_draft_submission(&chat_id, true, &current_text);
            }
            if let Some(token) = comment_send {
                h.finish_design_comment_send(token, true);
            }
            if let Some(token) = chip_send
                && let Some(store) = h.design_element_chip_store()
            {
                store.borrow_mut().finish_send(token, true);
            }
        }
        Err(reason) => {
            let mut restored_for_persist: Option<String> = None;
            let comment_send = pending.as_ref().and_then(|p| p.design_comment_send);
            let chip_send = pending.as_ref().and_then(|p| p.design_chip_send);
            let state = h.composer_mut();
            state.send_error = Some(reason);
            if let Some(pending) = pending {
                let restored_text = aiden_slash::core::failed_send_draft(&pending.raw_text, &state.edit.text);
                let caret = restored_text.len();
                state.edit = rune::TextEdit::new(&restored_text);
                state.edit.set_caret(caret);
                // The text comes back as it was left: an `@` in it doesn't open the picker.
                state.mention_dismissed_trigger =
                    aiden_composer_core::mentions::find_mention_trigger(&restored_text, caret, false).map(|t| t.start);
                restored_for_persist = Some(restored_text);
                for mention in pending.mentions {
                    if !state.mentions.iter().any(|m| m.path == mention.path && m.kind == mention.kind) {
                        state.mentions.push(mention);
                    }
                }
                // Restore only the person's own draft attachments; transient design comment /
                // element attachments belong to the failed send and never enter the attachment row.
                let combined =
                    aiden_slash::core::failed_send_attachments(&pending.draft_attachments, &state.attachments, |a| {
                        a.id.as_str()
                    });
                state.attachments = aiden_composer_core::attach::accept_composer_attachments(&[], &combined, true);
                state.grabbed_elements = crate::grab::merge_failed_send_grabbed_elements(
                    &pending.draft.grabbed_elements,
                    &state.grabbed_elements,
                );
                state.skill_selection = selected_skill_composer_reducer(
                    &state.skill_selection,
                    SelectedSkillComposerAction::SendFailed {
                        optimistic_revision: pending.optimistic_skill_revision,
                        submitted: pending.draft.skill,
                    },
                );
            }
            if let Some(restored_text) = restored_for_persist {
                h.persist_draft(&restored_text);
            }
            if let Some(token) = comment_send {
                h.finish_design_comment_send(token, false);
            }
            if let Some(token) = chip_send
                && let Some(store) = h.design_element_chip_store()
            {
                store.borrow_mut().finish_send(token, false);
            }
        }
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// Settles the sole in-flight asynchronous `mark_design_comments_sent` save started by [`submit`].
///
/// If more than one save is in flight concurrently (for example after switching chats), this
/// function is a no-op to prevent settling the wrong chat with the wrong token — callers must
/// settle by the `save_id` delivered to `ComposerHost::mark_design_comments_sent` using
/// [`settle_design_comment_save_by_id`].
pub fn settle_design_comment_save(h: &mut dyn ComposerHost, result: Option<DesignCommentSendToken>, tx: &mut Tx) {
    let (prepared, detached) = {
        let state = h.composer_mut();
        let in_flight = usize::from(state.pending_comment_save.is_some()) + state.detached_comment_saves.len();
        if in_flight > 1 {
            return;
        }
        if let Some(pending) = state.pending_comment_save.take() {
            state.comment_send_pending = false;
            (pending, false)
        } else if let Some(detached) = state.detached_comment_saves.pop_front() {
            (detached, true)
        } else {
            state.comment_send_pending = false;
            return;
        }
    };
    finish_prepared_send(h, prepared, Some(result), detached, tx);
}

/// Settles a specific asynchronous `mark_design_comments_sent` save by its unique `save_id`
/// (matching either the active `pending_comment_save` or a detached save from an earlier chat).
pub fn settle_design_comment_save_by_id(
    h: &mut dyn ComposerHost,
    save_id: u64,
    result: Option<DesignCommentSendToken>,
    tx: &mut Tx,
) {
    let found = {
        let state = h.composer_mut();
        if state.pending_comment_save.as_ref().is_some_and(|p| p.save_id == save_id) {
            state.comment_send_pending = false;
            state.pending_comment_save.take().map(|p| (p, false))
        } else if let Some(pos) = state.detached_comment_saves.iter().position(|p| p.save_id == save_id) {
            state.detached_comment_saves.remove(pos).map(|p| (p, true))
        } else {
            None
        }
    };
    if let Some((prepared, detached)) = found {
        finish_prepared_send(h, prepared, Some(result), detached, tx);
    }
}

/// Settles an asynchronous `mark_design_comments_sent` save for a specific `chat_id` when
/// uniquely identified (matching either the active `pending_comment_save` or a detached save from
/// a previously open chat). Prefer [`settle_design_comment_save_by_id`]; when more than one save
/// for `chat_id` is in flight, this is a no-op so concurrent saves for the same chat cannot swap.
pub fn settle_design_comment_save_for_chat(
    h: &mut dyn ComposerHost,
    chat_id: &str,
    result: Option<DesignCommentSendToken>,
    tx: &mut Tx,
) {
    let found = {
        let state = h.composer_mut();
        let detached_matches = state.detached_comment_saves.iter().filter(|p| p.chat_id == chat_id).count();
        let active_match = usize::from(state.pending_comment_save.as_ref().is_some_and(|p| p.chat_id == chat_id));
        if detached_matches + active_match > 1 {
            None
        } else if let Some(pos) = state.detached_comment_saves.iter().position(|p| p.chat_id == chat_id) {
            state.detached_comment_saves.remove(pos).map(|p| (p, true))
        } else if state.pending_comment_save.as_ref().is_some_and(|p| p.chat_id == chat_id) {
            state.comment_send_pending = false;
            state.pending_comment_save.take().map(|p| (p, false))
        } else {
            None
        }
    };
    if let Some((prepared, detached)) = found {
        finish_prepared_send(h, prepared, Some(result), detached, tx);
    }
}

fn finish_prepared_send(
    h: &mut dyn ComposerHost,
    prepared: PendingDesignCommentSave,
    comment_result: Option<Option<DesignCommentSendToken>>,
    detached: bool,
    tx: &mut Tx,
) {
    let live_composer = !detached && prepared.chat_id == h.snapshot().chat_id;
    let comment_token = match comment_result {
        Some(None) => {
            const MSG: &str = "Couldn't save your design comments, so nothing was sent. Try again.";
            if live_composer {
                h.composer_mut().client_send_blocked_reason = Some(MSG.to_owned());
            } else {
                h.toast_error(MSG, None);
            }
            return;
        }
        Some(Some(token)) => Some(token),
        None => None,
    };
    // Exactly the chips that went into the attachments; a chip added while `markSent` was pending
    // stays for the next send.
    let chip_token = if !prepared.peeked_chip_ids.is_empty() {
        h.design_element_chip_store()
            .and_then(|store| store.borrow_mut().take(&prepared.chat_id, &prepared.peeked_chip_ids))
    } else {
        None
    };
    if let Err(err) = h.mark_draft_submission(&prepared.chat_id, &prepared.submission_text) {
        if let Some(token) = comment_token {
            h.finish_design_comment_send(token, false);
        }
        if let Some(token) = chip_token
            && let Some(store) = h.design_element_chip_store()
        {
            store.borrow_mut().finish_send(token, false);
        }
        if live_composer {
            h.composer_mut().send_error = Some(err.clone());
        }
        h.toast_error(&err, None);
        return;
    }
    let submitted = prepared.draft;
    if !live_composer {
        // The save was detached (or the open chat changed) while `mark_design_comments_sent` was
        // in flight: send directly to `prepared.chat_id` without touching or clearing the open
        // composer's draft (even if the user later returned to `prepared.chat_id` and typed more).
        let outcome = h.send_to_chat(&prepared.chat_id, submitted, prepared.mode, prepared.visualize);
        match outcome {
            Ok(()) => {
                let current_text = if prepared.chat_id == h.snapshot().chat_id {
                    h.composer().edit.text.clone()
                } else {
                    String::new()
                };
                h.settle_draft_submission(&prepared.chat_id, true, &current_text);
                if let Some(token) = comment_token {
                    h.finish_design_comment_send(token, true);
                }
                if let Some(token) = chip_token
                    && let Some(store) = h.design_element_chip_store()
                {
                    store.borrow_mut().finish_send(token, true);
                }
            }
            Err(reason) => {
                // Leave any unresolved draft marker intact (matching TS) and never clobber text
                // typed after returning to `prepared.chat_id`.
                if let Some(token) = comment_token {
                    h.finish_design_comment_send(token, false);
                }
                if let Some(token) = chip_token
                    && let Some(store) = h.design_element_chip_store()
                {
                    store.borrow_mut().finish_send(token, false);
                }
                h.toast_error(&reason, None);
            }
        }
        return;
    }
    {
        let state = h.composer_mut();
        state.skill_selection = selected_skill_composer_reducer(
            &state.skill_selection,
            SelectedSkillComposerAction::SendStarted { submitted_revision: prepared.submitted_skill_revision },
        );
        let optimistic_skill_revision = state.skill_selection.revision;
        state.sending = true;
        state.pending_send = Some(crate::state::PendingSend {
            chat_id: prepared.chat_id,
            draft: submitted.clone(),
            draft_attachments: prepared.draft_attachments,
            raw_text: prepared.raw_text,
            mentions: prepared.mentions,
            optimistic_skill_revision,
            design_comment_send: comment_token,
            design_chip_send: chip_token,
        });
        state.edit = rune::TextEdit::new("");
        state.attachments.clear();
        state.mentions.clear();
        state.grabbed_elements.clear();
        state.grabbed_chip_open = None;
        state.grabbed_chip_pinned = false;
        state.history_palette_suppress = None;
        state.client_send_blocked_reason = None;
        state.send_error = None;
    }
    h.persist_draft("");
    if prepared.visualize {
        let res = h.send_with_options(submitted, prepared.mode, true);
        settle_send(h, res, tx);
    } else if let Some(result) = h.send_deferred(submitted, prepared.mode) {
        settle_send(h, result, tx);
    } else {
        tx.focus(COMPOSER_INPUT_KEY, false);
    }
}

/// Settles a Steer submission's [`SteerDraftOutcome`] from the runtime: rejected or unknown
/// receipts restore the draft without replaying and surface the rejection notice.
pub fn settle_steer_outcome<H: ComposerHost, E: Into<String>>(
    h: &mut H,
    outcome: aiden_composer_core::queue::SteerDraftOutcome<E>,
    tx: &mut Tx,
) {
    use aiden_composer_core::queue::SteerDraftOutcome;
    match outcome {
        SteerDraftOutcome::Admitted => settle_send(h, Ok(()), tx),
        SteerDraftOutcome::Committed(reason) => {
            settle_send(h, Ok(()), tx);
            h.toast(committed_run_input_notice(reason), None);
        }
        SteerDraftOutcome::Queued { paused } => {
            settle_send(h, Ok(()), tx);
            h.toast(late_steer_queued_notice(paused), None);
        }
        SteerDraftOutcome::Rejected(reason) => {
            settle_send(h, Err(steer_rejection_message(reason).to_owned()), tx);
        }
        SteerDraftOutcome::Unknown(err) => {
            settle_send(h, Err(err.into()), tx);
        }
    }
}

/// Sends, queues or steers the draft (D9). Empty drafts, a stopping reply and a not-ready
/// chat send nothing.
pub fn submit(h: &mut dyn ComposerHost, tx: &mut Tx) {
    submit_with_alternate(h, tx, false);
}

fn submit_with_alternate(h: &mut dyn ComposerHost, tx: &mut Tx, alternate_busy: bool) {
    // `dictationPreviewing`: the live words on screen are not the draft yet, so nothing sends
    // until the final text replaces them. Without live words, typed text sends as in React.
    if h.voice_input().is_some_and(|v| v.previewing) {
        return;
    }
    if h.composer().history.open {
        let _ = commit_history(h, tx);
        return;
    }
    sync_design_chip_workspace(h);
    drop_foreign_mentions(h);
    let snap = h.snapshot();
    let state = h.composer();
    let text = state.edit.text.clone();
    let attachments = state.attachments.clone();
    let mentions = state.mentions.clone();
    let grabbed_elements = state.grabbed_elements.clone();
    let selected_skill = state.skill_selection.selected.clone();
    let submitted_skill_revision = state.skill_selection.revision;
    let has_design_comments = has_active_design_comments(h);
    let has_design_chips = has_active_design_element_chips(h);
    if state.sending
        || comment_send_pending_for_open_chat(h)
        || (text.trim().is_empty()
            && attachments.is_empty()
            && mentions.is_empty()
            && grabbed_elements.is_empty()
            && !has_design_comments
            && !has_design_chips)
    {
        return;
    }
    // `/design` and `/design off` run directly when design mode is available for this chat.
    if h.surfaces().slash_commands {
        let active_cmds = active_commands_for(h);
        if let Some((command, session)) = aiden_slash::core::parse_submitted_slash_command(&text, &active_cmds)
            .filter(|(command, _)| command.name == "design")
        {
            let avail = h.slash_command_availability(command);
            if !avail.available {
                let reason = avail.reason.unwrap_or_else(|| "That command is unavailable right now.".to_owned());
                h.composer_mut().client_send_blocked_reason = Some(reason);
                return;
            }
            pick_command(h, &session, command, tx);
            return;
        }
    }
    if let Some(selected) = &selected_skill {
        let (active_ws, catalog) = active_skill_catalog(h);
        match selected_skill_status(selected, active_ws.as_deref(), Some(&catalog), SkillCatalogState::Ready) {
            SelectedSkillStatus::Valid(_) => {}
            SelectedSkillStatus::Checking(reason) | SelectedSkillStatus::Invalid(reason) => {
                h.composer_mut().client_send_blocked_reason = Some(reason.clone());
                h.toast(&reason, None);
                return;
            }
        }
    }
    // Argument slash commands (`/visualize <prompt>`) run on Send when enabled.
    let mut visualize = false;
    let mut final_text = if mentions.is_empty() { text.clone() } else { message_with_mentions(text.trim(), &mentions) };
    if h.surfaces().slash_commands && h.supports_argument_slash_commands() {
        let trimmed = final_text.trim();
        if let Some(raw_arg) =
            trimmed.strip_prefix("/until").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)).or_else(
                || trimmed.strip_prefix("/done-when").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)),
            )
        {
            // `slashCommandAvailability` first: it says why (no chat, no folder, access off).
            if let Some(cmd) = SLASH_COMMANDS.iter().find(|c| c.name == "until") {
                let avail = h.slash_command_availability(cmd);
                if !avail.available {
                    if let Some(reason) = avail.reason {
                        h.composer_mut().send_error = Some(reason.clone());
                        h.toast(&reason, None);
                    }
                    return;
                }
                let checked = aiden_slash::actions::validate_slash_command_argument(cmd, raw_arg);
                if !checked.valid {
                    let reason = checked.reason.unwrap_or_else(|| "That command argument is invalid.".to_owned());
                    h.toast(&reason, None);
                    return;
                }
            }
            if !h.has_folder_access() {
                h.composer_mut().send_error = Some("Turn on folder access for this chat first.".to_owned());
                return;
            }
            let command = raw_arg.trim();
            if command.is_empty() {
                h.composer_mut().send_error = Some("Name the check to run, for example /until npm test.".to_owned());
                h.toast("Add the check after /until, for example /until npm test.", None);
                return;
            }
            let chat_id = h.snapshot().chat_id.clone();
            match h.set_until_goal(&chat_id, command) {
                Ok(()) => {
                    let state = h.composer_mut();
                    state.edit.clear();
                    state.slash = crate::SlashUi::default();
                    state.send_error = None;
                }
                // `followThrough`: `toast.error(error.message)` and the command stays in the draft.
                Err(err) => {
                    h.toast_error(&err, None);
                    h.composer_mut().send_error = Some(err);
                }
            }
            return;
        }
        if trimmed == "/follow" || trimmed == "/watch" {
            if let Some(cmd) = SLASH_COMMANDS.iter().find(|c| c.name == "follow") {
                let avail = h.slash_command_availability(cmd);
                if !avail.available {
                    if let Some(reason) = avail.reason {
                        h.toast(&reason, None);
                    }
                    return;
                }
            }
            let state = h.composer_mut();
            state.edit.clear();
            state.slash = crate::SlashUi::default();
            state.send_error = None;
            h.run_slash_command("follow", "");
            return;
        }
        if let Some(raw_arg) =
            trimmed.strip_prefix("/goal").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)).or_else(|| {
                trimmed.strip_prefix("/keep-going").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
            })
        {
            let mut arg = raw_arg.trim().to_owned();
            if let Some(cmd) = SLASH_COMMANDS.iter().find(|c| c.name == "goal") {
                let avail = h.slash_command_availability(cmd);
                if !avail.available {
                    if let Some(reason) = avail.reason {
                        h.toast(&reason, None);
                    }
                    return;
                }
                let checked = aiden_slash::actions::validate_slash_command_argument(cmd, raw_arg);
                if !checked.valid {
                    let reason = checked.reason.unwrap_or_else(|| "That command argument is invalid.".to_owned());
                    h.toast(&reason, None);
                    return;
                }
                arg = checked.value.unwrap_or_default();
            }
            if arg.is_empty()
                || arg.eq_ignore_ascii_case("pause")
                || arg.eq_ignore_ascii_case("resume")
                || arg.eq_ignore_ascii_case("clear")
            {
                let state = h.composer_mut();
                state.edit.clear();
                state.slash = crate::SlashUi::default();
                state.send_error = None;
                h.run_slash_command("goal", &arg);
                return;
            }
            if snap.is_generating || !snap.queued.is_empty() {
                h.toast("Finish the current answer first, then set the goal.", None);
                return;
            }
            // Normalize `/keep-going <objective>` to `/goal <objective>` so the send path's
            // `parse_goal_command` queues the goal for send.
            final_text = format!("/goal {arg}");
        } else if trimmed == "/worktree" || trimmed.starts_with("/worktree ") {
            let raw_arg = trimmed.strip_prefix("/worktree").unwrap_or("");
            let mut arg = raw_arg.trim().to_owned();
            if let Some(cmd) = SLASH_COMMANDS.iter().find(|c| c.name == "worktree") {
                let avail = h.slash_command_availability(cmd);
                if !avail.available {
                    if let Some(reason) = avail.reason {
                        h.toast(&reason, None);
                    }
                    return;
                }
                // `validateSlashCommandArgument`: an invalid branch name stays in the draft.
                let checked = aiden_slash::actions::validate_slash_command_argument(cmd, raw_arg);
                if !checked.valid {
                    let reason = checked.reason.unwrap_or_else(|| "That command argument is invalid.".to_owned());
                    h.toast(&reason, None);
                    return;
                }
                arg = checked.value.unwrap_or_default();
            }
            let state = h.composer_mut();
            state.edit.clear();
            state.slash = crate::SlashUi::default();
            state.send_error = None;
            h.run_slash_command("worktree", &arg);
            tx.blur();
            return;
        } else if let Some((command, session)) =
            aiden_slash::core::parse_submitted_slash_command(&text, &SLASH_COMMANDS)
                .filter(|(command, _)| command.name == "btw")
        {
            // `parseSubmittedSlashCommand` → `selectSlashResult`: a typed `/btw <question>` runs
            // the side question (`submitComposerInstruction("btw")`) instead of sending as text.
            let avail = h.slash_command_availability(command);
            if !avail.available {
                let reason = avail.reason.unwrap_or_else(|| "That command is unavailable right now.".to_owned());
                h.composer_mut().client_send_blocked_reason = Some(reason);
                return;
            }
            pick_command(h, &session, command, tx);
            return;
        } else if trimmed == "/visualize" {
            h.toast("Add what to visualize after /visualize, then send.", None);
            return;
        } else if let Some(rest) = trimmed.strip_prefix("/visualize ") {
            let prompt = rest.trim();
            if prompt.is_empty() {
                h.toast("Add what to visualize after /visualize, then send.", None);
                return;
            }
            final_text = prompt.to_owned();
            visualize = true;
        }
    }
    if final_text.len() > MAX_CHAT_MESSAGE_CONTENT_BYTES {
        h.composer_mut().client_send_blocked_reason = Some("Message text exceeds the 1 MB limit.".to_owned());
        return;
    }
    let mode = if snap.is_generating {
        if snap.stopping {
            return;
        }
        let text_only = attachments.is_empty() && grabbed_elements.is_empty() && selected_skill.is_none();
        // `effectiveBusySendMode(busyChoice ?? busyDefault, steerEligible)`.
        let effective = if snap.busy_mode == BusySendMode::Steer && snap.steer_available && text_only {
            BusySendMode::Steer
        } else {
            BusySendMode::Queue
        };
        // Mod+Enter while busy sends the other way (`busyMode === "queue" ? "steer" : "queue"`).
        let mode = match (alternate_busy, effective) {
            (true, BusySendMode::Queue) => BusySendMode::Steer,
            (true, BusySendMode::Steer) => BusySendMode::Queue,
            (false, mode) => mode,
        };
        if mode == BusySendMode::Steer && !text_only {
            h.composer_mut().client_send_blocked_reason = Some(
                "Steer accepts text only. Remove attachments, browser elements, and the selected skill first."
                    .to_owned(),
            );
            return;
        }
        if mode == BusySendMode::Steer && !snap.steer_available {
            // `if (!onSteer) throw new Error(...)`: the failure toasts and the draft stays.
            h.toast_error("Steer is unavailable for this response.", None);
            return;
        }
        if mode == BusySendMode::Steer { SendMode::Steer } else { SendMode::Queue }
    } else if snap.ready {
        SendMode::Send
    } else {
        return;
    };
    let chat_id = h.snapshot().chat_id.clone();
    let supports_images = !h.snapshot().text_only_model;
    // Steer takes text only, so queued design comments and pointed-at elements wait for the next send.
    let tray_comments = if mode != SendMode::Steer { active_design_comment_tray(h) } else { None };
    let peeked_chips = if mode != SendMode::Steer && element_chips_live(h) {
        h.design_element_chip_store().and_then(|store| store.borrow().peek(&chat_id))
    } else {
        None
    };
    let draft_attachments = attachments.clone();
    let mut send_attachments = attachments;
    let mut send_text = final_text;
    if let Some(tray) = &tray_comments {
        let seq = {
            let st = h.composer_mut();
            st.design_attachment_seq += 1;
            st.design_attachment_seq
        };
        let Some(extra) = design_comment_attachments(tray, &send_attachments, supports_images, &format!("dc-{seq}"))
        else {
            h.composer_mut().client_send_blocked_reason =
                Some("Remove some attachments to send your design comments with this message.".to_owned());
            return;
        };
        send_attachments.extend(extra);
        if send_text.trim().is_empty() {
            send_text = empty_design_comments_sentence(tray.comments.len()).to_owned();
        }
    }
    // The elements fit in the room the comments left; nothing is taken or marked until both fit.
    if let Some(peeked) = &peeked_chips {
        let seq = {
            let st = h.composer_mut();
            st.design_attachment_seq += 1;
            st.design_attachment_seq
        };
        let Some(extra) = design_element_attachments(
            &peeked.chips,
            &peeked.crops,
            &send_attachments,
            supports_images,
            &format!("de-{seq}"),
        ) else {
            h.composer_mut().client_send_blocked_reason =
                Some("Remove some attachments to send the design elements you pointed at.".to_owned());
            return;
        };
        send_attachments.extend(extra);
        if send_text.trim().is_empty() {
            send_text = empty_design_chips_sentence(&peeked.chips).to_owned();
        }
    }
    if tray_comments.is_none()
        && peeked_chips.is_none()
        && send_text.trim().is_empty()
        && draft_attachments.is_empty()
        && grabbed_elements.is_empty()
    {
        return;
    }
    let submission_text =
        if mentions.is_empty() { text.clone() } else { message_with_mentions(text.trim(), &mentions) };
    let peeked_chip_ids: Vec<String> =
        peeked_chips.as_ref().map(|p| p.chips.iter().map(|c| c.id().to_owned()).collect()).unwrap_or_default();
    let submitted =
        SubmittedDraft { text: send_text, attachments: send_attachments, skill: selected_skill, grabbed_elements };
    let save_id = {
        let state = h.composer_mut();
        state.design_comment_save_seq = state.design_comment_save_seq.wrapping_add(1).max(1);
        state.design_comment_save_seq
    };
    let prepared = PendingDesignCommentSave {
        save_id,
        chat_id: chat_id.clone(),
        draft: submitted,
        draft_attachments,
        raw_text: text,
        submission_text,
        mentions,
        submitted_skill_revision,
        mode,
        visualize,
        peeked_chip_ids,
    };
    if let Some(tray) = tray_comments {
        let ids: Vec<String> = tray.comments.iter().map(|c| c.id.clone()).collect();
        h.composer_mut().comment_send_pending = true;
        match h.mark_design_comments_sent(&chat_id, &ids, save_id) {
            MarkDesignCommentsResult::Pending => {
                let state = h.composer_mut();
                if let Some(prev) = state.pending_comment_save.replace(prepared) {
                    state.detached_comment_saves.push_back(prev);
                }
                return;
            }
            MarkDesignCommentsResult::Ready(result) => {
                h.composer_mut().comment_send_pending = false;
                finish_prepared_send(h, prepared, Some(result), false, tx);
                return;
            }
        }
    }
    finish_prepared_send(h, prepared, None, false, tx);
}

/// The shell's capture-phase keys: prompt history browsing, `@` mention picker, slash palette,
/// Backspace removal of mention chips, and Esc closing menus or stopping an empty reply.
fn shell_keys(h: &mut dyn ComposerHost, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.focused().is_none_or(|k| !k.ends_with(COMPOSER_INPUT_KEY)) {
        return false;
    }
    unwind_blocked_history(h);
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift;
    let composing = h.composer().edit.is_composing();

    if h.composer().history.open {
        match ev.key {
            Key::Up if plain && !composing => return step_history_up(h, tx),
            Key::Down if plain && !composing => return step_history_down(h, tx),
            Key::Enter if plain && !composing => return commit_history(h, tx),
            Key::Escape if plain && !composing => return escape_history(h, tx),
            Key::Enter if ev.mods.alt && !composing => {
                if h.supports_history_fork() && h.slash_session_blocked_reason().is_none() {
                    let entries = h.history_entries();
                    let active_id = h.composer().history.active_id.clone();
                    if let Some(id) = active_id
                        .as_deref()
                        .and_then(|aid| entries.iter().find(|entry| entry.id == aid))
                        .and_then(|entry| entry.fork_message_id.clone())
                    {
                        let saved = h.composer().history.saved_draft.clone();
                        let st = h.composer_mut();
                        st.history.open = false;
                        st.history.active_id = None;
                        st.edit = rune::TextEdit::new(&saved);
                        st.edit.set_caret(saved.len());
                        h.fork_chat_at(&id, "before");
                    }
                }
                return true;
            }
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
                detach_history(h);
                return false;
            }
            _ => {}
        }
    }

    if let Some(session) = mention_session(h) {
        let current = session.active_index(h.composer().mention_selected.as_deref());
        let loading = matches!(session.files, crate::MentionFiles::Loading);
        let crate::views::mentions::MentionSession { trigger, candidates, .. } = session;
        let last = candidates.len().saturating_sub(1);
        match ev.key {
            Key::Down | Key::Up if plain && !candidates.is_empty() => {
                let next = if ev.key == Key::Down {
                    if current >= last { 0 } else { current + 1 }
                } else if current == 0 {
                    last
                } else {
                    current - 1
                };
                if let Some((candidate, _)) = candidates.get(next) {
                    h.composer_mut().mention_selected = Some(candidate.path.clone());
                    tx.scroll_into_view_in(MENTION_LIST_KEY, mention_option_key(&candidate.path));
                }
                return true;
            }
            Key::Enter | Key::Tab if plain && !candidates.is_empty() => {
                if let Some((candidate, _)) = candidates.get(current) {
                    pick_mention(h, &trigger, candidate, tx);
                }
                return true;
            }
            // Until the files arrive, Enter waits rather than sending the half-typed `@query`.
            Key::Enter if plain && loading => return true,
            Key::Escape if plain => {
                h.composer_mut().mention_dismissed_trigger = Some(trigger.start);
                return true;
            }
            _ => {}
        }
    }

    if !composing && let Some(session) = slash_session(h) {
        match session.kind {
            SlashSessionKind::Command => {
                let rows = slash_rows(&session, &active_commands_for(h));
                let selectable: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, cmd))| h.slash_command_availability(cmd).available)
                    .map(|(i, _)| i)
                    .collect();
                if !rows.is_empty() {
                    let current_pos = h
                        .composer()
                        .slash
                        .selected
                        .as_ref()
                        .and_then(|id| selectable.iter().position(|&idx| rows[idx].0 == *id))
                        .unwrap_or(0);
                    match ev.key {
                        Key::Down | Key::Up | Key::Home | Key::End if !selectable.is_empty() => {
                            let last = selectable.len() - 1;
                            let next_pos = match ev.key {
                                Key::Down => {
                                    if current_pos >= last {
                                        0
                                    } else {
                                        current_pos + 1
                                    }
                                }
                                Key::Up => {
                                    if current_pos == 0 {
                                        last
                                    } else {
                                        current_pos - 1
                                    }
                                }
                                Key::Home => 0,
                                Key::End => last,
                                _ => current_pos,
                            };
                            let idx = selectable[next_pos];
                            h.composer_mut().slash.selected = Some(rows[idx].0.clone());
                            // The listbox scrolls; keep the keyboard's row in view.
                            tx.scroll_into_view_in(SLASH_KEY, slash_option_key(&rows[idx].1));
                            return true;
                        }
                        Key::Enter | Key::Tab if !ev.mods.shift && !selectable.is_empty() => {
                            let idx = selectable[current_pos];
                            pick_command(h, &session, &rows[idx].1, tx);
                            return true;
                        }
                        Key::Escape => {
                            h.composer_mut().slash.dismissed = Some(session.token.clone());
                            return true;
                        }
                        _ => {}
                    }
                }
            }
            SlashSessionKind::Skill => {
                let (_, skills) = active_skill_catalog(h);
                let rows = skill_rows(&session, &skills);
                let selectable: Vec<usize> =
                    rows.iter().enumerate().filter(|(_, (_, skill))| skill.available).map(|(i, _)| i).collect();
                match ev.key {
                    Key::Escape => {
                        h.composer_mut().slash.dismissed = Some(session.token.clone());
                        return true;
                    }
                    Key::Down | Key::Up | Key::Home | Key::End if !selectable.is_empty() => {
                        let current_pos = h
                            .composer()
                            .slash
                            .selected
                            .as_ref()
                            .and_then(|id| selectable.iter().position(|&idx| rows[idx].0 == *id))
                            .unwrap_or(0);
                        let last = selectable.len() - 1;
                        let next_pos = match ev.key {
                            Key::Down => {
                                if current_pos >= last {
                                    0
                                } else {
                                    current_pos + 1
                                }
                            }
                            Key::Up => {
                                if current_pos == 0 {
                                    last
                                } else {
                                    current_pos - 1
                                }
                            }
                            Key::Home => 0,
                            Key::End => last,
                            _ => current_pos,
                        };
                        let idx = selectable[next_pos];
                        h.composer_mut().slash.selected = Some(rows[idx].0.clone());
                        tx.scroll_into_view_in(SLASH_KEY, skill_option_key(&rows[idx].1));
                        return true;
                    }
                    Key::Enter | Key::Tab if !ev.mods.shift && !selectable.is_empty() => {
                        let current_pos = h
                            .composer()
                            .slash
                            .selected
                            .as_ref()
                            .and_then(|id| selectable.iter().position(|&idx| rows[idx].0 == *id))
                            .unwrap_or(0);
                        let idx = selectable[current_pos];
                        pick_skill(h, &session, &rows[idx].1, tx);
                        return true;
                    }
                    _ => {}
                }
            }
        }
    }

    if ev.key == Key::Enter
        && (ev.mods.cmd || ev.mods.ctrl)
        && !ev.mods.shift
        && !ev.mods.alt
        && !composing
        && h.snapshot().is_generating
    {
        submit_with_alternate(h, tx, true);
        return true;
    }

    if ev.key == Key::Up && plain && !composing {
        let st = h.composer();
        if !st.busy_menu_open && !st.approvals_menu_open && !st.picker.open && step_history_up(h, tx) {
            return true;
        }
    }

    if ev.key == Key::Backspace && plain && !composing {
        let st = h.composer();
        // Backspace at the very start takes the last chip, whole (mentions first, then grabbed elements).
        if st.edit.focus == 0 && st.edit.anchor == 0 && !st.mentions.is_empty() {
            if let Some(removed) = h.composer_mut().mentions.pop() {
                announce_mention(h, format!("Removed {}.", removed.path));
            }
            return true;
        }
        if st.edit.focus == 0 && st.edit.anchor == 0 && !st.grabbed_elements.is_empty() && !st.sending {
            if let Some(last) = st.grabbed_elements.last().map(|e| e.id.clone()) {
                crate::grab::remove_grabbed_element(h.composer_mut(), &last);
            }
            return true;
        }
    }

    if ev.key == Key::Escape && plain && !composing {
        if h.composer().picker.open {
            close_picker(h, tx);
            return true;
        }
        if h.composer().busy_menu_open {
            close_busy_menu(h, tx);
            return true;
        }
        if h.composer().approvals_menu_open {
            h.composer_mut().approvals_menu_open = false;
            h.composer_mut().approvals_highlighted = None;
            return true;
        }
        if h.overlay_open() {
            return false;
        }
        let snap = h.snapshot();
        let st = h.composer();
        let draft_empty = st.edit.text.is_empty()
            && st.attachments.is_empty()
            && st.mentions.is_empty()
            && st.grabbed_elements.is_empty()
            && !has_active_design_comments(h)
            && !has_active_design_element_chips(h);
        if snap.is_generating && !snap.stopping && draft_empty {
            h.stop();
            return true;
        }
    }
    false
}

/// `ICONS[command.icon]` (`composer-slash-palette.tsx`).
fn command_icon(icon: SlashCommandIcon) -> &'static rune::Icon {
    use SlashCommandIcon as I;
    match icon {
        I::Access => &lucide::LOCK_KEYHOLE,
        I::Appearance => &lucide::PALETTE,
        I::Assistant => &lucide::BOT,
        I::Chat => &lucide::MESSAGE_SQUARE,
        I::Check => &lucide::LIST_CHECKS,
        I::Copy => &lucide::CLIPBOARD,
        I::Clone => &lucide::COPY_PLUS,
        I::Design => &lucide::PENCIL_RULER,
        I::Editor => &lucide::CODE_XML,
        I::Environment => &lucide::FOLDER_COG,
        I::Export => &lucide::DOWNLOAD,
        I::Fork => &lucide::GIT_FORK,
        I::Hotkeys => &lucide::KEYBOARD,
        I::Mcp => &lucide::SERVER,
        I::Model => &lucide::MONITOR_COG,
        I::New => &lucide::PLUS,
        I::Logout => &lucide::LOG_OUT,
        I::Providers => &lucide::WRENCH,
        I::PullRequest => &lucide::GIT_PULL_REQUEST,
        I::Goal => &lucide::REPEAT,
        I::Rename => &lucide::PENCIL,
        I::Review => &lucide::FILE_SEARCH,
        I::Settings => &lucide::SETTINGS,
        I::Sidebar => &lucide::PANEL_LEFT,
        I::Skills => &aiden_icons::marks::AIDEN,
        I::Session => &lucide::INFO,
        I::Terminal => &lucide::SQUARE_TERMINAL,
        I::Worktree => &lucide::FOLDER_GIT_2,
    }
}

/// `max-h-[min(24rem,52vh)]`: the list's cap (the anchored overlay also fits the room above).
const SLASH_LIST_MAX_H: f32 = 384.0;
/// The `52vh` half of the cap.
const SLASH_LIST_MAX_VH: f32 = 0.52;
/// The list's `mask-image` ramps: transparent at the edge to opaque `0.4rem` in.
const SLASH_LIST_EDGE_FADE: f32 = 6.4;
/// `max-[520px]:hidden`: a narrower window drops the detail column.
const SLASH_DETAIL_MIN_VIEWPORT_W: f32 = 520.0;

/// `min(24rem, 52vh)`, or the 24rem cap alone before the host reports the window's height.
pub fn slash_list_max_height(viewport_h: f32) -> f32 {
    if viewport_h > 0.0 { SLASH_LIST_MAX_H.min(viewport_h * SLASH_LIST_MAX_VH) } else { SLASH_LIST_MAX_H }
}

fn slash_option_key(command: &SlashCommandDefinition) -> String {
    format!("slash-option-{}", command.name)
}

fn skill_option_key(skill: &SkillCatalogEntry) -> String {
    format!("slash-option-skill-{}", skill.invocation_id)
}

/// Renders the composer slash palette overlay element tree for the current draft session.
pub fn slash_palette_view<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    slash_palette(host, false, p, t)
}

/// The slash palette: an out-of-flow overlay over the shell's top edge (`absolute inset-x-3
/// bottom-full mb-2 rounded-dialog bg-popover/98 shadow-popover`), so it never resizes the dock.
fn slash_palette<H: ComposerHost + 'static>(host: &H, has_context_bar: bool, p: &Pal, t: &Type) -> El {
    let Some(session) = slash_session(host) else { return el() };
    let width = (host.composer().shell_width - 24.0).max(0.0);
    // `max-w-[58%]` of the row's content box: the palette less the list's padding (8 each side),
    // its scrollbar gutter and the row's own padding (10 each side).
    let detail_max = if width > 0.0 { (width - 36.0 - SCROLLBAR_GUTTER).max(0.0) * 0.58 } else { f32::INFINITY };
    let [viewport_w, viewport_h] = host.composer().viewport;
    let show_detail = viewport_w <= 0.0 || viewport_w >= SLASH_DETAIL_MIN_VIEWPORT_W;

    let (label, truncated, list) = match session.kind {
        SlashSessionKind::Command => {
            let commands = active_commands_for(host);
            let (rows, truncated) = match rank_slash_results(&session.query, &[], SlashSessionKind::Command, &commands)
            {
                Ok(ranked) => (
                    ranked
                        .results
                        .into_iter()
                        .filter_map(|r| match r {
                            SlashResult::Command { id, command, .. } => Some((id, *command)),
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                    ranked.truncated,
                ),
                Err(_) => (Vec::new(), false),
            };
            if rows.is_empty() {
                return el();
            }
            let availabilities: Vec<aiden_slash::actions::SlashCommandAvailabilityResult> =
                rows.iter().map(|(_, cmd)| host.slash_command_availability(cmd)).collect();
            let first_available = availabilities.iter().position(|a| a.available);
            let selected = host
                .composer()
                .slash
                .selected
                .as_ref()
                .and_then(|id| rows.iter().position(|(rid, _)| rid == id))
                .filter(|&idx| availabilities.get(idx).is_some_and(|a| a.available))
                .or(first_available);
            let mut list = col()
                .key(SLASH_KEY)
                .role("listbox")
                .label("Slash commands")
                .w_full()
                // `p-2 overflow-y-auto`: the scroller reserves the scrollbar gutter (`scrollbar-gutter:
                // stable`), so the rows end 11 pt short of the right padding.
                .padding(8.0)
                .pr(8.0 + SCROLLBAR_GUTTER)
                .max_h(slash_list_max_height(viewport_h))
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .clip_fade_linear(0.0, SLASH_LIST_EDGE_FADE, 0.0, SLASH_LIST_EDGE_FADE);
            for (i, (id, command)) in rows.into_iter().enumerate() {
                let avail = &availabilities[i];
                let available = avail.available;
                let on = available && selected == Some(i);
                let session = session.clone();
                let detail_text = if available {
                    command.description.to_owned()
                } else {
                    avail.reason.clone().unwrap_or_else(|| command.description.to_owned())
                };
                let detail = show_detail.then(|| {
                    text(detail_text.clone())
                        .font(t.small)
                        .color(p.text3)
                        .truncate()
                        .min_w(0.0)
                        .max_w(detail_max)
                        .align(Align::End)
                });
                let mut title_el = text(command.title)
                    .font(rune::TextStyle { weight: 500.0, ..t.strong })
                    .color(p.text)
                    .truncate()
                    .min_w(0.0);
                for range in title_ranges(command.title, &session.query) {
                    title_el = title_el.text_highlight(
                        TextHighlight::new(byte_range(command.title, &range), aiden_ui::pal::CLEAR).color(p.match_text),
                    );
                }
                let mut item = row()
                    .key(slash_option_key(&command))
                    .role("option")
                    // React's option has no aria-label: its name is the title then the description.
                    .label(format!("{} {}", command.title, detail_text))
                    .description(detail_text)
                    .focus_selected(on)
                    .disabled(!available)
                    .items_center()
                    .gap(8.0)
                    .min_h(40.0)
                    .px(10.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.menu)
                    // `bg-control` when selected, else `hover:bg-list-hover`; the hover fill draws over
                    // the fill, so the selected row has none.
                    .fill(if on { p.control } else { aiden_ui::pal::CLEAR })
                    .hover_fill(if on || !available { aiden_ui::pal::CLEAR } else { p.list_hover })
                    // `onPointerMove`: the pointer selects the row it moves over.
                    .on_pointer_move_local({
                        let id = id.clone();
                        move |h: &mut H, _ev, _tx| {
                            if available && h.composer().slash.selected.as_deref() != Some(id.as_str()) {
                                h.composer_mut().slash.selected = Some(id.clone());
                            }
                        }
                    })
                    .on_press(move |h: &mut H, tx: &mut Tx| pick_command(h, &session, &command, tx))
                    .child(row().w(28.0).h(28.0).items_center().justify_center().child(
                        icon(command_icon(command.icon), 18.0).color(if on { p.text } else { p.text2 }).a11y_hidden(),
                    ))
                    .child(row().min_w(0.0).grow(1.0).child(title_el))
                    .children(detail)
                    .child(el().key(id).a11y_hidden());
                if !available {
                    item = item.opacity(0.45);
                }
                list = list.child(item);
            }
            ("Slash commands", truncated, list)
        }
        SlashSessionKind::Skill => {
            let (_, skills) = active_skill_catalog(host);
            let (rows, truncated) = match rank_slash_results(&session.query, &skills, SlashSessionKind::Skill, &[]) {
                Ok(ranked) => (
                    ranked
                        .results
                        .into_iter()
                        .filter_map(|r| match r {
                            SlashResult::Skill { id, skill, .. } => Some((id, skill)),
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                    ranked.truncated,
                ),
                Err(_) => (Vec::new(), false),
            };
            let selected = host
                .composer()
                .slash
                .selected
                .as_ref()
                .and_then(|id| rows.iter().position(|(rid, _)| rid == id))
                .unwrap_or(0);
            let mut list = col()
                .key(SLASH_KEY)
                .role("listbox")
                .label("Skills")
                .w_full()
                .padding(8.0)
                .pr(8.0 + SCROLLBAR_GUTTER)
                .max_h(slash_list_max_height(viewport_h))
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .clip_fade_linear(0.0, SLASH_LIST_EDGE_FADE, 0.0, SLASH_LIST_EDGE_FADE);
            if rows.is_empty() {
                list = list.child(
                    row()
                        .key("slash-skills-empty")
                        .min_h(44.0)
                        .items_center()
                        .gap(10.0)
                        .px(10.0)
                        .child(icon(&aiden_icons::marks::AIDEN, 16.0).color(p.text2).a11y_hidden())
                        .child(text("No skills match this query.").font(t.small).color(p.text2)),
                );
            } else {
                for (i, (id, skill)) in rows.into_iter().enumerate() {
                    let on = i == selected;
                    let available = skill.available;
                    let session = session.clone();
                    let title = format!("${}", skill.name);
                    let source = skill_source_label(skill.source);
                    let detail_text = if available {
                        skill.description.clone()
                    } else {
                        skill.unavailable_reason.clone().unwrap_or_default()
                    };
                    let option_label = if detail_text.is_empty() {
                        format!("{title} {source}")
                    } else {
                        format!("{title} {source} {detail_text}")
                    };
                    let detail = show_detail.then(|| {
                        text(detail_text.clone())
                            .font(t.small)
                            .color(p.text3)
                            .truncate()
                            .min_w(0.0)
                            .max_w(detail_max)
                            .align(Align::End)
                    });
                    let mut item = row()
                        .key(skill_option_key(skill))
                        .role("option")
                        .label(option_label)
                        .focus_selected(on)
                        .disabled(!available)
                        .items_center()
                        .gap(8.0)
                        .min_h(40.0)
                        .px(10.0)
                        .py(6.0)
                        .radius(aiden_theme::generated::RADII.menu)
                        .fill(if on && available { p.control } else { aiden_ui::pal::CLEAR })
                        .hover_fill(if on || !available { aiden_ui::pal::CLEAR } else { p.list_hover })
                        .on_pointer_move_local({
                            let id = id.clone();
                            move |h: &mut H, _ev, _tx| {
                                if available && h.composer().slash.selected.as_deref() != Some(id.as_str()) {
                                    h.composer_mut().slash.selected = Some(id.clone());
                                }
                            }
                        })
                        .on_press({
                            let skill = skill.clone();
                            move |h: &mut H, tx: &mut Tx| pick_skill(h, &session, &skill, tx)
                        })
                        .child(
                            row().w(28.0).h(28.0).items_center().justify_center().child(
                                icon(&aiden_icons::marks::AIDEN, 18.0)
                                    .color(if on && available { p.text } else { p.text2 })
                                    .a11y_hidden(),
                            ),
                        )
                        .child(
                            row()
                                .min_w(0.0)
                                .grow(1.0)
                                .items_center()
                                .gap(8.0)
                                .child(
                                    text(title)
                                        .font(rune::TextStyle { weight: 500.0, ..t.strong })
                                        .color(p.text)
                                        .truncate()
                                        .min_w(0.0),
                                )
                                .child(text(source).font(t.small).color(p.text3).truncate().max_w(112.0)),
                        )
                        .children(detail)
                        .child(el().key(id).a11y_hidden());
                    if !available {
                        item = item.opacity(0.45);
                    }
                    list = list.child(item);
                }
            }
            ("Skills", truncated, list)
        }
    };
    let _ = label;
    let mut palette = col()
        .key("slash-palette-overlay")
        .clip_rounded(aiden_theme::generated::RADII.dialog)
        .radius(aiden_theme::generated::RADII.dialog)
        .fill(p.popover.alpha(p.popover.a * 0.98))
        .backdrop_blur(24.0)
        // `bottom-full mb-2` against the composer root; raise above the composer card and clear
        // the context bar when one sits above `COMPOSER_KEY`.
        .anchored_fit(COMPOSER_KEY.to_owned(), Side::Top, Align::Center, if has_context_bar { 36.0 } else { 8.0 })
        .raise()
        .child(list);
    if width > 0.0 {
        palette = palette.w(width);
    }
    if truncated {
        palette = palette.child(
            text("Refine the query to see more results.")
                .font(t.mini)
                .color(p.text3)
                .px(12.0)
                .py(6.0)
                .w_full()
                .border_sides([1.0, 0.0, 0.0, 0.0], p.separator),
        );
    }
    // The palette's polite announcement (sr-only): the full Electron command catalog size,
    // exactly as `useDebouncedAnnouncement` renders it. The v0.1 port hides the later commands'
    // rows (plan 8.2) but the reference counts them.
    // `$` mode announces its own matches (`No matching skills.` / `N skills.`).
    let announcement = match session.kind {
        SlashSessionKind::Skill => {
            let (_, skills) = active_skill_catalog(host);
            match skill_rows(&session, &skills).len() {
                0 => "No matching skills.".to_owned(),
                n => format!("{n} skill{}.", if n == 1 { "" } else { "s" }),
            }
        }
        _ => {
            let design_offered = active_design_controls(host).is_some();
            let command_count = SLASH_COMMANDS.iter().filter(|c| design_offered || c.name != "design").count();
            format!("{command_count} command{}.", if command_count == 1 { "" } else { "s" })
        }
    };
    palette = palette.child(sr_only(row().role("status").child(text(announcement).font(t.small).color(p.text3))));
    shadows(palette, p.elevation.popover)
}

/// Key of the queued-message edit dialog and its input.
const QUEUED_EDIT_DIALOG_KEY: &str = "queued-edit-dialog";
const QUEUED_EDIT_INPUT_KEY: &str = "queued-edit-input";
/// The space an inline-block `Textarea` leaves under itself in its parent's line box: the
/// UI font size with the case's `line-height: 1.5` (21 pt at UI size 14). The strut's
/// descent depends on the UI face (5 pt for the macOS system font, 6 pt for the Linux goldens'
/// Liberation Sans), so it comes from [`aiden_theme::font_metrics`], as Chromium derives it.
fn textarea_line_strut(t: &Type) -> f32 {
    aiden_theme::font_metrics::inline_block_descent(t.ui_font_size, t.ui_font_size * 1.5)
}

/// `QueuedMessages` (`queued-messages.tsx`): a "Queued messages" section above the composer with
/// a status line, Pause/Resume, one row per message (drag handle with Alt+Arrow reorder, text,
/// Steer, Delete, Edit) and the note about where unsent messages live.
fn queued_row<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let queued = &snap.queued;
    if queued.is_empty() {
        return el();
    }
    let paused = host.queue_paused();
    let editing = host.composer().queued_editing_id.as_deref();
    let mut suffix = " queued".to_owned();
    if paused {
        suffix.push_str(" · Paused");
    } else if snap.compacting && snap.queue_during_compaction {
        suffix.push_str(" · Sends after compaction");
    }
    let can_steer = snap.is_generating && !snap.stopping && snap.steer_available;

    let header = row()
        .key("queued-messages-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(4.0)
        // `{n} queued` is two text nodes inside the status span: separate StaticTexts in the
        // accessibility tree, and the status itself is unnamed.
        .child(
            row()
                .role("status")
                .gap(0.0)
                .child(text(queued.len().to_string()).font(t.small).color(p.text3))
                .child(text(suffix).font(t.small).color(p.text3)),
        )
        .child(
            Button::<H>::new("queued-toggle-pause", if paused { "Resume queue" } else { "Pause queue" })
                .variant(Variant::Transparent)
                .size(Size::Small)
                .padding(4.0)
                .on_press(move |h: &mut H, _| h.set_queue_paused(!paused))
                .build(p, t),
        );

    let count = queued.len();
    let mut list = col().role("list").w_full();
    for (idx, message) in queued.iter().enumerate() {
        let ordinal = idx + 1;
        let id_move = message.id.clone();
        let id_edit = message.id.clone();
        let id_steer = message.id.clone();
        let id_remove = message.id.clone();
        let edit_initial = message.text.clone();
        let shown = if message.text.is_empty() {
            message.attachments.iter().map(|a| a.name.as_str().to_owned()).collect::<Vec<_>>().join(", ")
        } else {
            message.text.clone()
        };
        let mut item = row()
            .key(format!("queued-{}", message.id))
            .role("listitem")
            .min_w(0.0)
            .items_center()
            .gap(4.0)
            .py(2.0)
            .radius(aiden_theme::generated::RADII.control)
            .child(
                row()
                    .key(format!("queued-reorder-{}", message.id))
                    .role("button")
                    .label(format!("Reorder queued message {ordinal}"))
                    .help("Drag to reorder, or use Alt+Arrow Up/Down")
                    .focusable(true)
                    .focus_default(p)
                    .w(32.0)
                    .h(32.0)
                    .items_center()
                    .justify_center()
                    .radius(aiden_theme::generated::RADII.control)
                    .hover_fill(p.list_hover)
                    .child(icon(&lucide::GRIP_VERTICAL, 14.0).color(p.text3).a11y_hidden())
                    .on_key(move |h: &mut H, ev: &KeyEvent, _tx: &mut Tx| {
                        if ev.mods.alt && matches!(ev.key, Key::Up | Key::Down) {
                            let delta = if ev.key == Key::Up { -1 } else { 1 };
                            if (idx as isize + delta) >= 0 && ((idx as isize + delta) as usize) < count {
                                h.reorder_queued(&id_move, delta);
                            }
                            return true;
                        }
                        false
                    }),
            );
        if let Some(first) = message.attachments.first() {
            let leading = if first.kind == aiden_protocol::AttachmentKind::Image && first.data.is_some() {
                let thumb = el()
                    .w(32.0)
                    .h(32.0)
                    .radius(6.0)
                    .clip_rounded(6.0)
                    .fill(p.control)
                    .role("image")
                    .label(first.name.as_str().to_owned());
                match host.attachment_thumbnail(first) {
                    Some(image) => thumb.pixels(image.pixels()),
                    None => thumb,
                }
            } else {
                icon(&lucide::FILE_TEXT, 20.0).color(p.text3).a11y_hidden()
            };
            item = item.child(leading);
        }
        item = item
            .child(text(shown).font(t.regular).color(p.text).help(message.text.clone()).truncate().min_w(0.0).grow(1.0))
            .child(
                Button::<H>::new(
                    format!("queued-steer-{}", message.id),
                    format!("Steer with queued message {ordinal}"),
                )
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::CORNER_DOWN_RIGHT)
                .icon_only()
                .disabled(!can_steer || editing == Some(message.id.as_str()) || !can_steer_queued_message(message))
                .on_press(move |h: &mut H, tx| {
                    h.steer_queued(&id_steer);
                    tx.focus(COMPOSER_INPUT_KEY, false);
                })
                .build(p, t)
                .press_on_return()
                .help(if can_steer_queued_message(message) {
                    "Steer · Add as guidance to the running response"
                } else {
                    "Steer accepts text only"
                }),
            )
            .child(
                Button::<H>::new(format!("queued-remove-{}", message.id), format!("Delete queued message {ordinal}"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::TRASH_2)
                    .icon_only()
                    .on_press(move |h: &mut H, tx| {
                        h.remove_queued(&id_remove);
                        tx.focus(COMPOSER_INPUT_KEY, false);
                    })
                    .build(p, t)
                    .press_on_return(),
            )
            .child(
                Button::<H>::new(format!("queued-edit-{}", message.id), format!("Edit queued message {ordinal}"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::ELLIPSIS)
                    .icon_only()
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        // `queue.edit`: the host holds this row back while it is being edited.
                        if !h.begin_queued_edit(&id_edit) {
                            return;
                        }
                        let st = h.composer_mut();
                        st.queued_editing_id = Some(id_edit.clone());
                        st.queued_edit_text = rune::TextEdit::new(&edit_initial);
                        st.queued_edit_text.set_caret(edit_initial.len());
                        tx.focus(QUEUED_EDIT_INPUT_KEY, false);
                    })
                    .build(p, t)
                    .press_on_return()
                    .has_popup(rune::HasPopup::Dialog),
            );
        list = list.child(item);
    }

    // `mx-3 rounded-t-xl bg-context-bar px-2 py-1.5`.
    col()
        .key("queued-messages")
        .role("region")
        .label("Queued messages")
        .mx(12.0)
        .px(8.0)
        .py(6.0)
        .corners([aiden_theme::generated::RADII.card, aiden_theme::generated::RADII.card, 0.0, 0.0])
        .fill(p.context_bar)
        .child(header)
        .child(list)
        .child(
            text("Unsent messages stay in this window until it closes. Open this chat to continue its queue.")
                .font(t.small)
                .color(p.text3)
                .wrap()
                .px(4.0)
                .pt(4.0),
        )
}

fn close_queued_edit(h: &mut dyn ComposerHost, tx: &mut Tx) {
    let editing_id = h.composer_mut().queued_editing_id.take();
    h.composer_mut().queued_edit_focused = false;
    h.end_queued_edit();
    if let Some(id) = editing_id
        && h.snapshot().queued.iter().any(|q| q.id == id)
    {
        tx.focus(format!("queued-edit-{id}"), false);
    } else {
        tx.focus(COMPOSER_INPUT_KEY, false);
    }
}

/// The "Edit queued message" `Dialog`: its own text field (the composer draft stays separate),
/// Move up / Move down, Cancel and Save changes.
fn queued_edit_dialog<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let state = host.composer();
    let Some(editing_id) = state.queued_editing_id.as_deref() else {
        return el();
    };
    let queued = &host.snapshot().queued;
    let Some(pos) = queued.iter().position(|q| q.id == editing_id) else {
        return el();
    };
    let can_save = !state.queued_edit_text.text.trim().is_empty() || !queued[pos].attachments.is_empty();
    let id_up = editing_id.to_owned();
    let id_down = editing_id.to_owned();
    let id_save = editing_id.to_owned();

    // `Textarea` (`ui.tsx`). It is inline-block inside `space-y-3`, so the line box holding it
    // (the dialog's 21 pt line height) leaves the strut's descent under it.
    let editor = textarea(
        QUEUED_EDIT_INPUT_KEY,
        "Queued message text",
        &state.queued_edit_text,
        |h: &mut H| &mut h.composer_mut().queued_edit_text,
        "",
        (false, false),
        Density::Default,
        Focus {
            focused: state.queued_edit_focused,
            set: |h: &mut H, on: bool| h.composer_mut().queued_edit_focused = on,
        },
        p,
        t,
    )
    .w_full()
    .max_h(192.0)
    .mb(textarea_line_strut(t));

    let reorder_row = row()
        .gap(8.0)
        .child(
            Button::<H>::new("queued-edit-move-up", "Move up")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ARROW_UP)
                .disabled(pos == 0)
                .on_press(move |h: &mut H, _| h.reorder_queued(&id_up, -1))
                .build(p, t),
        )
        .child(
            Button::<H>::new("queued-edit-move-down", "Move down")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::ARROW_DOWN)
                .disabled(pos + 1 >= queued.len())
                .on_press(move |h: &mut H, _| h.reorder_queued(&id_down, 1))
                .build(p, t),
        );
    let body = col().gap(12.0).child(editor).child(reorder_row);

    let mut dialog_state = DialogState::new();
    dialog_state.open = true;
    let footer = dialog_footer(
        DialogActions {
            key: QUEUED_EDIT_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Save changes"),
            confirm_hidden: false,
            confirm_disabled: !can_save,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, tx: &mut Tx| close_queued_edit(h, tx)),
            on_confirm: Box::new(move |h: &mut H, tx: &mut Tx| {
                let next = h.composer().queued_edit_text.text.clone();
                h.edit_queued(&id_save, &next);
                close_queued_edit(h, tx);
            }),
        },
        &dialog_state,
        p,
        t,
    );
    // The `Dialog` (`ui.tsx`), centred in the window as Radix centres it. The composer is not a
    // window-sized parent, so the dialog's window-sized overlay is anchored to the composer instead
    // of sitting at its own (0, 0): an anchored overlay 16 points short of the window on both axes
    // has nowhere to go but the 8-point window margin, which puts its centre at the window's.
    let [vw, vh] = state.viewport;
    let frame = DialogFrame {
        key: QUEUED_EDIT_DIALOG_KEY,
        title: "Edit queued message",
        description: Some("Save changes to the queued message. Your composer draft stays separate."),
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport: (vw, vh),
    };
    dialog(frame, &dialog_state, body, Some(footer), |h: &mut H, tx: &mut Tx| close_queued_edit(h, tx), m, p, t)
        .size((vw - 16.0).max(0.0), (vh - 16.0).max(0.0))
        .anchored(COMPOSER_KEY.to_owned(), Side::Top, Align::Center, 0.0)
}

/// Selected `$skill` chip (`composer.tsx:3360-3410`), above the editor.
fn selected_skill_chip<H: ComposerHost + 'static>(
    host: &H,
    selected: &SelectedSkillInvocation,
    p: &Pal,
    t: &Type,
) -> El {
    let (active_ws, catalog) = active_skill_catalog(host);
    let status = selected_skill_status(selected, active_ws.as_deref(), Some(&catalog), SkillCatalogState::Ready);
    let is_valid = matches!(status, SelectedSkillStatus::Valid(_));
    let badge_label = match &status {
        SelectedSkillStatus::Valid(_) => skill_source_label(selected.invocation.source).to_owned(),
        SelectedSkillStatus::Checking(_) => "Checking".to_owned(),
        SelectedSkillStatus::Invalid(_) => "Unavailable".to_owned(),
    };
    // `bg-status-accent-surface` when valid, `bg-control text-secondary` while checking, and
    // `bg-status-warning-surface` when unavailable; the source label is always tertiary mini.
    let checking = matches!(status, SelectedSkillStatus::Checking(_));
    let (fill, name_color) = if is_valid {
        (p.status(Tone::Accent).surface, p.text)
    } else if checking {
        (p.control, p.text2)
    } else {
        (p.status(Tone::Warning).surface, p.text)
    };
    let leading = if checking {
        icon(&lucide::LOADER_CIRCLE, 14.0).color(p.text2).a11y_hidden()
    } else {
        icon(&aiden_icons::marks::AIDEN, 14.0).color(p.accent_text).a11y_hidden()
    };
    let announcement = match &status {
        SelectedSkillStatus::Valid(_) => format!("{} skill selected.", selected.invocation.display_name),
        SelectedSkillStatus::Checking(reason) | SelectedSkillStatus::Invalid(reason) => reason.clone(),
    };
    let remove_label = format!("Remove {} skill from message", selected.invocation.display_name);
    row()
        .key("composer-selected-skill")
        .w_full()
        .items_center()
        .px(6.0)
        .mb(6.0)
        .child(
            row()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .px(8.0)
                .py(4.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(fill)
                .child(leading)
                .child(
                    text(selected.invocation.display_name.clone())
                        .font(rune::TextStyle { weight: 500.0, ..t.small })
                        .color(name_color)
                        .truncate()
                        .min_w(0.0),
                )
                .child(text(badge_label).font(t.mini).color(p.text3))
                .child(
                    Button::<H>::new("composer-selected-skill-remove", remove_label)
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .on_press(|h: &mut H, tx| {
                            let next = selected_skill_composer_reducer(
                                &h.composer().skill_selection,
                                SelectedSkillComposerAction::Remove,
                            );
                            h.composer_mut().skill_selection = next;
                            h.composer_mut().client_send_blocked_reason = None;
                            tx.focus(COMPOSER_INPUT_KEY, false);
                        })
                        .build(p, t),
                ),
        )
        .child(sr_only(text(announcement).role("status").live_region(LiveRegion::Polite)))
}

/// `mb-1.5 flex flex-wrap gap-2 px-1.5`; each chip `min-h-10 gap-1.5 rounded-control
/// bg-control pl-1.5 pr-0` with a 28 pt thumbnail (or a 16 pt tertiary file glyph), the name
/// at most 10 rem, and a 40 pt tertiary remove button.
fn attachment_chips<H: ComposerHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let attachments = &host.composer().attachments;
    // `withoutGrabbedElementThumbnails`: a grabbed element's thumbnail shows in its chip only.
    let visible = crate::grab::visible_attachment_indices(host.composer());
    if visible.is_empty() {
        return el();
    }
    let radius = aiden_theme::generated::RADII.control;
    let mut chips = row()
        .key("composer-attachments")
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(6.0)
        .mb(6.0)
        .max_h(96.0)
        .scroll(rune::ScrollSpec::default());
    for index in visible {
        let a = &attachments[index];
        let name = a.name.as_str().to_owned();
        let leading = if a.kind == aiden_protocol::AttachmentKind::Image && a.data.is_some() {
            let thumb =
                el().w(28.0).h(28.0).radius(4.0).clip_rounded(4.0).fill(p.control).role("image").label(name.clone());
            match host.attachment_thumbnail(a) {
                Some(image) => thumb.pixels(image.pixels()),
                None => thumb,
            }
        } else {
            icon(&lucide::FILE_TEXT, 16.0).color(p.text3).a11y_hidden()
        };
        chips = chips.child(
            row()
                .key(format!("attachment-{}", a.id))
                .items_center()
                .gap(6.0)
                .min_h(40.0)
                .pl(6.0)
                .pr(0.0)
                .radius(radius)
                .fill(p.control)
                .child(leading)
                .child(text(name.clone()).font(t.small).color(p.text).truncate().max_w(160.0))
                .child(
                    row()
                        .key(format!("attachment-remove-{}", a.id))
                        .role("button")
                        .label(format!("Remove {name}"))
                        .focusable(true)
                        .w(40.0)
                        .h(40.0)
                        .items_center()
                        .justify_center()
                        .radius(radius)
                        .hover_fill(p.list_hover)
                        .press_fill(p.list_selection)
                        .focus_fill(p.list_selection)
                        .no_focus_ring()
                        .child(icon(&lucide::X, 14.0).color(p.text3).a11y_hidden())
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            if h.composer().sending {
                                return;
                            }
                            let list = &mut h.composer_mut().attachments;
                            if index < list.len() {
                                list.remove(index);
                            }
                            tx.focus(COMPOSER_INPUT_KEY, false);
                        }),
                ),
        );
    }
    chips
}

/// The busy send modes (`BUSY_SEND_MODES`, `busy-send-button.tsx`): label, menu detail and
/// the label button's accessible name.
const BUSY_SEND_MODES: [(BusySendMode, &str, &str, &str); 2] = [
    (BusySendMode::Steer, "Steer", "Add guidance without stopping", "Steer response"),
    (BusySendMode::Queue, "Queue", "Run after this response", "Queue message"),
];

/// `BUSY_SEND_HOLD_MS`: holding the label this long opens the mode menu.
const BUSY_SEND_HOLD: std::time::Duration = std::time::Duration::from_millis(450);

/// The busy send group and its menu's keys.
const BUSY_GROUP_KEY: &str = "composer-busy-group";
const BUSY_MENU_KEY: &str = "composer-busy-menu";

fn busy_menu_row_key(mode: BusySendMode) -> String {
    format!("{BUSY_MENU_KEY}-{}", if mode == BusySendMode::Steer { "steer" } else { "queue" })
}

/// Whether Steer can be chosen (`steerEligible`: the host steers and nothing is attached).
fn steer_eligible(h: &dyn ComposerHost) -> bool {
    h.snapshot().steer_available && h.composer().attachments.is_empty() && h.composer().grabbed_elements.is_empty()
}

/// Whether the label sends (`canSend` and not settling a Stop).
fn busy_can_submit(h: &dyn ComposerHost) -> bool {
    let snap = h.snapshot();
    let state = h.composer();
    let has_draft = !state.edit.text.trim().is_empty()
        || !state.attachments.is_empty()
        || !state.mentions.is_empty()
        || !state.grabbed_elements.is_empty()
        || has_active_design_comments(h)
        || has_active_design_element_chips(h);
    has_draft && !snap.stopping && !state.sending && !comment_send_pending_for_open_chat(h)
}

/// Opens the mode menu; highlights the first enabled mode only on keyboard open (matching Radix).
fn open_busy_menu(h: &mut dyn ComposerHost, tx: &mut Tx) {
    let first = BUSY_SEND_MODES.iter().position(|(mode, ..)| *mode != BusySendMode::Steer || steer_eligible(h));
    let by_keys = tx.by_keys();
    let state = h.composer_mut();
    state.busy_menu_open = true;
    state.busy_menu_highlight = if by_keys { first } else { None };
    if by_keys && let Some((mode, ..)) = first.and_then(|i| BUSY_SEND_MODES.get(i)) {
        tx.focus(busy_menu_row_key(*mode), true);
    }
}

fn close_busy_menu(h: &mut dyn ComposerHost, tx: &mut Tx) {
    let state = h.composer_mut();
    state.busy_menu_open = false;
    state.busy_menu_highlight = None;
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// `pick`: choosing a mode also sends the draft in it; with nothing to send it only switches.
fn pick_busy_mode(h: &mut dyn ComposerHost, mode: BusySendMode, tx: &mut Tx) {
    if mode == BusySendMode::Steer && !steer_eligible(h) {
        return;
    }
    close_busy_menu(h, tx);
    h.set_busy_mode(mode);
    if busy_can_submit(h) {
        submit(h, tx);
    }
}

/// The mode menu's keys: arrows move between enabled modes (no wrap), Return/Space pick,
/// Escape and Tab close.
fn busy_menu_keys(h: &mut dyn ComposerHost, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let enabled: Vec<usize> = (0..BUSY_SEND_MODES.len())
        .filter(|i| BUSY_SEND_MODES.get(*i).is_some_and(|(m, ..)| *m != BusySendMode::Steer || steer_eligible(h)))
        .collect();
    let current = h.composer().busy_menu_highlight;
    let at = current.and_then(|c| enabled.iter().position(|i| *i == c));
    match ev.key {
        Key::Down | Key::Up => {
            let next = match (at, ev.key == Key::Down) {
                (None, true) => enabled.first().copied(),
                (None, false) => enabled.last().copied(),
                (Some(a), true) => enabled.get((a + 1).min(enabled.len().saturating_sub(1))).copied(),
                (Some(a), false) => enabled.get(a.saturating_sub(1)).copied(),
            };
            h.composer_mut().busy_menu_highlight = next;
            if let Some((mode, ..)) = next.and_then(|i| BUSY_SEND_MODES.get(i)) {
                tx.focus(busy_menu_row_key(*mode), true);
            }
            true
        }
        Key::Enter => {
            if let Some((mode, ..)) = current.and_then(|i| BUSY_SEND_MODES.get(i)) {
                pick_busy_mode(h, *mode, tx);
            }
            true
        }
        Key::Escape | Key::Tab => {
            close_busy_menu(h, tx);
            true
        }
        _ => false,
    }
}

/// `DropdownMenuContent side="top" align="end" className="w-64"` with a radio group: each
/// row `py-1.5`, the label over a small tertiary detail line, Steer disabled when it can't run.
fn busy_menu<H: ComposerHost + 'static>(host: &H, mode: BusySendMode, m: &Motion, p: &Pal, t: &Type) -> El {
    let highlighted = host.composer().busy_menu_highlight;
    let steer_ok = steer_eligible(host);
    let mut content = col()
        .key(BUSY_MENU_KEY)
        .role("menu")
        .label("Choose message action")
        .w(256.0)
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored(BUSY_GROUP_KEY.to_owned(), Side::Top, Align::End, 6.0)
        .on_key(|host: &mut H, value: &KeyEvent, tx: &mut Tx| busy_menu_keys(host, value, tx));
    if !host.composer().busy_hold_opened {
        content = content.modal_tx(true, |h: &mut H, tx: &mut Tx| close_busy_menu(h, tx));
    }
    for (i, (entry, label, detail, _)) in BUSY_SEND_MODES.iter().enumerate() {
        let entry = *entry;
        let disabled = entry == BusySendMode::Steer && !steer_ok;
        let lit = highlighted == Some(i) && !disabled;
        let checked = entry == mode;
        let (fill, ink, detail_ink) = if lit {
            (p.fill_accent.rest, p.fill_accent.foreground, p.fill_accent.foreground)
        } else {
            (aiden_ui::pal::CLEAR, p.text, p.text3)
        };
        let mut item = row()
            .key(busy_menu_row_key(entry))
            .role("menuitemradio")
            .label(format!("{label} {detail}"))
            .checked(checked)
            .focusable(!disabled)
            .no_focus_ring()
            .items_center()
            .min_h(28.0)
            .pl(28.0)
            .pr(8.0)
            .py(6.0)
            .radius(aiden_theme::generated::RADII.menu)
            .fill(fill);
        if checked {
            item = item
                .child(el().absolute(8.0, 0.0).h_full().items_center().child(icon(&lucide::CHECK, 14.0).color(ink)));
        }
        item = item.child(
            col()
                .min_w(0.0)
                .child(text(*label).font(t.regular).color(ink))
                .child(text(*detail).font(t.small).color(detail_ink)),
        );
        item = item.on_layout(move |h: &mut H, rect: [f32; 4]| h.composer_mut().busy_item_rects[i] = Some(rect));
        if disabled {
            item = item.opacity(aiden_ui::components::DISABLED_OPACITY).aria_disabled(true);
        } else {
            item = item.on_press(move |h: &mut H, tx: &mut Tx| pick_busy_mode(h, entry, tx)).on_hover_change(
                move |h: &mut H, inside: bool, _tx: &mut Tx| {
                    h.composer_mut().busy_menu_highlight = inside.then_some(i);
                },
            );
        }
        content = content.child(item);
    }
    popup_motion(shadows(content, p.elevation.popover), PopupMotion::Popover(Side::Top), m)
}

fn busy_menu_hit_at(rects: &[Option<[f32; 4]>; 2], wx: f32, wy: f32) -> Option<usize> {
    rects.iter().enumerate().find_map(|(idx, slot)| {
        let [x, y, w, h] = (*slot)?;
        (wx >= x && wx <= x + w && wy >= y && wy <= y + h).then_some(idx)
    })
}

/// `BusySendButton`: one accent pill (`squircle-action-group`) whose label sends in the current
/// mode and whose chevron opens the mode menu; holding the label 450 ms, a secondary click, or
/// Up/Down on it opens the menu too. With nothing to send the group dims to 60% and the label
/// is `aria-disabled` (the menu still opens).
fn busy_send_button<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let steer = host.snapshot().busy_mode == BusySendMode::Steer && steer_eligible(host);
    let mode = if steer { BusySendMode::Steer } else { BusySendMode::Queue };
    let (label, action) = BUSY_SEND_MODES
        .iter()
        .find(|(m, ..)| *m == mode)
        .map_or(("Queue", "Queue message"), |(_, label, _, action)| (*label, *action));
    let can_submit = busy_can_submit(host);
    let open = host.composer().busy_menu_open;
    let ink = aiden_ui::components::button::look(p, Variant::Accent, false).ink;
    let send = Button::<H>::new("composer-busy-send", label)
        .variant(Variant::Accent)
        .size(Size::Small)
        .on_press(|h: &mut H, tx| {
            // A hold that opened the menu is not also a send.
            if std::mem::take(&mut h.composer_mut().busy_hold_opened) {
                return;
            }
            if busy_can_submit(h) {
                submit(h, tx);
            }
        })
        .build(p, t)
        // `.squircle-action-group > button { border-radius: 0 }`: the group rounds the ends.
        .flush()
        .label(action)
        .aria_disabled(!can_submit)
        .pl(10.0)
        .pr(4.0)
        .help("Click to send · hold for options");
    // Rune gives an `aria-disabled` element none of these: a dimmed label leaves them to its wrapper.
    let gestures = |e: El| {
        e.on_layout(|h: &mut H, rect: [f32; 4]| h.composer_mut().busy_send_rect = rect)
            .on_drag(|h: &mut H, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
                rune::Phase::Down => {
                    h.composer_mut().busy_hold_opened = false;
                    tx.drag_repeat_after(BUSY_SEND_HOLD);
                }
                rune::Phase::Move => {
                    if tx.drag_repeat() && !h.composer().busy_menu_open {
                        h.composer_mut().busy_hold_opened = true;
                        open_busy_menu(h, tx);
                    }
                    if h.composer().busy_menu_open && h.composer().busy_hold_opened {
                        let sr = h.composer().busy_send_rect;
                        let (wx, wy) = (sr[0] + d.x, sr[1] + d.y);
                        if let Some(hit) = busy_menu_hit_at(&h.composer().busy_item_rects, wx, wy) {
                            let enabled = BUSY_SEND_MODES[hit].0 != BusySendMode::Steer || steer_eligible(h);
                            h.composer_mut().busy_menu_highlight = enabled.then_some(hit);
                        }
                    }
                }
                rune::Phase::Up if !d.cancelled() && h.composer().busy_menu_open && h.composer().busy_hold_opened => {
                    let sr = h.composer().busy_send_rect;
                    let (wx, wy) = (sr[0] + d.x, sr[1] + d.y);
                    let in_send = wx >= sr[0] && wx <= sr[0] + sr[2] && wy >= sr[1] && wy <= sr[1] + sr[3];
                    let hit = busy_menu_hit_at(&h.composer().busy_item_rects, wx, wy);
                    if hit.is_some() || !in_send {
                        h.composer_mut().busy_hold_opened = false;
                    }
                    let picked = hit.map(|i| BUSY_SEND_MODES[i].0);
                    if let Some(entry) = picked.filter(|mode| *mode != BusySendMode::Steer || steer_eligible(h)) {
                        pick_busy_mode(h, entry, tx);
                    }
                }
                _ => {}
            })
            .on_secondary_press(|h: &mut H, _press: rune::PointerPress, tx: &mut Tx| open_busy_menu(h, tx))
            .on_key(|h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                let opens = matches!(ev.key, Key::Up | Key::Down);
                if opens {
                    open_busy_menu(h, tx);
                }
                opens
            })
    };
    let hold = el().key("composer-busy-send-hold");
    let send = if can_submit { hold.child(gestures(send)) } else { gestures(hold).child(send) };
    let chevron = menu_trigger(
        Button::<H>::new("composer-busy-mode", "Choose message action")
            .variant(Variant::Accent)
            .size(Size::Small)
            .icon_only()
            .on_press(|h: &mut H, tx| {
                if h.composer().busy_menu_open {
                    close_busy_menu(h, tx);
                } else {
                    open_busy_menu(h, tx);
                }
            })
            .build(p, t)
            .flush()
            .w(24.0)
            .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(ink).a11y_hidden()),
        open,
    );
    let group = row()
        .key(BUSY_GROUP_KEY)
        .items_center()
        .squircle(aiden_theme::generated::RADII.button)
        .clip_rounded(aiden_ui::shape::squircle_radius(aiden_theme::generated::RADII.button))
        .opacity(if can_submit { 1.0 } else { 0.6 })
        .child(send)
        .child(chevron);
    // The menu sits beside the group, not in it: the group clips to its squircle.
    let mut out = row().items_center().child(group);
    if open {
        out = out.child(busy_menu(host, mode, m, p, t));
    }
    out
}

/// The composer mic (`composer.tsx` `aria-label={voice.recording ? "Stop recording" : "Start voice
/// input"}`): transparent, destructive while recording, a spinner while transcribing.
fn voice_button<H: ComposerHost + 'static>(voice: crate::ComposerVoiceInput, sending: bool, p: &Pal, t: &Type) -> El {
    let label = if voice.recording { "Stop recording" } else { "Start voice input" };
    let transcribing = voice.transcribing;
    let mut builder = Button::<H>::new("composer-voice", label)
        .variant(if voice.recording { Variant::Destructive } else { Variant::Transparent })
        .size(Size::Small)
        .icon(if transcribing { &lucide::LOADER_CIRCLE } else { &lucide::MIC })
        .icon_only()
        // The desktop queues follow-ups (`onQueue`), so a running reply does not disable the mic.
        // Keep the active transcribing spinner at full contrast (busy, non-triggering) rather
        // than dimming it with disabled opacity.
        .disabled(sending || (voice.mic_busy && !voice.recording))
        .on_press(move |h: &mut H, tx| {
            if !transcribing {
                h.toggle_voice_input(tx);
            }
        });
    if transcribing {
        builder = builder.tint(p.text2);
    }
    let mut button = builder.build(p, t);
    if transcribing {
        button = button.busy(true);
    }
    if voice.mic_busy && !voice.recording {
        button = button.help("Aiden Live is using the microphone");
    }
    button
}

fn send_controls<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let state = host.composer();
    let has_draft = !state.edit.text.trim().is_empty()
        || !state.attachments.is_empty()
        || !state.mentions.is_empty()
        || !state.grabbed_elements.is_empty()
        || has_active_design_comments(host)
        || has_active_design_element_chips(host);
    let mut out = row().items_center().gap(6.0);
    if snap.is_generating {
        let ink = aiden_ui::components::button::look(p, Variant::Filled, false).ink;
        out = out.child(busy_send_button(host, m, p, t)).child(
            Button::<H>::new("composer-stop", "Stop generating")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon_only()
                .disabled(snap.stopping)
                .on_press(|h: &mut H, _| h.stop())
                .build(p, t)
                // `<Square className="fill-current" />`: lucide's 18-of-24 square, rx 2, filled.
                .child(el().w(12.0).h(12.0).radius(4.0 / 3.0).fill(ink).a11y_hidden())
                .help("Stop generating (Esc from an empty message)")
                .shortcut_hint("Escape"),
        );
    } else if let Some(live) = host.live_send_slot(p, t) {
        out = out.child(live);
    } else {
        // `canSend` excludes `dictationPreviewing` only.
        let voice_busy = host.voice_input().is_some_and(|v| v.previewing);
        out = out.child(
            Button::<H>::new("composer-send", "Send message")
                .variant(Variant::Accent)
                .size(Size::Small)
                .icon(&lucide::ARROW_UP)
                .icon_only()
                .disabled(
                    !has_draft
                        || !snap.ready
                        || state.sending
                        || comment_send_pending_for_open_chat(host)
                        || voice_busy,
                )
                .on_press(|h: &mut H, tx| submit(h, tx))
                .build(p, t),
        );
    }
    out
}

/// The composer: docked rows, the questionnaire or the shell, and the footer.
pub fn composer<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> El {
    let snap = host.snapshot();
    let state = host.composer();
    // The blocks docked above the message box: in React each is its own `aiden-dock-inset
    // chat-content-column pb-2` block stacked over the composer, whose own `pt-3` then
    // separates the last block from the shell (8 + 12 pt).
    let mut docked: Vec<El> = Vec::new();
    if let Some(card) = host.slot(ComposerSlot::ApprovalCard, p, t) {
        docked.push(col().w_full().shrink().min_h(0.0).pb(8.0).child(card));
    }
    if snap.todo.is_some() {
        docked.push(col().w_full().pb(6.0).child(todo_panel::<H>(snap.todo.as_ref(), state.todo_open, m, p, t)));
    }
    if let Some(spending) = &snap.spending {
        docked.push(col().w_full().pb(8.0).child(spending_notice::<H>(spending, state.spending_allowing, p, t)));
    }
    if let Some(expiry) = snap.expiry {
        docked.push(col().w_full().pb(8.0).child(expiry_notice::<H>(
            ExpiryNotice { state: expiry, queued: snap.is_generating, sending: state.late_sending },
            p,
            t,
        )));
    }
    if snap.question.is_some() {
        // `AskUserQuestionCountdown` (`pb-1` of its own) sits right above the questionnaire.
        docked.push(ask_user_question_countdown(snap.question_ms_left.unwrap_or(0), p, t));
    }
    let mut out = col().key("composer-dock").w_full().gap(6.0);
    if !snap.queued.is_empty() {
        // The queue strip sits 4 pt over the shell's top edge, as the stack's bar does
        // (`-mb-1` on top of the dock's 6 pt gap).
        out = out.child(queued_row(host, p, t).mb(-10.0));
    }
    if has_active_design_comments(host) {
        out = out.child(super::design::design_comment_tray(host, p, t));
    }

    if let Some(prompt) = &snap.question {
        let out = out.child(focus_proxy::<H>()).child(ask_user_question_composer_within::<H>(
            prompt,
            &state.question,
            state.focused,
            host.composer_window_height(),
            p,
            t,
        ));
        // The card carries its own `-mt-1`.
        return dock(docked, out, 12.0);
    }

    if !host.live_chat_access() {
        // With "Let Live use the open chat" off, Aiden Live can't type or send here through the
        // window either. The queue strip and the context bar are inside the guard, as in React.
        out = out.data(crate::ComposerLiveGuard("you"));
    }

    let placeholder = composer_placeholder(PlaceholderInput {
        ready: snap.ready,
        readiness_message: snap.readiness_message.as_deref(),
        has_messages: snap.has_messages,
        chat_id: &snap.chat_id,
    });
    let voice_previewing = host.voice_input().is_some_and(|v| v.previewing);
    let editor = text_input(&state.edit, t.regular)
        .key(COMPOSER_INPUT_KEY)
        .read_only(voice_previewing)
        // React's textarea has no `aria-label`: its accessible name is the placeholder.
        .label(placeholder)
        .description("Drag files here or paste an image to attach it. Use Attach files or images to choose files with the keyboard.")
        .placeholder(placeholder, p.text2)
        .spellcheck(true)
        .color(p.text)
        .w_full()
        .min_h(64.0)
        .max_h(192.0)
        .px(6.0)
        .py(8.0)
        // React's textarea is an inline-block in a block shell: its line box leaves the strut's
        // descent below the 64 pt field before the footer's `mt-1.5`.
        .mb(textarea_line_strut(t))
        .on_edit(|h: &mut H| &mut h.composer_mut().edit)
        .on_focus_change(|h: &mut H, focused: bool, _tx: &mut Tx| {
            if !focused {
                detach_history(h);
            }
        })
        .on_input_change(|h: &mut H, _tx: &mut Tx| {
            let text_now = {
                let state = h.composer_mut();
                state.send_error = None;
                state.client_send_blocked_reason = None;
                if state.history_palette_suppress.as_deref() != Some(state.edit.text.as_str()) {
                    state.history_palette_suppress = None;
                }
                state.edit.text.clone()
            };
            h.composer_mut().mention_selected = None;
            drop_foreign_mentions(h);
            refresh_mention_dismissal(h);
            if h.composer().history.open {
                detach_history(h);
            } else {
                h.persist_draft(&text_now);
            }
        })
        .on_input_paste(|h: &mut H, clip, _tx| {
            if !h.surfaces().attachments {
                return false;
            }
            if clip.image().is_some() || !clip.files().is_empty() {
                if h.composer().sending || h.composer().attach_op.is_busy() || attachment_intake_blocked(h) {
                    return true;
                }
                if !clip.files().is_empty() {
                    receive_dropped_paths(h, clip.files());
                }
                if let Some(img) = clip.image() {
                    h.paste_image(img.png());
                }
                return clip.text().is_empty();
            }
            false
        })
        .on_submit(|h: &mut H, tx: &mut Tx| submit(h, tx));
    // The textarea owns whichever listbox is open (`aria-controls` + `aria-activedescendant`).
    let editor = if let Some(option) = active_history_option_key(host) {
        editor.controls(HISTORY_LIST_KEY).active_descendant(option)
    } else if let Some(session) = mention_session(host) {
        let editor = editor.controls(MENTION_LIST_KEY);
        match session.candidates.get(session.active_index(state.mention_selected.as_deref())) {
            Some((active, _)) => editor.active_descendant(mention_option_key(&active.path)),
            None => editor,
        }
    } else {
        editor
    };

    let mut status = col().gap(2.0);
    if !snap.ready && snap.readiness_message.as_deref().is_some_and(|m| !m.is_empty()) {
        let msg = text(snap.readiness_message.clone().unwrap_or_default())
            .key("composer-readiness")
            .role("status")
            .font(t.small)
            .color(p.text3)
            .wrap();
        if let Some(section) = snap.readiness_settings_section.clone() {
            let action = Button::new("composer-readiness-action", "Connect a provider")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |s: &mut H, _| s.open_settings_section(&section))
                .build(p, t);
            status = status.child(row().items_center().gap(8.0).px(6.0).pb(4.0).child(msg).child(action));
        } else {
            status = status.child(msg.px(6.0).pb(4.0));
        }
    }
    if let Some(reason) = state.client_send_blocked_reason.as_ref().or(snap.send_blocked_reason.as_ref()) {
        status = status.child(
            text(reason.clone())
                .key("composer-send-blocked")
                .role("status")
                .font(t.small)
                .color(p.text2)
                .px(6.0)
                .pb(4.0)
                .wrap(),
        );
    }
    if let Some(error) = &state.send_error {
        status = status.child(
            text(error.clone())
                .key("composer-send-error")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .px(6.0)
                .wrap(),
        );
    }
    if snap.compacting {
        // `flex items-center justify-between gap-2 px-1.5 pb-1`: the status text, then Cancel.
        let mut message = snap.session_command_status.clone().unwrap_or_else(|| "Compacting chat…".to_owned());
        if snap.queue_during_compaction {
            message.push_str(" Messages you send now wait until it finishes.");
        }
        let mut line =
            row().key("composer-compacting-row").items_center().justify_between().gap(8.0).px(6.0).pb(4.0).child(
                text(message)
                    .key("composer-compacting")
                    .role("status")
                    .live_region(LiveRegion::Polite)
                    .font(t.small)
                    .color(p.text3)
                    .wrap()
                    .min_w(0.0)
                    // CSS flex children shrink by default; Rune's do not. Without this the longer
                    // Linux face pushes Cancel past the composer's edge and it stops taking clicks.
                    .shrink(),
            );
        if snap.can_cancel_compaction {
            line = line.child(
                Button::<H>::new("composer-cancel-compaction", "Cancel")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|h: &mut H, _| h.cancel_compaction())
                    .build(p, t),
            );
        }
        status = status.child(line);
    }
    if let Some(session_status) = &snap.session_command_status
        && !snap.compacting
    {
        status = status.child(
            text(session_status.clone())
                .key("composer-session-command-status")
                .role("status")
                .live_region(LiveRegion::Polite)
                .font(t.small)
                .color(p.text3)
                .px(6.0)
                .pb(4.0)
                .wrap(),
        );
    }
    if let Some(tokens) = snap.expired_cache_offer
        && !snap.compacting
        && snap.session_command_status.is_none()
    {
        status = status.child(expired_cache_offer::<H>(tokens, p, t));
    }

    let surfaces = host.surfaces();
    // Read local skills only for local chats (remote chats with `host_skills` pass `None`).
    let _ = active_skill_catalog(host);
    let mut leading = row().items_center().gap(4.0);
    if surfaces.attachments {
        leading = leading.child(
            Button::<H>::new("composer-attach", "Attach files or images")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::PLUS)
                .icon_only()
                .disabled(state.sending || state.attach_op.is_busy())
                .on_press(|h: &mut H, tx| request_attach(h, tx))
                .build(p, t),
        );
        // `<span className="sr-only" role="status" aria-live="polite">{attachmentStatus}</span>`:
        // what a browser element grab added, updated or removed.
        leading = leading.child(sr_only(
            text(state.grabbed_status.clone().unwrap_or_default())
                .key("composer-attachment-status")
                .role("status")
                .live_region(LiveRegion::Polite),
        ));
    }
    if surfaces.local_context {
        leading = leading.child(approvals_chip(host, m, p, t));
    }
    let meter_compact = state.shell_width > 0.0 && state.shell_width <= 460.0;
    let footer_wrap =
        state.shell_width > 0.0 && (state.shell_width <= 520.0 || (snap.is_generating && state.shell_width <= 600.0));
    let mut trailing = row().min_w(0.0).items_center().justify_end().gap(6.0);
    if footer_wrap {
        trailing = trailing.flex_wrap().grow(1.0);
    }
    if host.voice_input().is_some_and(|voice| voice.transcribing && voice.loading_model) {
        trailing = trailing.child(
            text("Loading model…")
                .key("composer-loading-model")
                .role("status")
                .live_region(LiveRegion::Polite)
                .font(t.small)
                .color(p.text2)
                .truncate()
                .max_w(224.0),
        );
    }
    // Design mode uses a quieter composer beside the canvas, so it hides the context meter.
    if snap.show_context_meter && !active_design_controls(host).is_some_and(|c| c.on) {
        trailing = trailing.child(context_meter_with_compact::<H>(
            snap.context.as_ref(),
            snap.compacting,
            snap.recently_compacted,
            state.meter_open,
            meter_compact,
            m,
            p,
            t,
        ));
    }
    for slot in [ComposerSlot::ThinkingControl, ComposerSlot::ModelTrigger] {
        if let Some(el_) = host.slot(slot, p, t) {
            trailing = trailing.child(el_);
        }
    }
    if let Some(voice) = host.voice_input() {
        trailing = trailing.child(voice_button::<H>(voice, state.sending, p, t));
    }
    trailing = trailing.child(send_controls(host, m, p, t));
    let mut footer = row()
        .key("composer-footer")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .mt(6.0)
        .child(leading.min_w(0.0))
        .child(trailing);
    if footer_wrap {
        footer = footer.flex_wrap();
    }

    let mut shell = col()
        .key(COMPOSER_KEY)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .squircle(aiden_theme::generated::RADII.composer)
        // `.composer-shell:focus-within`: the surface takes 2% of the primary text colour.
        .fill(if state.focused { css_mix(p.popover, p.text, 98.0) } else { p.popover })
        .on_layout(|h: &mut H, rect: [f32; 4]| h.composer_mut().shell_width = rect[2])
        .on_focus_within_change(|h: &mut H, inside: bool, _tx: &mut Tx| h.composer_mut().focused = inside)
        .on_key_preview(|host: &mut H, value: &KeyEvent, tx: &mut Tx| shell_keys(host, value, tx))
        .on_drop_hover(|h: &mut H, over: bool, _tx: &mut Tx| {
            h.composer_mut().drop_hover = over && h.surfaces().attachments;
        })
        .on_drop_files(|h: &mut H, paths: &[std::path::PathBuf], _tx: &mut Tx| {
            h.composer_mut().drop_hover = false;
            receive_dropped_paths(h, paths);
        });
    if let Some(selected) = &state.skill_selection.selected {
        shell = shell.child(selected_skill_chip(host, selected, p, t));
    }
    if !state.mentions.is_empty() && !mentions_are_foreign(host) {
        shell = shell.child(mention_chips(host, p, t));
    }
    if !state.mention_announcement.is_empty() {
        let said = text(state.mention_announcement.clone()).role("status").live_region(rune::LiveRegion::Polite);
        shell = shell.child(super::sr_only(said).key("composer-mention-announcement"));
    }
    if let Some(chips) = super::grabbed_chips::grabbed_chips(host, p, t) {
        shell = shell.child(chips);
    }
    if let Some(chips) = super::design::design_element_chips(host, p, t) {
        shell = shell.child(chips);
    }
    if !crate::grab::visible_attachment_indices(state).is_empty() {
        shell = shell.child(attachment_chips(host, p, t));
    }
    let bar = context_bar(host, m, p, t);
    let has_context_bar = bar.is_some();
    // The out-of-flow overlays come before the editor in DOM order (React renders the palette,
    // mention picker and history popover at the top of the composer root).
    shell = shell
        .child(slash_palette(host, has_context_bar, p, t))
        .child(mention_picker(host, m, p, t))
        .child(history_popover(host, m, p, t))
        .child(editor)
        .child(status)
        .child(footer);
    if state.queued_editing_id.is_some() {
        out = out.child(queued_edit_dialog(host, m, p, t));
    }
    if state.drop_hover && surfaces.attachments {
        shell = shell.child(
            row()
                .key("composer-drop-overlay")
                .a11y_hidden()
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(8.0)
                .squircle(aiden_theme::generated::RADII.composer)
                // `bg-popover` covers the draft; the 8% accent tint sits over it.
                .fill(p.popover)
                .child(
                    el().absolute(0.0, 0.0)
                        .w_full()
                        .h_full()
                        .squircle(aiden_theme::generated::RADII.composer)
                        .fill(p.status(Tone::Accent).surface),
                )
                .child(icon(&lucide::PAPERCLIP, 16.0).color(p.accent_text))
                .child(text("Drop to attach").font(t.small_strong).color(p.accent_text)),
        );
    }
    // The context bar sits directly on the card, which overlaps it by 4 (`-mt-1`, `z-10`).
    let card = shadows(shell, p.elevation.composer);
    // The shell's `-mt-1` pulls it 4 pt into the composer's `pt-3` when nothing sits above it.
    let lead = if snap.queued.is_empty() { 8.0 } else { 12.0 };
    let (out, lead) = match bar {
        Some(bar) => (out.child(col().key("composer-stack").w_full().child(bar).child(card.mt(-4.0))), 12.0),
        None => (out.child(card), lead),
    };
    dock(docked, out, lead)
}

/// The docked blocks over the composer: with any, the composer's own `pt-3` (12 pt, `lead`
/// once the shell's `-mt-1` is taken off) separates the last one from the composer. The
/// composer sits in the same keyed column with or without them, as in React, where the blocks
/// are siblings above it: a block docking mid-gesture (the agent's todo panel lands when the
/// running reply reports it) must not remount the composer, which would cancel a held press
/// and move focus out of it.
fn dock(docked: Vec<El>, composer: El, lead: f32) -> El {
    let composer = if docked.is_empty() { composer } else { composer.mt(lead) };
    // Only the approval card gives up room (`ScrollAreaFooterStack`); the composer keeps its own.
    let mut out = col().key("composer-docked").w_full().shrink().min_h(0.0);
    for block in docked {
        out = out.child(block);
    }
    out.child(composer)
}

/// Whether the bar is a draft's `full` setup strip (`composerContextChips(...).barMode`): a started
/// chat's is too when Appearance → auto-hide is off.
pub fn context_bar_visible(has_messages: bool, auto_hide: bool) -> bool {
    use aiden_composer_core::context_chips::{
        ComposerContextBarMode, ComposerContextChipsInput, ComposerContextStage, composer_context_chips,
    };
    let stage = if has_messages { ComposerContextStage::Started } else { ComposerContextStage::Draft };
    composer_context_chips(&ComposerContextChipsInput { stage, auto_hide, ..Default::default() }).bar_mode
        == ComposerContextBarMode::Full
}

/// Whether the host's context bar is the full setup strip now.
pub fn context_bar_is_full(host: &dyn ComposerHost) -> bool {
    let auto_hide = host.appearance().is_none_or(|a| a.config.auto_hide_composer_context);
    context_bar_visible(host.snapshot().has_messages, auto_hide)
}

/// `StripFocusKeeper`: a context bar chip that leaves with the focus hands it to the message box.
/// `stays` says whether the chip is still offered, so focus the person moved elsewhere, or dropped,
/// is left alone. A chip that is gone lost its focus by leaving: the runtime has then already
/// passed the focus to a neighbour nobody chose.
pub fn return_strip_focus<H: ComposerHost + 'static>(chip: El, stays: impl Fn(&H) -> bool + 'static) -> El {
    chip.on_focus_change(move |h: &mut H, focused: bool, tx: &mut Tx| {
        if !focused && !stays(h) {
            tx.focus(COMPOSER_INPUT_KEY, false);
        }
    })
}

/// `ComposerContextBar` (`composer-context-bar.tsx`): the "Composer workspace bar" strip above
/// the composer card holding the workspace chip (`mx-3 rounded-t-card bg-context-bar px-1.5
/// min-h-8 pb-2 pt-1`). It slides and fades over 180 ms ease-out (`.composer-context-collapse`),
/// at once under Reduce Motion. `None` when the bar is hidden.
fn context_bar<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> Option<El> {
    let full = context_bar_is_full(host);
    // NOTE O-peers8: `remoteContext` (`composer.tsx`): a chat whose project lives on another Mac
    // shows the host's context in the same bar (`hidden` once a started chat auto-hides).
    let remote = if host.surfaces().local_context {
        None
    } else if full {
        Some(host.remote_context(p, t)?)
    } else {
        return None;
    };
    let summary = if full || remote.is_some() { None } else { host.context_bar_summary(p, t) };
    if !full && summary.is_none() {
        return None;
    }
    let card = aiden_theme::generated::RADII.card;
    let motion = if m.reduced { rune::Anim::INSTANT } else { rune::Curve::tween(0.18, rune::Easing::EASE_OUT).into() };
    Some(
        col()
            .key("composer-context-bar")
            .role("group")
            .label("Composer workspace bar")
            .w_full()
            .transition(rune::Transition::offset(0.0, 8.0).combined(rune::Transition::opacity()))
            .transition_motion(motion, motion)
            .child({
                let mut content = row()
                    .key("composer-context-content")
                    .mx(12.0)
                    .min_w(0.0)
                    .items_center()
                    .gap(2.0)
                    .corners([card, card, 0.0, 0.0])
                    // Opaque semantic mix (Owner Q1, W1-3): avoids persistent `.backdrop_blur(12.0)`
                    // so macOS Metal keeps `CAMetalLayer.framebufferOnly = true`.
                    .fill(aiden_ui::components::button::opaque_over(p.context_bar, p.window_base))
                    .px(6.0)
                    .min_h(32.0)
                    .pt(4.0)
                    .pb(8.0);
                if let Some(remote) = remote {
                    content = content.child(remote);
                } else if full {
                    content = content.child(workspace_picker(host, m, p, t));
                    if let Some(extra) = host.context_bar_extra(p, t) {
                        content = content.child(extra);
                    }
                } else if let Some(summary) = summary {
                    content = content.child(summary);
                }
                content
            }),
    )
}

/// The new-chat headline (when the chat is empty) over the composer.
pub fn view<H: ComposerHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    let (p, t) = kit(host, cx);
    let m = Motion::new(host.reduced_motion());
    let snap = host.snapshot();
    // Standalone, the page is the window, so it reports the viewport the slash palette sizes to.
    let mut page = col()
        .key("composer-view")
        .w_full()
        .h_full()
        .justify_end()
        .gap(16.0)
        .padding(16.0)
        .fill(p.window_base)
        .on_layout(|h: &mut H, rect: [f32; 4]| {
            if h.composer().viewport != [rect[2], rect[3]] {
                h.composer_mut().viewport = [rect[2], rect[3]];
            }
        });
    if !snap.has_messages && snap.question.is_none() {
        let workspace = snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id));
        page = page.child(row().w_full().justify_center().child(new_chat_headline::<H>(
            workspace,
            &snap.workspaces,
            Some(|host: &mut H, tx: &mut Tx| open_picker(host, tx)),
            &p,
            &t,
        )));
    }
    // `.aiden-dock-inset chat-content-column`: the composer and headline share one centered
    // column, capped at 52rem with `clamp(1rem, 50% - 26rem + 6rem, 6rem)` inline padding.
    let window_w = host.composer().viewport[0];
    let parent_w = (window_w - 32.0).max(0.0);
    let inset = if window_w > 0.0 { (parent_w / 2.0 - 416.0 + 96.0).clamp(16.0, 96.0) } else { 16.0 };
    page.child(
        col()
            .key("composer-column")
            .w_full()
            .max_w(832.0)
            .self_center()
            .px(inset)
            // `aiden-dock-inset ... pb-4 pt-3 sm:pb-5`: the dock's own vertical padding.
            .pt(12.0)
            .pb(20.0)
            .child(composer(host, &m, &p, &t)),
    )
}

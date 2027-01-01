//! The approval card (`chat-approval-card.tsx`, `approval-card-parts.tsx`): icon tile,
//! headline + "1 of N", the command well (words ⇄ command flip, Copy command, tags), the file
//! diff, the summary well, meta copy, notes, Deny / Allow once / ▾ remember scopes, the
//! answered line, the live status, ⌘↩ / ⌘⌫ and "Go to approval".

use std::rc::Rc;

use aiden_approvals::card_model::{
    ApprovalStatus, MacPart, approval_command, approval_file_path, approval_headline, approval_mac_part,
    approval_status_label, tool_label,
};
use aiden_approvals::classifier_approval::{
    ClassifierApprovalDetails, ClassifierApprovalState, classifier_approval_state,
};
use aiden_composer_core::keys::{
    ApprovalShortcut, ShortcutTarget, approval_aria_key_shortcut, approval_shortcut_for_key, approval_shortcut_label,
    approval_shortcut_target_is_free,
};
use aiden_icons::lucide;
use aiden_shared::tool_approval_preview::{FileOperation, PreviewLineType, ToolApprovalPreview};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant, action_group, look};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::{Tone, css_mix, to_shadow};
use aiden_ui::{FocusExt, Motion, Pal, ShapeExt, Type};
use rune::{Align, Cx, El, Key, KeyEvent, LiveRegion, Side, Tx, col, el, icon, row, text};

use crate::{AlwaysOption, ApprovalLiveGuard, ApprovalsHost, Decision, LiveVoiceApprovalMode, PendingApproval};

/// The card's element key ("Go to approval" focuses it).
pub const CARD_KEY: &str = "approval-card";
/// How long the "Go to approval" tint shows (`APPROVAL_ARRIVAL_MS`).
pub const APPROVAL_ARRIVAL_MS: i64 = 1_200;
/// `.approval-well`: `calc(var(--radius-composer) - 16px)`.
const WELL_RADIUS: f32 = RADII.composer - 16.0;
/// `.approval-icon-tile`: `border-radius: 14px`.
const ICON_TILE_RADIUS: f32 = 14.0;

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(path)
}

/// `approvalMeta`: the file and its size of change, or who is waiting.
pub fn approval_meta(preview: Option<&ToolApprovalPreview>, requester: &str) -> String {
    match preview {
        Some(ToolApprovalPreview::File { operation: FileOperation::Write, path, added, .. }) => {
            format!("{} · {added} {}", path.as_str(), if *added == 1 { "line" } else { "lines" })
        }
        Some(ToolApprovalPreview::File { path, added, removed, .. }) => {
            format!("{} · {added} added, {removed} removed", path.as_str())
        }
        _ => format!("{requester} is paused until you choose."),
    }
}

/// `rememberScopeHint`: what a remembered approval covers.
pub fn remember_scope_hint(scope: ToolApprovalScope, pending: &PendingApproval) -> String {
    let source = pending.source();
    let path = approval_file_path(&source);
    let file = path.as_deref().map_or("this file", file_name);
    let target = match pending.tool_name.as_str() {
        "run_command" => "this exact command".to_owned(),
        "edit_file" => format!("any edit to {file}"),
        "write_file" => format!("any write to {file}"),
        _ => "this exact action".to_owned(),
    };
    match scope {
        ToolApprovalScope::Workspace => {
            let reach = if pending.tool_name == "computer_use" {
                "using your Mac with Computer Use"
            } else if approval_mac_part(&source) == Some(MacPart::Shell) {
                "running commands"
            } else {
                "changing files"
            };
            format!("Won't ask again before {reach} in this workspace. Remove it in Workspace settings.")
        }
        ToolApprovalScope::Always => {
            format!("Won't ask again for {target} here. Undo in Settings → Approvals & Automation → Approvals.")
        }
        _ => format!("Won't ask again for {target} until Aiden quits."),
    }
}

/// `approvalStatusText`: the live line that announces the card.
pub fn approval_status_text(pending: &PendingApproval, pending_count: usize, requester: &str) -> String {
    approval_status_text_with_live(pending, pending_count, requester, None, None)
}

/// Whether the request claims a privileged kind but fails its guard
/// (`invalidPendingPrivilegedApproval`); it can never be allowed.
fn claims_invalid_privilege(pending: &PendingApproval) -> bool {
    matches!(inspect_classifier(pending), ClassifierApprovalState::Invalid)
        || crate::schedule::schedule_approval_malformed(pending)
        || matches!(
            crate::hook_proposal::inspect_hook_proposal(pending),
            crate::hook_proposal::HookProposalApproval::Malformed
        )
        || matches!(
            crate::form_fill::inspect_form_fill_approval(pending),
            crate::form_fill::FormFillApprovalState::Malformed
        )
        || matches!(
            crate::subagent::inspect_subagent_approval(pending.details.as_ref()),
            crate::subagent::SubagentApprovalDetails::Malformed
        )
}

/// `approvalStatusText` with Aiden Live voice status and optional disabled reason.
pub fn approval_status_text_with_live(
    pending: &PendingApproval,
    pending_count: usize,
    requester: &str,
    live_voice: Option<LiveVoiceApprovalMode>,
    disabled_reason: Option<&str>,
) -> String {
    let position = if pending_count > 1 { format!(", 1 of {pending_count}") } else { String::new() };
    if crate::computer_use_access::is_computer_use_access_approval_details(pending.details.as_ref()) {
        return format!("Approval needed for Computer Use{position}");
    }
    if claims_invalid_privilege(pending) {
        return "Invalid privileged approval blocked".to_owned();
    }
    // A helper's write, change or command is announced by the helper's name; its run grant is not.
    let subject = match crate::subagent::inspect_subagent_approval(pending.details.as_ref()) {
        crate::subagent::SubagentApprovalDetails::WorkspaceWrite(d) => d.child_label,
        crate::subagent::SubagentApprovalDetails::McpMutation(d) => d.child_label,
        crate::subagent::SubagentApprovalDetails::Shell(d) => d.child_label,
        _ => tool_label(&pending.tool_name),
    };
    let who = if requester == "Aiden" { "Approval needed".to_owned() } else { format!("{requester} needs approval") };
    let live_suffix = if live_voice == Some(LiveVoiceApprovalMode::Voice) && disabled_reason.is_none() {
        ". Live is listening: say allow or deny"
    } else {
        ""
    };
    format!("{who} for {subject}{position}{live_suffix}")
}

/// Answers the approval `shown`, the one the person looked at. When the next one has taken its place
/// since the card was drawn, nothing is answered.
pub(crate) fn decide<H: ApprovalsHost>(h: &mut H, shown: &str, decision: Decision, scope: Option<ToolApprovalScope>) {
    let Some(pending) = h.approvals().pending.as_ref().filter(|pending| pending.approval_id == shown) else { return };
    let id = pending.approval_id.clone();
    let is_form_fill = matches!(
        crate::form_fill::inspect_form_fill_approval(pending),
        crate::form_fill::FormFillApprovalState::Valid(_)
    );
    let excluded: Vec<usize> = if is_form_fill && decision == Decision::Allow {
        h.approvals().ui.form_fill_excluded.iter().copied().collect()
    } else {
        Vec::new()
    };
    let reply = h.approvals_mut().reply.decide(&id, decision, scope);
    h.approvals_mut().ui.menu_open = false;
    if let Some(reply) = reply {
        if is_form_fill && decision == Decision::Allow {
            h.send_form_fill_decision(&reply, &excluded);
        } else {
            h.send_decision(&reply);
        }
    }
}

/// "Go to approval": focuses the card without deciding, scrolls it into view and tints it for
/// [`APPROVAL_ARRIVAL_MS`] (held still under Reduce Motion). The shell's poll clears the tint
/// through [`crate::ApprovalsState::tick`].
pub fn reveal<H: ApprovalsHost>(h: &mut H, tx: &mut Tx) {
    if h.approvals().pending.is_none() {
        return;
    }
    tx.focus(CARD_KEY, false);
    tx.scroll_into_view(CARD_KEY);
    let until = h.now_ms() + APPROVAL_ARRIVAL_MS;
    h.approvals_mut().ui.arrival_until_ms = Some(until);
    tx.wake_after(std::time::Duration::from_millis(APPROVAL_ARRIVAL_MS.unsigned_abs()));
}

/// Wraps the chat footer (card and message box) so ⌘↩ allows once and ⌘⌫ denies, only while
/// the card takes the keys, nothing is being decided, and the focused element is free
/// (`approvalShortcutTargetIsFree`).
pub fn approval_keys<H: ApprovalsHost + 'static>(content: El) -> El {
    content.on_key_preview(|h: &mut H, ev: &KeyEvent, tx: &mut Tx| handle_key(h, ev, tx))
}

fn handle_key<H: ApprovalsHost>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let target = h.shortcut_target(tx.focused());
    answer_with_key(h, ev, target, tx)
}

/// Answers the card when `ev` is one of its two keys and `target`, what the keyboard is on, is free
/// (`approvalShortcutTargetIsFree`). Whether it did. An approval that was not drawn yet is not answered:
/// the key was meant for the one before it.
pub fn answer_with_key<H: ApprovalsHost>(h: &mut H, ev: &KeyEvent, mut target: ShortcutTarget, tx: &mut Tx) -> bool {
    if !matches!(ev.key, Key::Enter | Key::Backspace) {
        return false;
    }
    let state = h.approvals();
    let Some(pending) = &state.pending else { return false };
    if !state.ui.drawn.get()
        || !state.keyboard_shortcuts
        || state.reply.is_deciding()
        || host_blocks_shortcuts(h, pending)
    {
        return false;
    }
    let shown = pending.approval_id.clone();
    let can_allow = pending.can_allow;
    let platform = h.platform();
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, platform);
    let Some(shortcut) = approval_shortcut_for_key(&dom.shortcut(), platform) else { return false };
    target.overlay_open |= state.ui.menu_open;
    let drafts = h.message_drafts();
    if !approval_shortcut_target_is_free(target, drafts.iter().map(String::as_str)) {
        return false;
    }
    match shortcut {
        ApprovalShortcut::Allow if can_allow => decide(h, &shown, Decision::Allow, None),
        ApprovalShortcut::Allow => return false,
        ApprovalShortcut::Deny => decide(h, &shown, Decision::Deny, None),
    }
    true
}

fn host_blocks_shortcuts<H: ApprovalsHost>(h: &H, pending: &PendingApproval) -> bool {
    crate::computer_use_access::is_computer_use_access_approval_details(pending.details.as_ref())
        || h.approval_disabled_reason().is_some()
}

/// `ApprovalStatusLine`: an answered card, collapsed to one quiet line.
pub fn status_line(status: ApprovalStatus, p: &Pal, t: &Type) -> El {
    let (glyph, ink) = match status {
        ApprovalStatus::Allow { .. } => (&lucide::CHECK, p.status(Tone::Green).ink),
        ApprovalStatus::Deny => (&lucide::X, p.text3),
        ApprovalStatus::Stale => (&lucide::CLOCK, p.text3),
    };
    let mut line = row()
        .key("approval-status")
        .role("status")
        .live_region(LiveRegion::Polite)
        .items_center()
        .justify_center()
        .gap(8.0)
        .px(16.0)
        .py(10.0)
        .w_full()
        .squircle(RADII.composer)
        .fill(p.popover)
        .child(icon(glyph, 16.0).color(ink))
        .child(text(approval_status_label(status)).font(t.small).color(p.text2));
    for s in p.elevation.composer {
        line = line.box_shadow(to_shadow(s));
    }
    line
}

/// The card, its answered line, or nothing. Mount it above the composer.
pub fn view<H: ApprovalsHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    let (p, t) = match host.appearance() {
        Some(applied) => (Pal::new(applied), Type::of(applied)),
        None => (
            Pal::fallback(if cx.system_dark() { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light }),
            Type::at(14.0, 12.0),
        ),
    };
    view_with(host, &p, &t)
}

/// [`view`] with the applied palette and type.
pub fn view_with<H: ApprovalsHost + 'static>(host: &H, p: &Pal, t: &Type) -> El {
    let state = host.approvals();
    match (&state.pending, state.answered) {
        // Approvals are the user's: Aiden Live can never press Allow, Always allow or their menu.
        (Some(pending), _) => {
            state.ui.drawn.set(true);
            card(host, pending, p, t).data(ApprovalLiveGuard("you"))
        }
        (None, Some(status)) => status_line(status, p, t),
        (None, None) => el(),
    }
}

/// `aria-describedby`: the summary well, then the workspace-permission note.
fn described_by(
    pending: &PendingApproval,
    preview: Option<&ToolApprovalPreview>,
    command: Option<&str>,
    reviewable: bool,
    workspace_note: bool,
) -> String {
    let summary = match (reviewable, preview, command) {
        (false, ..) => UNREVIEWABLE.to_owned(),
        (true, Some(ToolApprovalPreview::File { operation: FileOperation::Edit, path, .. }), _) => {
            format!("Change to {}", path.as_str())
        }
        (true, Some(ToolApprovalPreview::File { path, .. }), _) => format!("New contents of {}", path.as_str()),
        (true, _, Some(command)) => {
            pending.reading.as_ref().and_then(|r| r.explanation.clone()).unwrap_or_else(|| command.to_owned())
        }
        (true, ..) => pending.summary.clone(),
    };
    if workspace_note { format!("{summary} {WORKSPACE_NOTE}") } else { summary }
}

const UNREVIEWABLE: &str = "Aiden cannot safely authorize this action from this view. Deny it here or review the exact action on the device that owns this chat.";
const MALFORMED_PRIVILEGED: &str = "This malformed privileged action cannot be allowed. Deny it to continue.";
const WORKSPACE_NOTE: &str =
    "This action needs workspace permission. To allow future actions of this type, choose Allow in this workspace.";

fn inspect_classifier(pending: &PendingApproval) -> ClassifierApprovalState {
    classifier_approval_state(&pending.tool_name, pending.details.as_ref())
}

/// `toLocaleString("en-US")` for a byte count.
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn classifier_well<H: ApprovalsHost + 'static>(
    payload: &ClassifierApprovalDetails,
    show_state: bool,
    show_questions: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let mut well = col()
        .key("approval-classifier")
        .w_full()
        .mt(12.0)
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .squircle(WELL_RADIUS)
        .fill(p.well)
        .child(
            text(format!(
                "Send the state and questions below to {} ({}) using {}. Provider charges may apply.",
                payload.provider_label, payload.provider_id, payload.model_id
            ))
                .font(t.small)
                .color(p.text)
                .wrap(),
        )
        .child(
            text("Complete classification payload. Nothing is omitted. Escaped characters in JSON represent the original text.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );

    let state_toggle = row()
        .key("approval-classifier-state-toggle")
        .role("button")
        .label(format!("State · {} bytes", grouped(payload.state_bytes)))
        .expanded(show_state)
        .focusable(true)
        .focus_default(p)
        .py(4.0)
        .child(text(format!("State · {} bytes", grouped(payload.state_bytes))).font(t.small_strong).color(p.text))
        .on_press(|h: &mut H| {
            h.approvals_mut().ui.show_classifier_state = !h.approvals().ui.show_classifier_state;
        });
    well = well.child(state_toggle);
    if show_state {
        well = well.child(
            scroll_well("approval-classifier-state-scroll", 192.0).child(
                text(payload.state_json.clone())
                    .key("approval-classifier-state")
                    .label("Complete classification state")
                    .focusable(true)
                    .focus_default(p)
                    .font(t.small.family(t.code.family))
                    .color(p.text)
                    .selectable(true)
                    .wrap(),
            ),
        );
    }

    let questions_toggle = row()
        .key("approval-classifier-questions-toggle")
        .role("button")
        .label(format!("Questions · {} bytes", grouped(payload.questions_bytes)))
        .expanded(show_questions)
        .focusable(true)
        .focus_default(p)
        .py(4.0)
        .child(
            text(format!("Questions · {} bytes", grouped(payload.questions_bytes))).font(t.small_strong).color(p.text),
        )
        .on_press(|h: &mut H| {
            h.approvals_mut().ui.show_classifier_questions = !h.approvals().ui.show_classifier_questions;
        });
    well = well.child(questions_toggle);
    if show_questions {
        well = well.child(
            scroll_well("approval-classifier-questions-scroll", 192.0).child(
                text(payload.questions_json.clone())
                    .key("approval-classifier-questions")
                    .label("Complete classification questions")
                    .focusable(true)
                    .focus_default(p)
                    .font(t.small.family(t.code.family))
                    .color(p.text)
                    .selectable(true)
                    .wrap(),
            ),
        );
    }

    well
}

/// `max-h-* overflow-auto`: a well that scrolls, so nothing in it is ever cut off.
pub(crate) fn scroll_well(key: &'static str, max_height: f32) -> El {
    col().key(key).w_full().min_w(0.0).max_h(max_height).scroll(rune::ScrollSpec::default())
}

fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

/// `min-h-[min(7rem,12dvh)]`: the least of a scheduled task's review the card keeps on screen.
fn schedule_review_floor<H: ApprovalsHost>(host: &H) -> f32 {
    host.window_height().map_or(112.0, |h| (h * 0.12).min(112.0))
}

fn card<H: ApprovalsHost + 'static>(host: &H, pending: &PendingApproval, p: &Pal, t: &Type) -> El {
    if crate::computer_use_access::is_computer_use_access_approval_details(pending.details.as_ref()) {
        return crate::computer_use_access::computer_use_access_card(host, pending, p, t);
    }
    let state = host.approvals();
    let m = Motion::new(host.reduced_motion());
    let deciding = state.reply.is_deciding();
    let source = pending.source();
    let classifier = inspect_classifier(pending);
    let hook_proposal = crate::hook_proposal::inspect_hook_proposal(pending);
    let form_fill = crate::form_fill::inspect_form_fill_approval(pending);
    let schedule = crate::schedule::parse_schedule_approval(pending);
    let subagent = crate::subagent::inspect_subagent_approval(pending.details.as_ref());
    // NOTE R-sched-A2: a schedule approval that fails its boundary is blocked too.
    let malformed_privileged = claims_invalid_privilege(pending);
    let is_hook_proposal = matches!(hook_proposal, crate::hook_proposal::HookProposalApproval::Valid(_));
    let is_form_fill = matches!(form_fill, crate::form_fill::FormFillApprovalState::Valid(_));
    let can_allow = pending.can_allow && !malformed_privileged && pending.allow_elsewhere.is_none();
    let reviewable = can_allow || pending.allow_elsewhere.is_some();
    let plain_approval = !malformed_privileged
        && reviewable
        && schedule.is_none()
        && !matches!(classifier, ClassifierApprovalState::Valid(_))
        && !subagent.is_specialized()
        && !is_hook_proposal
        && !is_form_fill;
    let preview = if plain_approval { pending.preview.as_ref() } else { None };
    let command = if plain_approval { approval_command(&source) } else { None };
    let headline = if malformed_privileged {
        "Invalid privileged approval blocked".to_owned()
    } else if let Some(h) = subagent.headline() {
        h
    } else if let crate::hook_proposal::HookProposalApproval::Valid(hp) = &hook_proposal {
        crate::hook_proposal::hook_proposal_headline(hp).to_owned()
    } else if let Some(s) = &schedule {
        crate::schedule::schedule_approval_headline(s).to_owned()
    } else {
        approval_headline(&source)
    };
    let requested_by: Option<&str> =
        subagent.child_label().or_else(|| (state.requester != "Aiden").then_some(state.requester.as_str()));
    let card_label = match requested_by {
        Some(who) => format!("Request from {who}: {headline}"),
        None => headline.clone(),
    };
    // Specialized cards (classification, hook proposals, form fill, subagent grants/shell/writes/mcp) are never remembered.
    let is_classifier = matches!(classifier, ClassifierApprovalState::Valid(_));
    let scopes = if can_allow && !is_classifier && !is_hook_proposal && !is_form_fill && !subagent.is_specialized() {
        pending.remember_scopes()
    } else {
        Vec::new()
    };
    let workspace_note = scopes.contains(&ToolApprovalScope::Workspace);
    let tinted = state.ui.arrival_until_ms.is_some_and(|until| until > host.now_ms());
    let fill = if tinted { css_mix(p.popover, p.status(Tone::Accent).ink, 88.0) } else { p.popover };

    let tile_icon = if command.is_some() {
        &lucide::SQUARE_TERMINAL
    } else {
        match preview {
            Some(ToolApprovalPreview::File { operation: FileOperation::Edit, .. }) => &lucide::FILE_PEN,
            Some(ToolApprovalPreview::File { .. }) => &lucide::FILE_PLUS,
            _ => &lucide::SHIELD_QUESTION_MARK,
        }
    };
    // `@media (max-height: 560px)`: the icon tile is the first thing to go.
    let compact = host.window_height().is_some_and(|h| h <= 560.0);
    let mut title = row()
        .key("approval-title")
        .items_center()
        .justify_center()
        .gap(6.0)
        // `.approval-icon-tile + * { margin-top: 0 }` once the tile is gone.
        .mt(if compact { 0.0 } else { 10.0 })
        .child(text(headline.clone()).font(t.strong).color(p.text).align(Align::Center).wrap());
    if state.pending_count > 1 {
        title = title.child(text(format!("1 of {}", state.pending_count)).font(t.regular).color(p.text3).nowrap());
    }
    let mut head = col().items_center();
    if !compact {
        head = head.child(
            row()
                .w(44.0)
                .h(44.0)
                .items_center()
                .justify_center()
                .squircle(ICON_TILE_RADIUS)
                .fill(p.fill_accent.rest)
                .child(icon(tile_icon, 20.0).color(p.fill_accent.foreground)),
        );
    }
    let head = head.child(title);

    let body = if malformed_privileged {
        text(MALFORMED_PRIVILEGED)
            .key("approval-summary")
            .font(t.small)
            .color(p.text)
            .wrap()
            .mt(12.0)
            .px(16.0)
            .py(12.0)
            .squircle(WELL_RADIUS)
            .fill(p.well)
    } else if !reviewable {
        text(UNREVIEWABLE)
            .key("approval-summary")
            .font(t.small)
            .color(p.text)
            .wrap()
            .mt(12.0)
            .px(16.0)
            .py(12.0)
            .squircle(WELL_RADIUS)
            .fill(p.well)
    } else if let ClassifierApprovalState::Valid(payload) = &classifier {
        classifier_well::<H>(payload, state.ui.show_classifier_state, state.ui.show_classifier_questions, p, t)
    } else if let crate::subagent::SubagentApprovalDetails::WorkspaceWrite(d) = &subagent {
        crate::subagent::subagent_workspace_write_approval_view(d, p, t)
    } else if let crate::subagent::SubagentApprovalDetails::McpMutation(d) = &subagent {
        crate::subagent::subagent_mcp_mutation_approval_view(d, p, t)
    } else if let crate::subagent::SubagentApprovalDetails::Shell(d) = &subagent {
        crate::subagent::subagent_shell_approval_view(d, p, t)
    } else if let crate::subagent::SubagentApprovalDetails::RunGrant(d) = &subagent {
        crate::subagent::subagent_run_grant_approval_view(d, p, t)
    } else if let crate::hook_proposal::HookProposalApproval::Valid(hp) = &hook_proposal {
        crate::hook_proposal::hook_proposal_view(hp, p, t)
    } else if let crate::form_fill::FormFillApprovalState::Valid(ff) = &form_fill {
        crate::form_fill::form_fill_approval_view::<H>(ff, &state.ui.form_fill_excluded, p, t)
    } else if let Some(sched) = &schedule {
        // `min-h-[min(7rem,12dvh)]`: the review gives up room first but keeps a few lines; past
        // that, the card scrolls from its question.
        let floor = schedule_review_floor(host);
        crate::schedule::schedule_approval_view(sched, host.platform(), host.now_ms(), p, t).shrink().min_h(floor)
    } else if let Some(ToolApprovalPreview::File { operation, path, lines, omitted_lines, .. }) = preview {
        file_change(*operation, path.as_str(), lines, *omitted_lines, p, t)
    } else if let Some(command) = &command {
        command_well::<H>(command, pending, state.ui.show_command, p, t)
    } else {
        scroll_well("approval-summary-scroll", 128.0)
            .mt(12.0)
            .px(16.0)
            .py(12.0)
            .squircle(WELL_RADIUS)
            .fill(p.well)
            .child(
                text(pending.summary.clone())
                    .key("approval-summary")
                    .focusable(true)
                    .focus_default(p)
                    // `variant="small" font-mono`.
                    .font(t.small.family(t.code.family))
                    .color(p.text)
                    .wrap(),
            )
    };

    // Something to decide on always shows above the actions, however little room the composer
    // leaves. Both floors include the body's 12 pt top margin, and no body is shorter than 48 pt.
    let body_floor = if schedule.is_some() { 12.0 + schedule_review_floor(host) } else { 48.0 };
    let live_voice = host.approval_live_voice();
    let disabled_reason = host.approval_disabled_reason();
    let mut card = col()
        .key(CARD_KEY)
        .role("region")
        .label(card_label)
        .description(described_by(pending, preview, command.as_deref(), reviewable, workspace_note))
        .focusable(true)
        .focus_default(p)
        .w_full()
        // The chat's footer gives the card only the room the composer leaves; keep header and
        // actions pinned inside the card padding and scroll only the review body when tall. Once
        // the body is down to its floor, the card itself scrolls.
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .padding(16.0)
        // `overflow-y-auto` under the stylesheet's `scrollbar-gutter: stable` keeps the classic
        // scrollbar's width free at the end.
        .pr(16.0 + SCROLLBAR_GUTTER)
        .squircle(RADII.composer)
        .fill(fill)
        .child(
            sr_only(
                row().role("status").live_region(LiveRegion::Polite).child(
                    text(approval_status_text_with_live(
                        pending,
                        state.pending_count,
                        &state.requester,
                        live_voice,
                        disabled_reason,
                    ))
                    .font(t.small),
                ),
            )
            .key("approval-live-status"),
        )
        .child(head)
        .child(col().w_full().min_h(body_floor).shrink().scroll(rune::ScrollSpec::default()).child(body))
        .child(
            text(if malformed_privileged {
                MALFORMED_PRIVILEGED.to_owned()
            } else if let Some(footer) = subagent.footer() {
                footer.to_owned()
            } else if schedule.is_some() {
                crate::schedule::schedule_approval_footer(host.platform())
            } else {
                approval_meta(preview, &state.requester)
            })
            .key("approval-meta")
            .font(t.small)
            .color(p.text2)
            .align(Align::Center)
            .wrap()
            .mt(10.0),
        );
    if workspace_note {
        card = card.child(
            text(WORKSPACE_NOTE)
                .key("approval-workspace-grant")
                .font(t.small)
                .color(p.text2)
                .align(Align::Center)
                .wrap()
                .mt(4.0),
        );
    }
    for note in &pending.notes {
        card = card.child(text(note.clone()).font(t.small).color(p.text3).align(Align::Center).wrap().mt(4.0));
    }
    if let Some(count) = host.approval_repeat_nudge() {
        card = card
            .child(
                text(crate::repeat_nudge::repeat_note(count))
                    .key("approval-repeat-note")
                    .font(t.small)
                    .color(p.text3)
                    .align(Align::Center)
                    .wrap()
                    .mt(4.0),
            )
            .child(
                row()
                    .key("approval-suggestion")
                    .role("group")
                    .label(crate::repeat_nudge::SWITCH_TO_AUTO_TEXT)
                    .flex_wrap()
                    .items_center()
                    .justify_center()
                    .gap(6.0)
                    .mt(4.0)
                    .child(text(crate::repeat_nudge::SWITCH_TO_AUTO_TEXT).font(t.small).color(p.text3).wrap())
                    .child(
                        Button::<H>::new("approval-switch-to-auto", crate::repeat_nudge::SWITCH_TO_AUTO_ACTION)
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .disabled(deciding)
                            .on_press(|h: &mut H, _| h.switch_to_auto())
                            .build(p, t),
                    ),
            );
    }
    if let Some(device) = &pending.allow_elsewhere {
        card = card.child(
            text(format!("Allow it on {device}."))
                .role("note")
                .font(t.small)
                .color(p.text2)
                .align(Align::Center)
                .mt(6.0),
        );
    }
    if let Some(reason) = disabled_reason {
        card = card.child(
            text(reason.to_owned())
                .key("approval-disabled-reason")
                .role("note")
                .font(t.small)
                .color(p.text2)
                .align(Align::Center)
                .wrap()
                .mt(6.0),
        );
    } else if let Some(mode) = live_voice {
        let (glyph, copy) = match mode {
            LiveVoiceApprovalMode::Voice => (&lucide::MIC, "Live is listening. Say “allow” or “deny”."),
            LiveVoiceApprovalMode::Tap => (&lucide::HAND, "Live can’t answer this one. Tap to choose."),
        };
        card = card.child(
            row()
                .key("approval-live-voice-hint")
                .role("note")
                .label(copy)
                .items_center()
                .justify_center()
                .gap(6.0)
                .mt(6.0)
                .child(icon(glyph, 14.0).color(p.text3).a11y_hidden())
                .child(text(copy).font(t.small).color(p.text2).align(Align::Center).wrap()),
        );
    }
    if let Some(error) = state.reply.error_for(&pending.approval_id) {
        card = card.child(
            text(error.to_owned())
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .align(Align::Center)
                .mt(6.0),
        );
    }
    let custom_allow_label: Option<String> = match &form_fill {
        crate::form_fill::FormFillApprovalState::Valid(ff) => {
            Some(crate::form_fill::form_fill_allow_label(ff, &state.ui.form_fill_excluded))
        }
        _ => subagent.allow_label().map(str::to_owned),
    };
    let custom_deny_label = if is_form_fill { Some("Cancel") } else { None };
    card = card.child(actions(
        host,
        &pending.approval_id,
        can_allow,
        &scopes,
        deciding,
        is_hook_proposal,
        custom_deny_label,
        custom_allow_label.as_deref(),
        p,
        t,
    ));
    for s in p.elevation.composer {
        card = card.box_shadow(to_shadow(s));
    }
    let mut out = col().key("approval-dock").w_full().shrink().min_h(0.0).child(card);
    if state.ui.menu_open && !scopes.is_empty() && !deciding && disabled_reason.is_none() {
        out = out.child(remember_menu::<H>(
            pending,
            &scopes,
            state.always_option.as_ref(),
            state.ui.menu_highlight,
            &m,
            p,
            t,
        ));
    }
    out
}

fn command_well<H: ApprovalsHost + 'static>(
    command: &str,
    pending: &PendingApproval,
    show_command: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let explanation = pending.reading.as_ref().and_then(|r| r.explanation.clone());
    let tags = pending.reading.as_ref().map(|r| r.tags.clone()).unwrap_or_default();
    let show_words = explanation.is_some() && !show_command;
    let flip_label = if show_words { "Show the command" } else { "Show what it will do" };
    // `approval-well max-h-40 overflow-y-auto py-3 pl-4` plus `pr-12` (words) or `pr-20` /
    // `pr-10` (command): the face spans the well, keeps the scrollbar gutter free, and the
    // flip and copy buttons float over its top-right corner.
    let gutter = SCROLLBAR_GUTTER;
    let face = scroll_well("approval-summary", 160.0).focusable(true).focus_default(p).py(12.0).pl(16.0);
    let face = if let (true, Some(words)) = (show_words, explanation.clone()) {
        face.pr(48.0 + gutter)
            .child(text("What it will do").font(t.small).color(p.text3))
            .child(text(words).font(t.regular).color(p.text).wrap())
    } else {
        let mono = t.regular.family(t.code.family);
        let mut face = face.pr(if explanation.is_some() { 80.0 } else { 40.0 } + gutter);
        if explanation.is_some() {
            face = face.child(text("Command").font(t.small).color(p.text3));
        }
        face.child(
            row()
                .items_start()
                .child(text("$ ").a11y_hidden().font(mono).color(p.text3).nowrap())
                .child(text(command.to_owned()).key("approval-command-text").font(mono).color(p.text).wrap()),
        )
    };
    let mut tools = row().items_center().gap(2.0);
    if explanation.is_some() {
        tools = tools.child(
            // `iconOnly size="small" className="text-tertiary"` around a `size-3.5` glyph;
            // `styles.css:677` gives every button the button corners.
            Button::<H>::new("approval-flip", flip_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .content(icon(&lucide::ARROW_LEFT_RIGHT, 14.0).color(p.text3))
                .on_press(|h: &mut H, _| {
                    let ui = &mut h.approvals_mut().ui;
                    ui.show_command = !ui.show_command;
                    ui.flipped = true;
                })
                .build(p, t)
                .size(28.0, 28.0)
                .px(0.0)
                .py(0.0),
        );
    }
    if !show_words {
        let command = command.to_owned();
        tools = tools.child(
            Button::<H>::new("approval-copy", "Copy command")
                .variant(Variant::Transparent)
                .size(Size::Small)
                // `inlineActionButtonClassName` (`copy-button.tsx:14`): `px-1.5 py-1 rounded-pill
                // text-tertiary` around a `size-3.5` glyph;
                // `styles.css:677` gives every button the button corners.
                .content(icon(&lucide::COPY, 14.0).color(p.text3))
                .on_press(move |h: &mut H, tx| h.copy_text(&command, tx))
                .build(p, t)
                .size(26.0, 22.0)
                .min_h(22.0)
                .px(0.0)
                .py(0.0)
                .button_shape()
                .hover_fill(p.list_hover)
                .press_fill(p.list_selection),
        );
    }
    let mut well = col().w_full().child(
        col()
            .mt(12.0)
            .w_full()
            .squircle(WELL_RADIUS)
            .fill(p.well)
            .child(face)
            // `absolute top-2 right-2 flex items-center gap-0.5`.
            .child(tools.pin(None, Some(8.0), Some(8.0), None)),
    );
    if !tags.is_empty() {
        let mut list = row()
            .key("approval-tags")
            .role("list")
            .label("What Aiden sees in this command")
            .mt(8.0)
            .w_full()
            .justify_center()
            .flex_wrap()
            .gap(6.0);
        for tag in tags {
            let color = if tag.tone == "risk" { BadgeColor::Red } else { BadgeColor::Gray };
            list = list.child(el().role("listitem").child(badge(tag.label, color, false, p, t)));
        }
        well = well.child(list);
    }
    well
}

fn file_change(
    operation: FileOperation,
    path: &str,
    lines: &[aiden_shared::tool_approval_preview::ToolApprovalPreviewLine],
    omitted: usize,
    p: &Pal,
    t: &Type,
) -> El {
    let label =
        if operation == FileOperation::Edit { format!("Change to {path}") } else { format!("New contents of {path}") };
    let mut group = col()
        .key("approval-summary")
        .role("group")
        .label(label)
        .focusable(true)
        .focus_default(p)
        .mt(12.0)
        .w_full()
        .max_h(224.0)
        .scroll(rune::ScrollSpec::default())
        .py(10.0)
        .squircle(WELL_RADIUS)
        .fill(p.well);
    if lines.is_empty() {
        let empty = if operation == FileOperation::Write { "Empty file" } else { "No visible change" };
        group = group.child(text(empty).font(t.small).color(p.text3).px(16.0));
    }
    for (i, line) in lines.iter().enumerate() {
        let shown = if line.text.as_str().is_empty() { " ".to_owned() } else { line.text.as_str().to_owned() };
        if operation == FileOperation::Write {
            group = group.child(text(shown).font(t.small.family(t.code.family)).color(p.text).nowrap().px(16.0));
            continue;
        }
        if line.line_type == PreviewLineType::Note {
            let key = format!("approval-line-{i}-note");
            let above = if i == 0 { 0.0 } else { 8.0 };
            group = group.child(text(shown).key(key).font(t.small).color(p.text3).px(16.0).pt(above).pb(2.0));
            continue;
        }
        let (mark, sr, fill, ink) = match line.line_type {
            PreviewLineType::Removed => ("- ", "Removed: ", p.status(Tone::Red).surface, p.status(Tone::Red).ink),
            PreviewLineType::Added => ("+ ", "Added: ", p.status(Tone::Green).surface, p.status(Tone::Green).ink),
            PreviewLineType::Context | PreviewLineType::Note => ("  ", "", aiden_ui::pal::CLEAR, p.text3),
        };
        let mut band = row().key(format!("approval-line-{i}-{}", line.line_type.as_str())).w_full().px(16.0).fill(fill);
        if !sr.is_empty() {
            band = band.child(sr_only(text(sr).font(t.small)));
        }
        group = group.child(
            band.child(text(mark).a11y_hidden().font(t.small.family(t.code.family)).color(ink).nowrap())
                .child(text(shown).font(t.small.family(t.code.family)).color(ink).nowrap()),
        );
    }
    if omitted > 0 {
        group = group.child(
            text(format!("{omitted} more {} not shown", if omitted == 1 { "line" } else { "lines" }))
                .font(t.small)
                .color(p.text3)
                .px(16.0)
                .pt(4.0),
        );
    }
    group
}

/// Tailwind's `@md` container width: the shortcut hints show only where both buttons fit them.
pub const HINT_MIN_WIDTH: f32 = 448.0;

/// The visible `⌘⌫` / `⌘↩` hint after a button's label (`ml-1.5 font-normal opacity-65`).
fn shortcut_hint(shortcut: ApprovalShortcut, platform: aiden_core::Platform, ink: rune::Color, t: &Type) -> El {
    let key = match shortcut {
        ApprovalShortcut::Allow => "approval-shortcut-allow",
        ApprovalShortcut::Deny => "approval-shortcut-deny",
    };
    text(approval_shortcut_label(shortcut, platform))
        .key(key)
        .font(rune::TextStyle { weight: 400.0, ..t.button })
        .color(ink.alpha(ink.a * 0.65))
        .ml(6.0)
        .nowrap()
        .a11y_hidden()
}

#[allow(clippy::too_many_arguments, reason = "card action bar inputs")]
fn actions<H: ApprovalsHost + 'static>(
    host: &H,
    shown: &str,
    can_allow: bool,
    scopes: &[ToolApprovalScope],
    deciding: bool,
    held_change: bool,
    custom_deny_label: Option<&'static str>,
    custom_allow_label: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    let state = host.approvals();
    let platform = host.platform();
    let keys = state.keyboard_shortcuts;
    let disabled = deciding || host.approval_disabled_reason().is_some();
    let hints = keys && !disabled && state.ui.actions_wide;
    let deny_label = custom_deny_label.unwrap_or(if held_change { "Dismiss" } else { "Deny" });
    let mut deny = Button::<H>::new("approval-deny", deny_label)
        .variant(Variant::Filled)
        .size(Size::Large)
        .disabled(disabled)
        .on_press({
            let shown = shown.to_owned();
            move |h: &mut H, _| decide(h, &shown, Decision::Deny, None)
        })
        .build(p, t)
        .grow(1.0)
        .label(deny_label);
    if keys {
        deny = deny.shortcut_hint(approval_aria_key_shortcut(ApprovalShortcut::Deny, platform));
    }
    if hints {
        deny = deny.child(shortcut_hint(ApprovalShortcut::Deny, platform, look(p, Variant::Filled, false).ink, t));
    }
    let mut out = row()
        .key("approval-actions")
        .mt(14.0)
        .gap(8.0)
        .w_full()
        .on_layout(|h: &mut H, rect: [f32; 4]| {
            let wide = rect[2] >= HINT_MIN_WIDTH;
            if h.approvals().ui.actions_wide != wide {
                h.approvals_mut().ui.actions_wide = wide;
            }
        })
        .child(deny);
    if can_allow {
        let allow_label = if deciding {
            "Sending…"
        } else if let Some(label) = custom_allow_label {
            label
        } else if held_change {
            "Apply"
        } else {
            "Allow once"
        };
        let joined = !scopes.is_empty();
        let button = Button::<H>::new("approval-allow", allow_label)
            .variant(Variant::Accent)
            .size(Size::Large)
            .disabled(disabled)
            .on_press({
                let shown = shown.to_owned();
                move |h: &mut H, _| decide(h, &shown, Decision::Allow, None)
            });
        let mut allow = if joined { button.flat() } else { button }.build(p, t).grow(1.0).min_w(0.0).label(allow_label);
        if keys {
            allow = allow.shortcut_hint(approval_aria_key_shortcut(ApprovalShortcut::Allow, platform));
        }
        if hints {
            allow =
                allow.child(shortcut_hint(ApprovalShortcut::Allow, platform, look(p, Variant::Accent, false).ink, t));
        }
        if !joined {
            out = out.child(row().key("approval-allow-group").grow(1.0).min_w(0.0).child(allow));
            return out;
        }
        let open = state.ui.menu_open && !disabled;
        let divider = p.fill_accent.foreground;
        // The chevron is split off by `border-l border-fill-accent-foreground/25`.
        let more = Button::<H>::new("approval-more", "More ways to allow")
            .variant(Variant::Accent)
            .size(Size::Large)
            .icon(&lucide::CHEVRON_DOWN)
            .icon_size(16.0)
            .icon_only()
            .flat()
            .disabled(disabled)
            .expanded(open)
            .on_press(|h: &mut H, _| {
                let ui = &mut h.approvals_mut().ui;
                ui.menu_open = !ui.menu_open;
                ui.menu_highlight = None;
            })
            .build(p, t)
            .has_popup(rune::HasPopup::Menu)
            .w(40.0)
            .border_sides([0.0, 0.0, 0.0, 1.0], divider.alpha(divider.a * 0.25));
        out = out.child(action_group(p, "approval-allow-group", allow, more).grow(1.0).min_w(0.0));
    }
    out
}

fn remember_menu<H: ApprovalsHost + 'static>(
    pending: &PendingApproval,
    scopes: &[ToolApprovalScope],
    always_option: Option<&AlwaysOption>,
    highlight: Option<usize>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let mut menu = col()
        .key("approval-remember-menu")
        .role("menu")
        .label("More ways to allow")
        .w(320.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored("approval-more", Side::Top, Align::End, 6.0)
        .modal_tx(true, |h: &mut H, _tx: &mut Tx| h.approvals_mut().ui.menu_open = false)
        .on_key(|h: &mut H, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape {
                h.approvals_mut().ui.menu_open = false;
                return true;
            }
            false
        });
    for s in p.elevation.popover {
        menu = menu.box_shadow(to_shadow(s));
    }
    let rows = Rc::new(scopes.to_vec());
    for (i, scope) in rows.iter().enumerate() {
        let lit = highlight == Some(i);
        let (fill, ink, sub) = if lit {
            (p.fill_accent.rest, p.fill_accent.foreground, p.fill_accent.foreground)
        } else {
            (aiden_ui::pal::CLEAR, p.text, p.text3)
        };
        let (label, hint) = match (scope, always_option) {
            (ToolApprovalScope::Always, Some(opt)) => (opt.label.as_str(), opt.hint.clone()),
            _ => (scope.label(), remember_scope_hint(*scope, pending)),
        };
        let scope = *scope;
        menu = menu.child(
            col()
                .key(format!("approval-remember-{}", scope.as_str()))
                .role("menuitem")
                .label(label)
                .description(hint.clone())
                .focusable(true)
                .no_focus_ring()
                .min_h(28.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.menu)
                .fill(fill)
                .child(text(label).font(t.regular).color(ink))
                .child(text(hint).font(t.small).color(sub).wrap())
                .on_press({
                    let shown = pending.approval_id.clone();
                    move |h: &mut H, _: &mut Tx| decide(h, &shown, Decision::Allow, Some(scope))
                })
                .on_hover_change(move |h: &mut H, inside: bool, _tx: &mut Tx| {
                    h.approvals_mut().ui.menu_highlight = if inside { Some(i) } else { None };
                }),
        );
    }
    aiden_ui::components::overlay::popup_motion(menu, aiden_ui::components::overlay::PopupMotion::Popover(Side::Top), m)
}

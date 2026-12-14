//! 1:1 Rune port of `renderer/main/remote-chat-view.tsx`:
//! `remote_fork_error_message`, `RemoteChatViewState`, `remote_chat_view`,
//! reconciliation banners, read-only approval/question cards, and remote header.

use aiden_composer_core::ask_user_question::AskUserQuestionPrompt;
use aiden_peer::hosts::chat_session_control::{ChatSessionElsewhereNotice, ChatSessionUnresolved};
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, HostChatControlError, is_outcome_unknown};
use aiden_peer::hosts::remote_chat_mapper::RemoteTranscript;
use aiden_peer::hosts::remote_stream_translator::{RemoteRunApprovalPrompt, RemoteRunView, remote_run_transcript};
use aiden_peer::hosts::sidebar_remote_groups::SidebarHost;
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use crate::sidebar_remote::{remote_host_chip, remote_host_status_row};

pub const REMOTE_CHAT_VIEW_KEY: &str = "remote-chat-view";
pub const REMOTE_CHAT_HEADER_KEY: &str = "remote-chat-header";
pub const REMOTE_CHAT_MESSAGES_KEY: &str = "remote-chat-messages";

/// `remoteForkErrorMessage` (`renderer/main/remote-chat-view.tsx:212-224`).
pub fn remote_fork_error_message(error: &HostChatControlError, host_label: &str) -> String {
    if is_outcome_unknown(error) {
        return format!("{host_label} didn't confirm the fork. Fork again to check; it won't make a second copy.");
    }
    if error.remote_code.as_deref() == Some("operation_in_progress") && error.retryable == Some(true) {
        return "Finish the current response or approval before copying this chat.".to_owned();
    }
    if error.remote_code.as_deref() == Some("revision_conflict") {
        return format!("This chat changed on {host_label}. Try forking again.");
    }
    if !error.message.is_empty() { error.message.clone() } else { "Couldn't fork this chat.".to_owned() }
}

/// `INPUT_REJECTION` (`renderer/main/remote-chat-view.tsx:110-115`): why the host refused guidance.
pub fn remote_run_input_rejection(reason: Option<&str>) -> &'static str {
    match reason {
        Some("run_not_active") => "That run already finished. Send this as a new message.",
        Some("cancelled") => "That run was stopped before your message arrived.",
        Some("capacity") => "Too many messages are already waiting on that run.",
        _ => "That message can't be added to the run.",
    }
}

/// `toast.info` when the host saved guidance to the chat after its run ended.
pub const REMOTE_INPUT_COMMITTED_NOTICE: &str = "The run ended first, so your message was saved to the conversation.";

/// `remoteComposerActions(...).sendTurn` (`remote-chat-view.tsx:137-152`): the turn's receipt, or
/// `Ok(None)` when the outcome is unknown and the reconciliation banner holds the text (the
/// composer clears). `Err` keeps the draft. `uploads` were read on this computer and are sent to
/// the chat's host with the turn.
pub async fn remote_composer_send_turn(
    control: Option<&aiden_peer::hosts::chat_session_control::ChatSessionControl>,
    host_label: &str,
    text: &str,
    uploads: Vec<aiden_peer::hosts::host_chat_adapter::HostChatAttachmentUpload>,
    skill: Option<aiden_slash::catalog::SkillInvocationV1>,
    turn_selection: aiden_peer::hosts::remote_turn_selection::RemoteTurnExtras,
) -> Result<Option<aiden_peer::hosts::host_chat_adapter::HostChatTurnReceipt>, String> {
    let Some(control) = control else { return Err(format!("Connecting to {host_label}…")) };
    let extras = aiden_peer::hosts::chat_session_control::ChatSendExtras {
        attachments: uploads,
        skill,
        model: turn_selection.model,
        thinking_level: turn_selection.thinking_level,
    };
    match control.send(text.to_owned(), extras).await {
        Ok(receipt) => Ok(Some(receipt)),
        // The banner keeps the text and retries it with the same key; the composer clears.
        Err(error) if is_outcome_unknown(&error) => Ok(None),
        Err(error) => Err(error.message),
    }
}

/// `remoteComposerActions(...).submitInput(mode)` (`remote-chat-view.tsx:158-176`). `Ok(Some)`
/// carries the `toast.info` to show when the host saved the text after its run ended (the draft is
/// consumed); `Ok(None)` consumes it silently (admitted, or held by the reconciliation banner);
/// `Err` restores the draft with the reason.
pub async fn remote_composer_submit_input(
    control: Option<&aiden_peer::hosts::chat_session_control::ChatSessionControl>,
    run_id: Option<&str>,
    host_label: &str,
    mode: aiden_peer::hosts::host_chat_adapter::ChatRunInputMode,
    text: &str,
    attachments_or_skill: bool,
) -> Result<Option<&'static str>, String> {
    let Some(control) = control else { return Err(format!("Connecting to {host_label}…")) };
    // A running turn on the host takes text only; nothing is dropped silently.
    if attachments_or_skill {
        return Err("Send attachments and skills as a new message after this run.".to_owned());
    }
    let Some(run_id) = run_id else { return Err(format!("Wait for the run to start on {host_label}.")) };
    match control.submit_input(run_id.to_owned(), mode, text.to_owned(), None).await {
        Ok(result) if result.admitted => Ok(None),
        // The host saved it to the chat; restoring it would invite a duplicate send.
        Ok(result) if result.committed => Ok(Some(REMOTE_INPUT_COMMITTED_NOTICE)),
        Ok(result) => Err(remote_run_input_rejection(Some(result.reason.as_deref().unwrap_or("invalid"))).to_owned()),
        Err(error) if is_outcome_unknown(&error) => Ok(None),
        Err(error) => Err(error.message),
    }
}

/// Where a fork came from (`RemoteChatLineage` + `ChatLineageLine`): the label, and the source
/// chat to open while the host still lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteChatLineageView {
    /// `forkedFromLabel(sourceTitle)`, or "Forked from another chat" once the source is gone.
    pub label: String,
    /// The source chat on the same host, when it is still listed.
    pub source_chat_id: Option<String>,
}

/// Snapshot rendered by `remote_chat_view`.
#[derive(Debug, Clone)]
pub struct RemoteChatViewSnapshot {
    pub title: String,
    pub host: SidebarHost,
    pub transcript: RemoteTranscript,
    pub run: RemoteRunView,
    pub loading_initial: bool,
    pub loading_older: bool,
    pub error: Option<String>,
    pub unresolved: Option<ChatSessionUnresolved>,
    pub elsewhere: Option<ChatSessionElsewhereNotice>,
    pub recovery_error: Option<String>,
    pub reconnecting: bool,
    pub can_respond_approval: bool,
    pub can_answer_question: bool,
    pub can_rename: bool,
    pub can_delete: bool,
    /// Where this chat was forked from.
    pub lineage: Option<RemoteChatLineageView>,
    /// An earlier fork's outcome is unknown (`state.unresolvedFork`).
    pub unresolved_fork: bool,
    /// `refusal("answerQuestion")`.
    pub question_refusal: Option<String>,
    /// `refusal("respondApproval")`.
    pub approval_refusal: Option<String>,
    /// `refusal(unresolved.kind)` for the unresolved banner's Retry.
    pub retry_refusal: Option<String>,
    /// The approval whose decision is on its way (`state.decidingApprovalId`).
    pub deciding_approval_id: Option<String>,
}

pub type RemoteChatActionFn<S> = Box<dyn Fn(&mut S, &mut Tx)>;
pub type RemoteChatStrActionFn<S> = Box<dyn Fn(&mut S, &str, &mut Tx)>;
pub type RemoteChatApproveFn<S> = Box<dyn Fn(&mut S, &str, bool, &mut Tx)>;

/// Action handlers wired into `remote_chat_view`.
pub struct RemoteChatViewHandlers<S: 'static> {
    pub on_load_older: RemoteChatActionFn<S>,
    pub on_reconnect: RemoteChatStrActionFn<S>,
    pub on_manage: RemoteChatActionFn<S>,
    pub on_retry_unresolved: RemoteChatActionFn<S>,
    pub on_dismiss_unresolved: RemoteChatActionFn<S>,
    pub on_dismiss_elsewhere: RemoteChatActionFn<S>,
    pub on_retry_recovery: RemoteChatActionFn<S>,
    pub on_approve: RemoteChatApproveFn<S>,
    /// "I checked <host>" on the unconfirmed-fork notice (`control.dismissFork()`).
    pub on_dismiss_fork: RemoteChatActionFn<S>,
}

fn read_only_approval_card(prompt: &RemoteRunApprovalPrompt, reason: &str, p: &Pal, t: &Type) -> El {
    col()
        .key(format!("remote-ro-approval-{}", prompt.approval_id))
        .role("region")
        .label(prompt.tool_name.clone())
        .w_full()
        .gap(10.0)
        .radius(RADII.composer)
        .fill(p.popover)
        .padding(16.0)
        .child(text(format!("Review before {}", prompt.tool_name)).font(t.strong).color(p.text))
        .child(
            col()
                .w_full()
                .radius(RADII.control)
                .fill(p.well)
                .px(16.0)
                .py(12.0)
                .child(text(prompt.summary.clone()).font(t.small).color(p.text).wrap()),
        )
        .child(text(reason.to_owned()).font(t.small).color(p.text2).wrap())
}

fn interactive_approval_card<S: 'static>(
    prompt: &RemoteRunApprovalPrompt,
    total_count: usize,
    disabled: bool,
    on_approve: std::rc::Rc<RemoteChatApproveFn<S>>,
    p: &Pal,
    t: &Type,
) -> El {
    let id_deny = prompt.approval_id.clone();
    let id_allow = prompt.approval_id.clone();
    let cb_deny = std::rc::Rc::clone(&on_approve);
    let cb_allow = on_approve;
    let mut actions = row().gap(8.0).child(
        Button::<S>::new(format!("remote-approval-deny-{}", prompt.approval_id), "Deny")
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(disabled)
            .on_press(move |s: &mut S, tx: &mut Tx| cb_deny(s, &id_deny, false, tx))
            .build(p, t),
    );
    if prompt.can_allow {
        actions = actions.child(
            Button::<S>::new(format!("remote-approval-allow-{}", prompt.approval_id), "Allow once")
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(disabled)
                .on_press(move |s: &mut S, tx: &mut Tx| cb_allow(s, &id_allow, true, tx))
                .build(p, t),
        );
    }
    let heading = if total_count > 1 {
        format!("Review before {} · 1 of {total_count}", prompt.tool_name)
    } else {
        format!("Review before {}", prompt.tool_name)
    };
    col()
        .key(format!("remote-approval-{}", prompt.approval_id))
        .role("region")
        .label(format!("Approval needed for {}", prompt.tool_name))
        .w_full()
        .gap(10.0)
        .radius(RADII.composer)
        .fill(p.popover)
        .padding(16.0)
        .child(text(heading).font(t.strong).color(p.text))
        .child(
            col()
                .w_full()
                .radius(RADII.control)
                .fill(p.well)
                .px(16.0)
                .py(12.0)
                .child(text(prompt.summary.clone()).font(t.small).color(p.text).wrap()),
        )
        .child(actions)
}

/// The question's options, drawn in the pane only when no composer is mounted (the app mounts the
/// shared composer, whose `AskUserQuestionComposer` answers on the host).
fn interactive_question_card<S: 'static>(prompt: &AskUserQuestionPrompt, p: &Pal, t: &Type) -> El {
    let mut card = col()
        .key(format!("remote-question-{}", prompt.prompt_id))
        .role("region")
        .label("Aiden is asking a question")
        .w_full()
        .gap(8.0)
        .radius(RADII.composer)
        .fill(p.popover)
        .padding(16.0)
        .child(text("Aiden is asking a question").font(t.small_strong).color(p.text));
    for (qi, q) in prompt.questions.iter().enumerate() {
        let mut opts = row().role("group").label(q.header.clone()).flex_wrap().gap(6.0);
        for (oi, opt) in q.options.iter().enumerate() {
            opts = opts.child(
                Button::<S>::new(format!("remote-q-{}-{qi}-{oi}", prompt.prompt_id), opt.label.clone())
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .disabled(true)
                    .build(p, t),
            );
        }
        card = card.child(text(q.question.clone()).font(t.small).color(p.text).wrap()).child(opts);
    }
    card
}

fn read_only_question_card(prompt: &AskUserQuestionPrompt, reason: &str, p: &Pal, t: &Type) -> El {
    let mut card = col()
        .key(format!("remote-ro-question-{}", prompt.prompt_id))
        .role("region")
        .label("Aiden is asking a question")
        .w_full()
        .gap(6.0)
        .radius(RADII.composer)
        .fill(p.popover)
        .padding(16.0)
        .child(text("Aiden is asking a question").font(t.small_strong).color(p.text));
    for q in &prompt.questions {
        card = card.child(text(q.question.clone()).font(t.small).color(p.text2).wrap());
    }
    card.child(text(reason.to_owned()).font(t.small).color(p.text3).wrap())
}

fn message_row(message: &ChatMessage, p: &Pal, t: &Type) -> El {
    let is_user = message.role == ChatRole::User;
    let mut bubble = col()
        .key(format!("remote-msg-{}", message.id))
        .w_full()
        .gap(6.0)
        .px(16.0)
        .py(10.0)
        .radius(RADII.card)
        .fill(if is_user { p.control } else { p.window_base });

    if let Some(reasoning) = &message.reasoning
        && !reasoning.is_empty()
    {
        bubble = bubble.child(
            col()
                .radius(RADII.control)
                .fill(p.well)
                .px(12.0)
                .py(8.0)
                .child(text(reasoning.to_string()).font(t.small).color(p.text2).wrap()),
        );
    }

    bubble = bubble.child(text(message.content.to_string()).font(t.regular).color(p.text).wrap());

    if let Some(atts) = &message.attachments
        && !atts.is_empty()
    {
        let mut strip = row().flex_wrap().gap(6.0);
        for att in atts {
            strip = strip.child(
                row()
                    .key(format!("remote-att-{}", att.id))
                    .items_center()
                    .gap(4.0)
                    .px(8.0)
                    .py(4.0)
                    .radius(RADII.control)
                    .fill(p.well)
                    .child(icon(&aiden_icons::lucide::PAPERCLIP, 12.0).color(p.text2).a11y_hidden())
                    .child(text(att.name.to_string()).font(t.mini).color(p.text2)),
            );
        }
        bubble = bubble.child(strip);
    }

    bubble
}

/// Where the remote chat's header sits in the window. In the app it is the window's top bar
/// (`ScrollArea title`/`titleAccessory` replace the local chat's top bar): the header band height,
/// the collapsed-sidebar inset on the left and the window-controls reserve on the right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemoteChatHeaderFrame {
    /// Minimum height of the band.
    pub min_h: f32,
    /// Left padding (the leading cluster inset when the sidebar is collapsed).
    pub left_pad: f32,
    /// Right padding.
    pub right_pad: f32,
    /// Whether the band drags the window, as the local top bar does.
    pub window_drag: bool,
}

impl Default for RemoteChatHeaderFrame {
    fn default() -> Self {
        Self { min_h: 0.0, left_pad: 20.0, right_pad: 20.0, window_drag: false }
    }
}

/// The header band (`ScrollArea title` + `titleAccessory` + `actions`): the chat's title, its fork
/// lineage line (`ChatLineageLine`, a button while the source is listed), the host chip and the
/// trailing actions (the Chat actions menu trigger).
#[allow(clippy::too_many_arguments)]
pub fn remote_chat_header<S: 'static>(
    title: &str,
    lineage: Option<&RemoteChatLineageView>,
    on_open_source: Option<RemoteChatStrActionFn<S>>,
    host: &SidebarHost,
    actions: Option<El>,
    frame: RemoteChatHeaderFrame,
    p: &Pal,
    t: &Type,
) -> El {
    let title_text = text(title.to_owned()).font(t.strong).color(p.text).truncate().min_w(0.0);
    let heading = if let Some(lineage) = lineage {
        let content = match (&lineage.source_chat_id, on_open_source) {
            (Some(source), Some(open)) => {
                let source = source.clone();
                rune::el()
                    .key("remote-chat-fork-lineage-source")
                    .role("button")
                    .label(lineage.label.clone())
                    .focusable(true)
                    .min_w(0.0)
                    .radius(RADII.control)
                    .on_press_tx(move |s: &mut S, tx| open(s, &source, tx))
                    .child(text(lineage.label.clone()).font(t.small).color(p.text2).truncate().min_w(0.0))
            }
            _ => text(lineage.label.clone())
                .key("remote-chat-fork-lineage-source")
                .font(t.small)
                .color(p.text2)
                .truncate()
                .min_w(0.0),
        };
        col().role("heading").level(1).label(title.to_owned()).min_w(0.0).shrink().child(title_text).child(
            row()
                .key("remote-chat-fork-lineage")
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(icon(&aiden_icons::lucide::GIT_FORK, 12.0).color(p.text2).a11y_hidden())
                .child(content),
        )
    } else {
        row().role("heading").level(1).label(title.to_owned()).min_w(0.0).shrink().child(title_text)
    };
    let mut header = row()
        .key(REMOTE_CHAT_HEADER_KEY)
        .role("banner")
        .w_full()
        .min_h(frame.min_h)
        .items_center()
        .gap(12.0)
        .pl(frame.left_pad)
        .pr(frame.right_pad)
        .py(if frame.min_h > 0.0 { 0.0 } else { 12.0 })
        .child(row().min_w(0.0).grow(1.0).items_center().gap(12.0).child(heading).child(remote_host_chip(host, p, t)));
    if let Some(actions) = actions {
        header = header.child(actions);
    }
    if frame.window_drag { header.window_drag() } else { header.border_sides([0.0, 0.0, 1.0, 0.0], p.separator) }
}

/// `ControlNotice`: a `Callout` row (`flex-row items-start gap-2.5`) with its icon, message and
/// actions. Warning notices use the warning surface; info notices the gray well.
fn control_notice(key: &str, warning: bool, role: &'static str, body: El, actions: Option<El>, p: &Pal) -> El {
    let (fill, glyph, ink) = if warning {
        (p.status(Tone::Warning).surface, &aiden_icons::lucide::TRIANGLE_ALERT, p.status(Tone::Warning).ink)
    } else {
        (p.well, &aiden_icons::lucide::INFO, p.text2)
    };
    let mut notice = row()
        .key(key.to_owned())
        .role(role)
        .w_full()
        .items_start()
        .gap(10.0)
        .radius(RADII.card)
        .fill(fill)
        .padding(12.0)
        .child(icon(glyph, 16.0).color(ink).mt(2.0).a11y_hidden())
        .child(body.min_w(0.0).grow(1.0));
    if let Some(actions) = actions {
        notice = notice.child(row().items_center().gap(6.0).child(actions));
    }
    notice
}

/// The transcript column above the composer (`ScrollAreaFooterStack`): the open approval, the
/// prompts waiting behind it, the elsewhere / unconfirmed-fork / recovery / unresolved notices,
/// the host status row with the stale line, then `composer_slot` (the composer, the open
/// question's composer, or the line that replaces it).
pub fn remote_chat_dock<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    composer_slot: Option<El>,
    handlers: RemoteChatViewHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let RemoteChatViewHandlers {
        on_reconnect,
        on_manage,
        on_retry_unresolved,
        on_dismiss_unresolved,
        on_dismiss_elsewhere,
        on_retry_recovery,
        on_approve,
        on_dismiss_fork,
        on_load_older: _,
    } = handlers;
    let label = snap.host.label.clone();
    let live = !snap.run.ended && snap.run.run_id.is_some();
    let run_id = if live { snap.run.run_id.clone() } else { None };
    let approvals: &[RemoteRunApprovalPrompt] = if live { &snap.run.approvals } else { &[] };
    let questions: &[AskUserQuestionPrompt] = if live { &snap.run.questions } else { &[] };
    let unavailable = matches!(snap.host.availability, HostAvailability::Offline | HostAvailability::Blocked);

    let mut dock = col().key("remote-chat-dock").w_full().gap(8.0).pb(8.0);

    // Decisions go out one at a time: only the first approval takes input.
    let approve_rc = std::rc::Rc::new(on_approve);
    for (idx, approval) in approvals.iter().enumerate() {
        if idx == 0 && snap.can_respond_approval {
            let disabled = snap.approval_refusal.is_some()
                || run_id.is_none()
                || snap.deciding_approval_id.as_deref() == Some(approval.approval_id.as_str());
            dock = dock.child(interactive_approval_card(
                approval,
                approvals.len(),
                disabled,
                std::rc::Rc::clone(&approve_rc),
                p,
                t,
            ));
        } else {
            let reason = if snap.can_respond_approval {
                "Answer the approval above first.".to_owned()
            } else {
                format!("Approve or deny it on {label}.")
            };
            dock = dock.child(read_only_approval_card(approval, &reason, p, t));
        }
    }
    // The open question replaces the composer (`AskUserQuestionComposer` in the slot); the rest
    // wait read-only.
    let open_question =
        snap.can_answer_question && snap.question_refusal.is_none() && run_id.is_some() && !questions.is_empty();
    for (idx, question) in questions.iter().enumerate() {
        if idx == 0 && open_question {
            if composer_slot.is_none() {
                dock = dock.child(interactive_question_card::<S>(question, p, t));
            }
            continue;
        }
        let reason = if snap.can_answer_question {
            snap.question_refusal.clone().unwrap_or_else(|| "Answer the question above first.".to_owned())
        } else {
            format!("Answer it on {label}.")
        };
        dock = dock.child(read_only_question_card(question, &reason, p, t));
    }

    if let Some(elsewhere) = &snap.elsewhere {
        let body = if elsewhere.kind == "approval" {
            match elsewhere.decision.as_deref() {
                Some("allow") => "Another device allowed it first. Your decision was not applied.",
                Some(_) => "Another device denied it first. Your decision was not applied.",
                None => "Another device answered it first. Your decision was not applied.",
            }
        } else {
            "Another device answered this question first. Your answer was not applied."
        };
        dock = dock.child(control_notice(
            "remote-elsewhere-notice",
            false,
            "status",
            col()
                .child(text("Already answered elsewhere").font(t.small_strong).color(p.text).wrap())
                .child(text(body).font(t.small).color(p.text2).mt(2.0).wrap()),
            Some(
                Button::<S>::new("remote-elsewhere-dismiss", "Dismiss")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(on_dismiss_elsewhere)
                    .build(p, t),
            ),
            p,
        ));
    }
    if snap.unresolved_fork {
        dock = dock.child(control_notice(
            "remote-unresolved-fork",
            true,
            "alert",
            col().child(
                text(format!(
                    "Couldn't confirm the earlier fork. Check the chat list on {label} before creating another. Repeating the same fork can recover it within the safe retry window."
                ))
                .font(t.small)
                .color(p.text)
                .wrap(),
            ),
            Some(
                Button::<S>::new("remote-unresolved-fork-dismiss", format!("I checked {label}"))
                    .size(Size::Small)
                    .on_press(on_dismiss_fork)
                    .build(p, t),
            ),
            p,
        ));
    }
    if let Some(err) = &snap.recovery_error {
        dock = dock.child(control_notice(
            "remote-recovery-error",
            true,
            "alert",
            col().child(text(err.clone()).font(t.small).color(p.text).wrap()),
            Some(
                Button::<S>::new("remote-recovery-retry", "Retry recovery")
                    .size(Size::Small)
                    .on_press(on_retry_recovery)
                    .build(p, t),
            ),
            p,
        ));
    }
    if let Some(unresolved) = &snap.unresolved {
        let mut info = col().child(text(unresolved.message.clone()).font(t.small_strong).color(p.text).wrap());
        if let Some(body) = &unresolved.text {
            info = info.child(text(body.clone()).font(t.small).color(p.text2).mt(2.0).max_lines(3).wrap());
        }
        info = info.child(
            text("Retry uses the original request within its safe delivery window. Nothing is resent automatically.")
                .font(t.small)
                .color(p.text3)
                .mt(4.0)
                .wrap(),
        );
        let actions = row()
            .gap(6.0)
            .child(
                Button::<S>::new("remote-unresolved-dismiss", "Dismiss")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .disabled(unresolved.retrying)
                    .on_press(on_dismiss_unresolved)
                    .build(p, t),
            )
            .child(
                Button::<S>::new("remote-unresolved-retry", "Retry")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .disabled(!unresolved.retry_allowed || unresolved.retrying || snap.retry_refusal.is_some())
                    .on_press(on_retry_unresolved)
                    .build(p, t),
            );
        dock = dock.child(control_notice("remote-unresolved-banner", true, "alert", info, Some(actions), p));
    }
    if unavailable {
        dock = dock.child(remote_host_status_row(&snap.host, snap.reconnecting, on_reconnect, on_manage, p, t)).child(
            text(format!("Showing the last-known transcript. It updates when {label} is back."))
                .key("remote-chat-stale")
                .font(t.small)
                .color(p.text2)
                .px(4.0)
                .wrap(),
        );
    }
    let mut out = col().w_full().child(dock);
    if let Some(comp) = composer_slot {
        out = out.child(comp);
    }
    out
}

/// The line that replaces the composer: the chat's host doesn't take sends from here
/// (`data-remote-send-unsupported`), or a send from an earlier pane is still unconfirmed
/// (`data-remote-send-pending`).
pub fn remote_composer_line(key: &str, line: &str, p: &Pal, t: &Type) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .pt(12.0)
        .pb(16.0)
        .child(text(line.to_owned()).font(t.small).color(p.text2).px(4.0).align(rune::Align::Center).wrap())
}

/// The transcript as the standalone pane draws it (the app draws the shared transcript list).
fn remote_chat_body<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    on_load_older: RemoteChatActionFn<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col().key(REMOTE_CHAT_MESSAGES_KEY).w_full().grow(1.0).min_h(0.0).gap(12.0).px(24.0).py(16.0);
    if snap.transcript.has_older {
        let older_disabled = snap.loading_older || snap.host.availability != HostAvailability::Online;
        body = body.child(
            row().w_full().justify_center().child(
                Button::<S>::new("remote-load-older", "Load older messages")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .disabled(older_disabled)
                    .on_press(on_load_older)
                    .build(p, t),
            ),
        );
    }
    let live = remote_run_transcript(&snap.run, &snap.transcript.messages);
    let has_live = live.streaming_text.as_deref().is_some_and(|s| !s.is_empty())
        || live.streaming_reasoning.is_some()
        || live.timeline.is_some();
    if snap.loading_initial && snap.transcript.messages.is_empty() && !has_live {
        body = body.child(
            col().role("status").label("Loading conversation").child(text("Loading…").font(t.small).color(p.text2)),
        );
    } else if let Some(err) = snap.error.as_ref().filter(|_| snap.transcript.messages.is_empty() && !has_live) {
        body = body.child(
            col()
                .role("alert")
                .gap(4.0)
                .child(text("This chat could not be opened").font(t.small_strong).color(p.text))
                .child(text(err.clone()).font(t.small).color(p.text2).wrap()),
        );
    } else if snap.transcript.messages.is_empty() && live.streaming_text.is_none() && live.agent_activity.is_none() {
        body = body.child(text("No messages yet").font(t.strong).color(p.text));
    } else {
        for msg in &snap.transcript.messages {
            body = body.child(message_row(msg, p, t));
        }
    }
    if let Some(streaming_text) = &live.streaming_text {
        let mut live_col = col().key("remote-streaming-reply").w_full().gap(6.0).px(16.0).py(10.0);
        if let Some(reasoning) = &live.streaming_reasoning {
            live_col = live_col.child(
                col()
                    .radius(RADII.control)
                    .fill(p.well)
                    .px(12.0)
                    .py(8.0)
                    .child(text(reasoning.clone()).font(t.small).color(p.text2).wrap()),
            );
        }
        if !streaming_text.is_empty() {
            live_col = live_col.child(text(streaming_text.clone()).font(t.regular).color(p.text).wrap());
        }
        if let Some(activity) = &live.agent_activity {
            live_col = live_col.child(
                row()
                    .role("status")
                    .items_center()
                    .gap(6.0)
                    .child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 14.0).color(p.text2).a11y_hidden())
                    .child(text(activity.label.clone()).font(t.small).color(p.text2)),
            );
        }
        body = body.child(live_col);
    }
    if let Some(err) = &live.error {
        body = body.child(text(err.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }
    body
}

/// Renders the remote chat view with header, `RemoteHostChip`, status banner, transcript,
/// streaming reply, reconciliation / elsewhere notices, and an optional composer slot.
pub fn remote_chat_view<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    composer_slot: Option<El>,
    handlers: RemoteChatViewHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    remote_chat_view_in_frame(snap, composer_slot, handlers, RemoteChatHeaderFrame::default(), p, t)
}

/// [`remote_chat_view`] with its header drawn as the window's top bar (`frame`).
pub fn remote_chat_view_in_frame<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    composer_slot: Option<El>,
    mut handlers: RemoteChatViewHandlers<S>,
    frame: RemoteChatHeaderFrame,
    p: &Pal,
    t: &Type,
) -> El {
    let header = remote_chat_header::<S>(&snap.title, snap.lineage.as_ref(), None, &snap.host, None, frame, p, t);
    let on_load_older = std::mem::replace(&mut handlers.on_load_older, Box::new(|_, _| {}));
    let body = remote_chat_body(snap, on_load_older, p, t);
    let dock = col().w_full().px(24.0).pb(16.0).child(remote_chat_dock(snap, composer_slot, handlers, p, t));
    col().key(REMOTE_CHAT_VIEW_KEY).w_full().h_full().fill(p.window_base).child(header).child(body).child(dock)
}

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
use aiden_shell::recovery::{RecoveryAction, recovery_card};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use crate::host_recovery::host_recovery_notice;
use crate::sidebar_remote::remote_host_chip;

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

pub use aiden_peer::hosts::remote_composer::{
    REMOTE_INPUT_COMMITTED_NOTICE, remote_composer_send_turn, remote_composer_submit_input, remote_run_input_rejection,
};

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
    /// The column the banners and the composer share with the transcript.
    pub dock: DockColumn,
}

/// The dock's column (`aiden-dock-inset chat-content-column`): its inline padding, and its
/// border-box cap where the chat width has one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockColumn {
    pub gutter: f32,
    pub max_width: Option<f32>,
}

impl Default for DockColumn {
    fn default() -> Self {
        Self { gutter: 24.0, max_width: None }
    }
}

impl DockColumn {
    /// `content` centred on the column.
    pub fn wrap(self, content: El) -> El {
        let column = content.w_full().px(self.gutter);
        col().w_full().items_center().child(match self.max_width {
            Some(max) => column.max_w(max),
            None => column,
        })
    }
}

impl Default for RemoteChatHeaderFrame {
    fn default() -> Self {
        Self { min_h: 0.0, left_pad: 20.0, right_pad: 20.0, window_drag: false, dock: DockColumn::default() }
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
    let title_text = text(title.to_owned()).font(t.strong_plain).color(p.text).truncate().min_w(0.0);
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
                    .on_press(move |s: &mut S, tx: &mut Tx| open(s, &source, tx))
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

/// `ControlNotice`: a [`aiden_ui::components::banner_stack::ComposerBanner`] row with its icon,
/// message and actions. Warning notices use the warning tone (`alert`); info notices neutral (`status`).
fn control_banner(
    key: &str,
    warning: bool,
    role: &'static str,
    body: El,
    actions: Option<El>,
) -> aiden_ui::components::banner_stack::ComposerBanner {
    use aiden_ui::components::banner_stack::{BannerTone, ComposerBanner};
    let (tone, glyph) = if warning {
        (BannerTone::Warning, &aiden_icons::lucide::TRIANGLE_ALERT)
    } else {
        (BannerTone::Neutral, &aiden_icons::lucide::INFO)
    };
    let mut banner = ComposerBanner::new(key).tone(tone).role(role).icon(glyph).body(body);
    if let Some(actions) = actions {
        banner = banner.actions(actions);
    }
    banner
}

/// The transcript column above the composer (`ScrollAreaFooterStack`): priority-ordered
/// `ComposerBannerStack` (`environment` → `status` → `attention`), then `composer_slot` (the
/// composer, the open question's composer, or the line that replaces it).
pub fn remote_chat_dock<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    composer_slot: Option<El>,
    handlers: RemoteChatViewHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    remote_chat_dock_with_cause(snap, None, composer_slot, handlers, p, t)
}

/// [`remote_chat_dock`] with why the host can't be reached
/// ([`crate::host_recovery::host_fault_cause`]).
pub fn remote_chat_dock_with_cause<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    cause: Option<String>,
    composer_slot: Option<El>,
    handlers: RemoteChatViewHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    use aiden_ui::components::banner_stack::{BannerGroup, BannerSlot, BannerStack};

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
    let open_question =
        snap.can_answer_question && snap.question_refusal.is_none() && run_id.is_some() && !questions.is_empty();

    let mut stack = BannerStack::new("remote-chat-dock");

    // Environment group (top): host recovery notice.
    let has_transcript = snap.transcript.revision.is_some() || !snap.transcript.messages.is_empty();
    if let Some(notice) = host_recovery_notice(&snap.host, cause, has_transcript, snap.reconnecting) {
        let host_id = snap.host.id.clone();
        stack = stack.slot(
            BannerSlot::custom(
                "remote-host-recovery",
                BannerGroup::Environment,
                recovery_card::<S>(
                    &notice,
                    move |s, action, tx| match action {
                        RecoveryAction::Reconnect | RecoveryAction::Retry => on_reconnect(s, &host_id, tx),
                        _ => on_manage(s, tx),
                    },
                    p,
                    t,
                ),
            )
            .keep_during_exclusive_prompt(),
        );
    }

    // Status group (middle): elsewhere, unresolved fork, recovery error, unresolved send.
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
        stack = stack.slot(BannerSlot::banner(
            BannerGroup::Status,
            control_banner(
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
            ),
        ));
    }
    if snap.unresolved_fork {
        stack = stack.slot(BannerSlot::banner(
            BannerGroup::Status,
            control_banner(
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
            ),
        ));
    }
    if let Some(err) = &snap.recovery_error {
        stack = stack.slot(BannerSlot::banner(
            BannerGroup::Status,
            control_banner(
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
            ),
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
        stack = stack.slot(BannerSlot::banner(
            BannerGroup::Status,
            control_banner("remote-unresolved-banner", true, "alert", info, Some(actions)),
        ));
    }

    // Attention group (bottom, closest to composer): active approvals and queued questions.
    let approve_rc = std::rc::Rc::new(on_approve);
    for (idx, approval) in approvals.iter().enumerate() {
        let card = if idx == 0 && snap.can_respond_approval {
            let disabled = snap.approval_refusal.is_some()
                || run_id.is_none()
                || snap.deciding_approval_id.as_deref() == Some(approval.approval_id.as_str());
            interactive_approval_card(approval, approvals.len(), disabled, std::rc::Rc::clone(&approve_rc), p, t)
        } else {
            let reason = if snap.can_respond_approval {
                "Answer the approval above first.".to_owned()
            } else {
                format!("Approve or deny it on {label}.")
            };
            read_only_approval_card(approval, &reason, p, t)
        };
        stack = stack.slot(BannerSlot::custom(format!("remote-approval-{idx}"), BannerGroup::Attention, card));
    }
    for (idx, question) in questions.iter().enumerate() {
        if idx == 0 && open_question {
            if composer_slot.is_none() {
                stack = stack.slot(BannerSlot::custom(
                    format!("remote-question-{idx}"),
                    BannerGroup::Attention,
                    interactive_question_card::<S>(question, p, t),
                ));
            }
            continue;
        }
        let reason = if snap.can_answer_question {
            snap.question_refusal.clone().unwrap_or_else(|| "Answer the question above first.".to_owned())
        } else {
            format!("Answer it on {label}.")
        };
        stack = stack.slot(BannerSlot::custom(
            format!("remote-question-{idx}"),
            BannerGroup::Attention,
            read_only_question_card(question, &reason, p, t),
        ));
    }

    let mut out = col().w_full();
    if let Some(dock) = stack.build(p, t) {
        out = out.child(dock);
    }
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

/// "Load older messages" above the first message, while the host has older ones.
pub fn remote_load_older<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    on_load_older: RemoteChatActionFn<S>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let disabled = snap.loading_older || snap.host.availability != HostAvailability::Online;
    let button = || {
        Button::<S>::new("remote-load-older", "Load older messages")
            .variant(Variant::Muted)
            .size(Size::Small)
            .disabled(disabled)
            .on_press(on_load_older)
            .build(p, t)
    };
    snap.transcript.has_older.then(|| row().key("remote-load-older-row").w_full().justify_center().child(button()))
}

/// The transcript as the standalone pane draws it (the app draws the shared transcript list).
fn remote_chat_body<S: 'static>(
    snap: &RemoteChatViewSnapshot,
    on_load_older: RemoteChatActionFn<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col().key(REMOTE_CHAT_MESSAGES_KEY).w_full().grow(1.0).min_h(0.0).gap(12.0).px(24.0).py(16.0);
    if let Some(older) = remote_load_older(snap, on_load_older, p, t) {
        body = body.child(older);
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
    let dock = frame.dock.wrap(col().pb(16.0).child(remote_chat_dock(snap, composer_slot, handlers, p, t)));
    col().key(REMOTE_CHAT_VIEW_KEY).w_full().h_full().fill(p.window_base).child(header).child(body).child(dock)
}

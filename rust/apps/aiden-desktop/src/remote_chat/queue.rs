//! Follow-ups that wait on this computer for a chat on another one (`remote-chat-view.tsx`'s
//! `useChatMessageQueue`). The rows live in the same per-chat registry as a local chat's
//! ([`crate::turns::queue`]), keyed by computer and chat, so they stay when the window shows
//! another page: a queue goes away only once it is empty and not paused, or with its chat or its
//! computer (`chatMessageQueue`'s registry).

use aiden_composer_core::queue::{
    QueuedChatMessage, RunInputAdmission, RunInputRejectionReason, SteerQueuedOutcome, begin_steer_queued,
    committed_run_input_notice, steer_rejection_message,
};
use aiden_feature_composer::SubmittedDraft;
use aiden_peer::hosts::host_chat_adapter::{
    ChatRunInputAdmissionResult, ChatRunInputMode, HostAvailability, HostChatAdapter as _, HostChatCapability,
};
use aiden_peer::hosts::remote_stream_translator::RemoteRunStatus;
use aiden_ui::toast::ToastKind;

use super::{
    background, chat_key, current_lineage, feed_row, fence_holds, holds_send, open_binding, refresh, send_turn,
};
use crate::app::App;
use crate::peers::{PeerRoute, active_peer_route};
use crate::turns::queue;

/// The registry key of the remote chat the window shows (`turnKey`).
fn open_key(app: &App) -> Option<String> {
    match active_peer_route(app)? {
        PeerRoute::Chat { host_id, chat_id } => Some(chat_key(&host_id, &chat_id)),
        _ => None,
    }
}

/// The queue the composer shows and edits: the open remote chat's, else this computer's chat.
pub fn composer_queue_id(app: &App) -> String {
    open_key(app).unwrap_or_else(|| app.composer_chat_id())
}

/// Queues a follow-up for the open remote chat, within the queue's limits.
pub(super) fn add(app: &mut App, key: &str, draft: &SubmittedDraft) -> Result<(), String> {
    let row = QueuedChatMessage {
        attachments: draft.attachments.clone(),
        skill_invocation: draft.skill.as_ref().map(|skill| skill.invocation.to_value()),
        ..QueuedChatMessage::text(app.env.ids.uuid(), draft.text.clone())
    };
    queue::queue_row(app, key, row).map_err(|error| error.to_string())
}

/// Sends the next queued follow-up once the host's run has settled (`useChatMessageQueue`'s
/// `enabled`). Returns whether the queue moved.
pub(super) fn drain(app: &mut App) -> bool {
    let Some((host_id, chat_id, adapter, session, ctrl)) = open_binding(app) else { return false };
    let key = chat_key(&host_id, &chat_id);
    if queue::queued_count(app, &key) == 0 || queue::paused(app, &key) {
        return false;
    }
    let live = session.get_snapshot();
    let control = ctrl.get_snapshot();
    let row = feed_row(app, &host_id, &chat_id);
    let enabled = !fence_holds(app, &key, &live.run, row.as_ref())
        && adapter.status().availability == HostAvailability::Online
        && !(live.run.run_id.is_some() && !live.run.ended)
        && !control.sending
        && !app.peers.remote_ui.requests.sending.contains(&key)
        && !control.recovering
        && control.unresolved.is_none()
        && ctrl.refusal(HostChatCapability::Send).is_none()
        && !holds_send(current_lineage(app, &key, row.as_ref()).as_ref());
    if !enabled {
        return false;
    }
    let Some(next) = queue::claim(app, &key) else { return false };
    let (row_key, row_id) = (key.clone(), next.id.clone());
    let sent = queue::queued_skill(&next).and_then(|skill| {
        send_turn(app, &next.text, &next.attachments, skill, move |app, _tx, result| {
            background::settle_row(app, &row_key, &row_id, result);
        })
    });
    if sent.is_err() {
        background::settle_row(app, &key, &next.id, sent);
    }
    true
}

/// Steers a queued follow-up into the host's running turn (`steerQueued`). `false` when the window
/// shows no remote chat.
pub fn steer_queued(app: &mut App, id: &str) -> bool {
    let Some(key) = open_key(app) else { return false };
    let running = open_binding(app).and_then(|(host_id, _, _, session, ctrl)| {
        let run = session.get_snapshot().run;
        let run_id = run.run_id.filter(|_| !run.ended && run.status == RemoteRunStatus::Running)?;
        Some((host_id, run_id, ctrl))
    });
    let Some((host_id, run_id, ctrl)) = running else {
        app.toast_error_now("The current response has ended. The message stays queued.", None);
        return true;
    };
    let label = app.peers.live_host(&host_id).label;
    let Some(claimed) = begin_steer_queued(app.queue.queue(&key), id) else { return true };
    queue::changed(app, &key);
    let text = claimed.text.clone();
    let admit = async move {
        let receipt = ctrl.submit_input(run_id, ChatRunInputMode::Steer, text, None).await;
        receipt.map(|receipt| admission(&receipt)).map_err(drop)
    };
    background::steer_row(app, key, label, claimed, admit);
    refresh(app);
    true
}

/// Says what became of a steered row (`steerQueued`'s toasts).
pub(super) fn report_steer(app: &mut App, label: &str, outcome: SteerQueuedOutcome<()>) {
    match outcome {
        SteerQueuedOutcome::Admitted => {
            app.toast_now(ToastKind::Info, "Guidance sent. Aiden will read it at the next step.", None);
        }
        SteerQueuedOutcome::Committed(reason) => {
            app.toast_now(ToastKind::Info, committed_run_input_notice(reason), None);
        }
        SteerQueuedOutcome::Rejected(reason) => {
            app.toast_error_now(&format!("{} The message stays queued.", steer_rejection_message(reason)), None);
        }
        SteerQueuedOutcome::Unknown(()) => {
            let message = format!(
                "{label} didn't confirm the guidance. The queue is paused; check the conversation before resuming."
            );
            app.toast_error_now(&message, None);
        }
        SteerQueuedOutcome::Unavailable => {}
    }
}

/// The host's receipt as the queue reads it.
fn admission(receipt: &ChatRunInputAdmissionResult) -> RunInputAdmission {
    RunInputAdmission {
        admitted: receipt.admitted,
        queue: receipt.queue.clone(),
        reason: receipt.reason.as_deref().and_then(|reason| match reason {
            "run_not_active" => Some(RunInputRejectionReason::RunNotActive),
            "cancelled" => Some(RunInputRejectionReason::Cancelled),
            "capacity" => Some(RunInputRejectionReason::Capacity),
            "invalid" => Some(RunInputRejectionReason::Invalid),
            _ => None,
        }),
        committed: receipt.committed,
        message_id: receipt.message_id.clone(),
        extra: Default::default(),
    }
}

/// A computer was forgotten: its chats can no longer be reached, so nothing waits for them.
pub fn forget_host(app: &mut App, host_id: &str) {
    let prefix = chat_key(host_id, "");
    queue::forget_chats_starting(app, &prefix);
    background::forget_drafts(app, &prefix);
}

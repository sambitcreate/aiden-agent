//! Sending, queueing, steering and stopping on a remote chat (`remoteComposerActions`).

use std::sync::Arc;

use aiden_feature_composer::{SendMode, SubmittedDraft};
use aiden_feature_peers::remote_chat_view::{remote_composer_send_turn, remote_composer_submit_input};
use aiden_peer::hosts::host_chat_adapter::{ChatRunInputMode, HostChatControlError, is_outcome_unknown};
use aiden_slash::catalog::SkillInvocationV1;
use aiden_ui::toast::ToastKind;
use rune::Tx;

use super::{active, background, chat_key, open_binding, queue, refresh};
use crate::app::App;

/// The composer's Send / Queue / Steer on a remote chat. `None` when the window shows no remote
/// chat; `Some(None)` while the host has not answered ([`background::settle_composer`] follows).
pub fn send(app: &mut App, draft: &SubmittedDraft, mode: SendMode) -> Option<Option<Result<(), String>>> {
    let (host_id, chat_id, _, session, ctrl) = open_binding(app)?;
    let key = chat_key(&host_id, &chat_id);
    let label = app.peers.live_host(&host_id).label;
    let live = session.get_snapshot();
    let run_id = live.run.run_id.clone().filter(|_| !live.run.ended);
    let result = match mode {
        SendMode::Steer => {
            let text = draft.text.clone();
            let extra = !draft.attachments.is_empty() || draft.skill.is_some();
            let request = async move {
                remote_composer_submit_input(
                    Some(&ctrl),
                    run_id.as_deref(),
                    &label,
                    ChatRunInputMode::Steer,
                    &text,
                    extra,
                )
                .await
            };
            background::run(app, request, move |app, tx, outcome| {
                if let Ok(Some(notice)) = &outcome {
                    app.toast_now(ToastKind::Info, notice, None);
                }
                background::settle_composer(app, tx, &key, outcome.map(drop));
            });
            None
        }
        // Queued follow-ups wait on this computer and go to the host one at a time.
        SendMode::Queue
            if run_id.is_some()
                || ctrl.get_snapshot().sending
                || app.peers.remote_ui.requests.sending.contains(&key)
                || crate::turns::queue::paused(app, &key) =>
        {
            Some(queue::add(app, &key, draft))
        }
        SendMode::Send | SendMode::Queue => {
            // A new turn with an empty queue resumes it.
            if crate::turns::queue::queued_count(app, &key) == 0 && crate::turns::queue::paused(app, &key) {
                crate::turns::queue::resume(app, &key);
            }
            let skill = draft.skill.as_ref().map(|skill| skill.invocation.clone());
            let sent = send_turn(app, &draft.text, &draft.attachments, skill, move |app, tx, result| {
                background::settle_composer(app, tx, &key, result);
            });
            sent.err().map(Err)
        }
    };
    refresh(app);
    Some(result)
}

/// A typed send, a queued one and Try again: a fenced new turn on the host. `Err` when nothing was
/// sent; otherwise `then` gets the host's answer.
pub(super) fn send_turn(
    app: &mut App,
    text: &str,
    attachments: &[aiden_protocol::Attachment],
    skill: Option<SkillInvocationV1>,
    then: impl FnOnce(&mut App, &mut Tx, Result<(), String>) + Send + 'static,
) -> Result<(), String> {
    let Some((host_id, chat_id, _, _, ctrl)) = open_binding(app) else {
        return Err("That computer isn't connected.".to_owned());
    };
    let label = app.peers.live_host(&host_id).label;
    let key = chat_key(&host_id, &chat_id);
    let extras = app.peers.remote_ui.selection.as_ref().map(|s| s.extras.clone()).unwrap_or_default();
    let uploads = aiden_peer::hosts::remote_attachments::remote_attachment_uploads(attachments).map_err(|e| e.0)?;
    if !app.peers.remote_ui.requests.sending.insert(key.clone()) {
        return Err("A message is already being sent.".to_owned());
    }
    let text = text.to_owned();
    let fences = Arc::clone(&app.peers.queue_fences);
    let clock = Arc::clone(&app.env.clock);
    let fence_key = key.clone();
    let request = async move {
        fences
            .send_fenced_turn(
                Some(&fence_key),
                || async {
                    remote_composer_send_turn(Some(&ctrl), &label, &text, uploads, skill, extras)
                        .await
                        .map(|receipt| receipt.map(|r| r.stream_id))
                },
                move || clock.now_ms(),
            )
            .await
    };
    background::run(app, request, move |app, tx, result| {
        app.peers.remote_ui.requests.sending.remove(&key);
        then(app, tx, result);
    });
    Ok(())
}

/// Stop: ends this response only; queued follow-ups stay, paused. `false` on a local chat.
pub fn stop(app: &mut App) -> bool {
    if !active(app) {
        return false;
    }
    let key = queue::composer_queue_id(app);
    crate::turns::queue::pause(app, &key);
    let Some((live_host, _, _, session, ctrl)) = open_binding(app) else { return true };
    let live = session.get_snapshot();
    let Some(run_id) = live.run.run_id.clone().filter(|_| !live.run.ended) else { return true };
    let key = chat_key(&live_host, &live.chat_id);
    background::run(app, async move { ctrl.cancel(run_id).await }, move |app, _tx, result| {
        if let Err(error) = result {
            report_control_error(app, &key, &error, "Aiden could not stop that run.");
        }
    });
    true
}

/// `reportControlError`: a toast, unless the reconciliation banner already explains it.
pub(super) fn report_control_error(app: &mut App, key: &str, error: &HostChatControlError, fallback: &str) {
    // `key` is the chat that was asked: the window can show another one by now.
    let explained = open_binding(app).is_some_and(|(host_id, chat_id, _, _, ctrl)| {
        chat_key(&host_id, &chat_id) == key && ctrl.get_snapshot().unresolved.is_some()
    });
    if is_outcome_unknown(error) && explained {
        return;
    }
    let message = if error.message.is_empty() { fallback.to_owned() } else { error.message.clone() };
    app.toast_error_now(&message, None);
}

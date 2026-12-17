//! `remoteComposerActions` (`renderer/main/remote-chat-view.tsx:110-178`): what a remote host's
//! answer does to the composer's draft. Text comes back only when the host certainly did not save it.

use aiden_slash::catalog::SkillInvocationV1;

use super::chat_session_control::{ChatSendExtras, ChatSessionControl};
use super::host_chat_adapter::{ChatRunInputMode, HostChatAttachmentUpload, HostChatTurnReceipt, is_outcome_unknown};
use super::remote_turn_selection::RemoteTurnExtras;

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
    control: Option<&ChatSessionControl>,
    host_label: &str,
    text: &str,
    uploads: Vec<HostChatAttachmentUpload>,
    skill: Option<SkillInvocationV1>,
    turn_selection: RemoteTurnExtras,
) -> Result<Option<HostChatTurnReceipt>, String> {
    let Some(control) = control else { return Err(format!("Connecting to {host_label}…")) };
    let extras = ChatSendExtras {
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
    control: Option<&ChatSessionControl>,
    run_id: Option<&str>,
    host_label: &str,
    mode: ChatRunInputMode,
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

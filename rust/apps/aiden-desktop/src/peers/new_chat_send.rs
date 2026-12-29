//! The composer's send on a new chat for another computer, and on a remote chat whose view is not
//! up yet. The request runs in the background: the draft waits for the other computer's answer.

use aiden_feature_peers::remote_new_chat_view::{SCRATCH_PROJECT, remote_new_chat_send_blocked_reason};
use aiden_peer::hosts::chat_session_control::ChatSendExtras;
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, is_outcome_unknown};
use aiden_peer::hosts::host_resources::{HostNewChatInput, HostWorkspaceCreate};
use aiden_peer::hosts::new_chat_targets::RemoteProjectChoice;
use aiden_peer::hosts::remote_attachments::prepare_remote_attachment_uploads;

use super::{PeerRoute, active_peer_route};
use crate::app::App;
use crate::remote_chat::background;

/// NOTE O-peers7: `prepareRemoteAttachmentUploads`'s image decoder: PNG is decoded and re-encoded
/// at the smaller scales; a JPEG target is not offered (this build encodes PNG only), so an
/// oversized photo the PNG steps cannot fit is refused with TS's own "too large" message.
struct PngDecoded(image::DynamicImage);

impl aiden_peer::hosts::remote_attachments::DecodedImage for PngDecoded {
    fn width(&self) -> u32 {
        self.0.width()
    }
    fn height(&self) -> u32 {
        self.0.height()
    }
    fn encode(&mut self, width: u32, height: u32, mime_type: &str) -> Option<Vec<u8>> {
        if mime_type != "image/png" {
            return None;
        }
        let scaled = if (width, height) == (self.0.width(), self.0.height()) {
            self.0.clone()
        } else {
            self.0.resize_exact(width, height, image::imageops::FilterType::Triangle)
        };
        let mut out = std::io::Cursor::new(Vec::new());
        scaled.write_to(&mut out, image::ImageFormat::Png).ok()?;
        Some(out.into_inner())
    }
}

fn decode_remote_image(
    bytes: &[u8],
    mime: &str,
) -> Option<Box<dyn aiden_peer::hosts::remote_attachments::DecodedImage>> {
    (mime == "image/png")
        .then(|| image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok())
        .flatten()
        .map(|img| Box::new(PngDecoded(img)) as Box<dyn aiden_peer::hosts::remote_attachments::DecodedImage>)
}

/// `RemoteNewChatView`'s `send`: makes the scratch project when that is the pick, starts the chat
/// and opens it. `Err` when nothing was asked.
pub(super) fn send_new(
    app: &mut App,
    host_id: &str,
    text: &str,
    attachments: &[aiden_protocol::Attachment],
) -> Result<(), String> {
    if app.peers.active_new_chat_control.as_ref().is_none_or(|(adapter, _)| adapter.host_id() != host_id) {
        app.peers.open_remote_new_chat(host_id);
    }
    let Some((adapter, ctrl)) = app.peers.active_new_chat_control.clone() else {
        return Err("This computer is no longer paired.".to_owned());
    };
    let Some(view) = app.peers.new_chat_view_snapshot() else {
        return Err("This computer is no longer paired.".to_owned());
    };
    // The composer cannot send while `sendBlockedReason` names a reason (remote-new-chat-view.tsx:88-101).
    if let Some(reason) = remote_new_chat_send_blocked_reason(&view) {
        return Err(reason);
    }
    let (text, attachments) = (text.to_owned(), attachments.to_vec());
    let (model, mut project) = (view.model.clone(), view.project);
    let request = async move {
        // Before any project is made.
        let uploads = match prepare_remote_attachment_uploads(&attachments, decode_remote_image) {
            Ok(uploads) => uploads,
            Err(error) => return (None, Err(error.0)),
        };
        let mut scratch = None;
        if project == SCRATCH_PROJECT {
            match ctrl.create_workspace(HostWorkspaceCreate::Scratch).await {
                Ok(created) => {
                    project = created.id.clone();
                    scratch = Some(RemoteProjectChoice { id: created.id, name: created.name, detail: None });
                }
                Err(error) => return (None, Err(error.message)),
            }
        }
        adapter.ready().await;
        let started = ctrl.start(HostNewChatInput { workspace_id: project, model }, text, &uploads).await;
        let started = match started {
            Ok(started) => Ok(Some(started.chat_id)),
            // The unresolved banner holds the message and offers Retry.
            Err(error) if is_outcome_unknown(&error) && ctrl.get_snapshot().unresolved.is_some() => Ok(None),
            Err(error) => Err(error.message),
        };
        (scratch, started)
    };
    let (host_id, owner) = (host_id.to_owned(), background::draft_owner(app));
    background::run(app, request, move |app, tx, (scratch, started)| {
        if let Some(scratch) = scratch {
            adopt_scratch(app, &host_id, scratch);
        }
        match started {
            Ok(chat_id) => {
                background::settle_composer(app, tx, &owner, Ok(()));
                if let Some(chat_id) = chat_id {
                    open_started(app, &host_id, &chat_id);
                }
            }
            Err(error) => background::settle_composer(app, tx, &owner, Err(error)),
        }
    });
    Ok(())
}

/// Once created, the scratch project is the selection, so a retry never makes another.
fn adopt_scratch(app: &mut App, host_id: &str, created: RemoteProjectChoice) {
    let Some(new_chat) = app.peers.active_new_chat.as_mut().filter(|nc| nc.host.host.id == host_id) else { return };
    new_chat.project = created.id.clone();
    app.peers.new_chat_created.retain(|p| p.id != created.id);
    app.peers.new_chat_created.insert(0, created);
}

/// Opens the chat that just started, unless the person left the new-chat page meanwhile.
fn open_started(app: &mut App, host_id: &str, chat_id: &str) {
    if matches!(active_peer_route(app), Some(PeerRoute::NewChat { host_id: open }) if open == host_id) {
        crate::remote_chat::hold::open(app, host_id, chat_id, None);
    }
}

/// Retry in the unresolved banner of a new chat (`retry` in remote-new-chat-view.tsx).
pub(super) fn retry(app: &mut App) {
    let Some((adapter, ctrl)) = app.peers.active_new_chat_control.clone() else { return };
    let host_id = adapter.host_id().to_owned();
    background::run(app, async move { ctrl.retry_unresolved().await }, move |app, _tx, result| match result {
        Ok(chat_id) => open_started(app, &host_id, &chat_id),
        Err(error) => {
            let message =
                if error.message.is_empty() { "That message could not be sent." } else { error.message.as_str() };
            app.toast_error_now(message, None);
        }
    });
}

/// A send on a remote chat whose session is not up yet: opens the session and sends through it.
pub(super) fn send_reopened(app: &mut App, host_id: &str, chat_id: &str, text: &str) -> Result<(), String> {
    let open =
        app.peers.active_session.as_ref().is_some_and(|(adapter, session, _)| {
            adapter.host_id() == host_id && session.get_snapshot().chat_id == chat_id
        });
    if !open {
        app.peers.open_remote_chat(host_id, chat_id);
    }
    let Some((_, _, ctrl)) = app.peers.active_session.clone() else {
        return Err("That computer isn't connected.".to_owned());
    };
    let (text, owner) = (text.to_owned(), background::draft_owner(app));
    let request = async move { ctrl.send(text, ChatSendExtras::default()).await };
    background::run(app, request, move |app, tx, result| {
        let sent = match result {
            Err(error) if !is_outcome_unknown(&error) => Err(error.message),
            _ => Ok(()),
        };
        background::settle_composer(app, tx, &owner, sent);
    });
    Ok(())
}

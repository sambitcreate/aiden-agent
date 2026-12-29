//! The pictures and visuals a turn showed, on their way into its saved reply (`persistAssistant`'s
//! `attachments`, `uiVisuals` and `htmlArtifacts`). The window's turns and a paired phone's both
//! save theirs here: whatever a turn staged and no reply took over blocks the chat's next message.

use std::sync::Arc;

use aiden_chat_orchestration::{PostTurnSettlementQueue, PostTurnSettlementTaskOptions};
use aiden_chats::display_image_store::DisplayImageArtifactStore;
use aiden_chats::generative_ui_store::GenerativeUiArtifactStore;
use aiden_genui_core::snapshot_core::SnapshotAttachment;
use aiden_json::{Object, Value};

use super::extensions::{DesktopExtensions, PendingHtmlVisual, PendingImage, PendingUiVisual};
use super::post_turn::{DISPLAY_IMAGE_CLEANUP_LABEL, HTML_ARTIFACT_COMMIT_LABEL};
use crate::app::UiSender;
use crate::remote_api::DesktopRemoteDeps;

/// The images a turn showed, as a picture of one of its native visuals may draw them.
pub(crate) fn snapshot_images(images: &[PendingImage]) -> Vec<SnapshotAttachment> {
    let attachments = images.iter().map(|image| &image.artifact.attachment);
    attachments
        .map(|attachment| SnapshotAttachment {
            id: attachment.id.clone(),
            name: attachment.name.clone(),
            mime_type: attachment.mime_type.clone(),
            kind: "image".to_owned(),
            size: attachment.size,
            data: Some(attachment.data.clone()),
        })
        .collect()
}

/// Everything one turn presented.
#[derive(Debug, Default)]
pub(crate) struct TurnVisuals {
    pub images: Vec<PendingImage>,
    pub ui: Vec<PendingUiVisual>,
    pub html: Vec<PendingHtmlVisual>,
}

impl TurnVisuals {
    /// Takes what `chat_id`'s run presented; the next run starts with none.
    pub fn take(extensions: &DesktopExtensions, chat_id: &str) -> Self {
        Self {
            images: extensions.take_pending_images(chat_id),
            ui: extensions.take_pending_ui_visuals(chat_id),
            html: extensions.take_pending_html_visuals(chat_id),
        }
    }

    /// The turn showed nothing, so it leaves no reply on their account.
    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.ui.is_empty() && self.html.is_empty()
    }

    /// Puts the visuals into the reply, each at the call that made it: `public_tool_call_ids` maps
    /// a call's raw id to the renderer-safe `call-N` id of the run's timeline.
    pub fn attach(&self, message: &mut Value, public_tool_call_ids: Option<&Value>) {
        let ids = public_tool_call_ids.and_then(Value::as_object);
        let public_id = |raw: &str| ids.and_then(|ids| ids.get(raw)).and_then(Value::as_str);
        let Some(message) = message.as_object_mut() else { return };
        if !self.images.is_empty() {
            let attachments = self.images.iter().map(|image| image.artifact.attachment.to_value()).collect();
            message.insert("attachments", Value::Array(attachments));
            // `imageAttachmentPlacements`.
            let presented: Vec<aiden_chats::PresentedImage> = self
                .images
                .iter()
                .map(|image| aiden_chats::PresentedImage {
                    attachment_id: image.artifact.attachment.id.clone(),
                    tool: image.tool.clone(),
                    tool_call_id: image.tool_call_id.clone(),
                })
                .collect();
            if let Some(placements) = ids.and_then(|ids| aiden_chats::present_image_placements(&presented, ids)) {
                message.insert("imagePlacements", Value::Array(placements));
            }
        }
        if !self.ui.is_empty() {
            let visuals = self.ui.iter().map(|item| {
                let mut visual = item.visual.clone();
                if let Some(id) = public_id(&item.tool_call_id) {
                    visual.tool_call_id = Some(id.to_owned());
                } else if visual.tool_call_id.is_none() {
                    visual.tool_call_id = Some(item.tool_call_id.clone());
                }
                visual.to_aiden_value()
            });
            message.insert("uiVisuals", Value::Array(visuals.collect()));
        }
        if !self.html.is_empty() {
            let artifacts = self.html.iter().map(|item| item.artifact.to_value()).collect();
            let placements = self.html.iter().map(|item| {
                let call = public_id(&item.tool_call_id).unwrap_or(&item.tool_call_id);
                let mut placement = Object::new();
                placement.insert("mediaId", item.artifact.media_id.as_str().into());
                placement.insert("toolCallId", call.into());
                if item.layout == "wide" {
                    placement.insert("layout", "wide".into());
                }
                Value::Object(placement)
            });
            message.insert("htmlArtifacts", Value::Array(artifacts));
            message.insert("htmlArtifactPlacements", Value::Array(placements.collect()));
        }
    }

    /// `visualSnapshots.enqueue`: phones get an image of each visual, drawn offscreen after the
    /// reply is saved (turns/visual_snapshots.rs), with the reply's own images for `<Image>`.
    pub fn enqueue_snapshots(&self, extensions: &DesktopExtensions, chat_id: &str, message_id: &str) {
        extensions.enqueue_visual_snapshots(chat_id, message_id, &self.ui, &self.html, &snapshot_images(&self.images));
    }

    /// A paired device's reply was saved: its snapshots are drawn and its staged copies go.
    pub fn settle_remote(&self, deps: &DesktopRemoteDeps, chat_id: &str, message_id: &str) {
        let window = &deps.window_extensions;
        self.enqueue_snapshots(window, chat_id, message_id);
        let (queue, images) = (&deps.post_turn_settlement, &deps.display_image_artifacts);
        self.settle_staged(queue, images, window.generative_ui_artifacts(), &deps.ui, chat_id);
    }

    /// The saved reply holds the visuals now, so their staged copies go: images are removed and
    /// HTML is committed, in the chat's post-turn queue. The window waits for these tasks
    /// ([`super::recovery::image_recovery_state`]), so a small task behind them wakes it once they
    /// settled, also when one was given up on.
    pub fn settle_staged(
        &self,
        queue: &Arc<PostTurnSettlementQueue>,
        images: &Arc<DisplayImageArtifactStore>,
        html: &Arc<GenerativeUiArtifactStore>,
        window: &UiSender,
        chat_id: &str,
    ) {
        let opts = PostTurnSettlementTaskOptions::default();
        if !self.images.is_empty() {
            let (store, chat) = (Arc::clone(images), chat_id.to_owned());
            let ids: Vec<String> = self.images.iter().map(|image| image.artifact.attachment.id.clone()).collect();
            let remove = move || store.remove(&chat, &ids).map_err(|error| error.to_string());
            queue.enqueue_sync(chat_id, DISPLAY_IMAGE_CLEANUP_LABEL, remove, opts);
        }
        if !self.html.is_empty() {
            let (store, chat) = (Arc::clone(html), chat_id.to_owned());
            let ids: Vec<String> = self.html.iter().map(|item| item.artifact.media_id.clone()).collect();
            let commit = move || {
                let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                store.commit(&chat, &ids).map_err(|error| error.to_string())
            };
            queue.enqueue_sync(chat_id, HTML_ARTIFACT_COMMIT_LABEL, commit, opts);
        }
        if !self.images.is_empty() || !self.html.is_empty() {
            let window = window.clone();
            let wake = move || {
                window.wake();
                Ok(())
            };
            queue.enqueue_sync(chat_id, "wake-window", wake, opts);
        }
    }
}

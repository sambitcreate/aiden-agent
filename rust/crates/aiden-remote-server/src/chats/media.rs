//! What a turn or a message can carry beyond text on a phone: the visuals and browser recordings
//! its chat names, and the spending refusal a send is checked against.

use std::sync::Arc;

use aiden_json::Value;
use aiden_remote_host::operations::ActionError;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;

use super::{ChatService, endpoint_unavailable};

/// `spendingRefusal({ id, botId })`: the refusal text while the chat or its Bot is over its limit.
pub type SpendingRefusal =
    Arc<dyn Fn(String, Option<String>) -> BoxFut<'static, HostResult<Option<String>>> + Send + Sync>;

/// `options.visualViewer`.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "one closure per TS option")]
pub struct ChatVisualViewer {
    /// `htmlFor(chatId, mediaId)`: the artifact's saved markup.
    pub html_for: Arc<dyn Fn(String, String) -> BoxFut<'static, HostResult<Option<String>>> + Send + Sync>,
    /// `render(source, appearance)`.
    pub render: crate::workspace_artifacts::WorkspaceArtifactRenderFn,
}

/// `options.browserRecordings`.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "one closure per TS option")]
pub struct ChatBrowserRecordings {
    /// `read(recordingId)`: its MIME type and bytes, or `None` once it is gone.
    pub read: Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Option<(String, Vec<u8>)>>> + Send + Sync>,
    /// `namedByLiveRun(chatId, recordingId)`: a run of this chat that is still going showed it.
    pub named_by_live_run: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
}

impl ChatService {
    /// Wires `spendingRefusal`.
    #[must_use]
    pub fn with_spending_refusal(mut self, refusal: SpendingRefusal) -> Self {
        self.spending_refusal = Some(refusal);
        self
    }

    /// Wires the phone's visual viewer (`chat-visual-viewer-v1`).
    #[must_use]
    pub fn with_visual_viewer(mut self, viewer: ChatVisualViewer) -> Self {
        self.visual_viewer = Some(viewer);
        self
    }

    /// Wires the in-app browser's recordings (revision 46).
    #[must_use]
    pub fn with_browser_recordings(mut self, recordings: ChatBrowserRecordings) -> Self {
        self.browser_recordings = Some(recordings);
        self
    }

    /// `supportsVisualViewer`.
    pub fn supports_visual_viewer(&self) -> bool {
        self.visual_viewer.is_some()
    }

    /// `supportsBrowserRecordings`.
    pub fn supports_browser_recordings(&self) -> bool {
        self.browser_recordings.is_some()
    }

    /// `refuseIfOverSpendingLimit(chat)`: nothing ran, so the same key runs once more is allowed.
    pub(super) async fn refuse_if_over_spending_limit(
        &self,
        chat_id: &str,
        bot_id: Option<&str>,
    ) -> Result<(), ActionError> {
        let Some(refusal) = &self.spending_refusal else { return Ok(()) };
        let line = refusal(chat_id.to_owned(), bot_id.map(str::to_owned)).await.map_err(ActionError::Failed)?;
        match line.filter(|line| !line.is_empty()) {
            None => Ok(()),
            Some(line) => Err(ActionError::NotExecuted(HostError::service(ErrorCode::OperationStale, line, 409))),
        }
    }

    /// `visualDocument(chatId, visualId, appearance)`: the phone viewer document for one visual a
    /// message projects, with the same images the desktop draws it with.
    pub async fn visual_document(
        &self,
        chat_id: &str,
        visual_id: &str,
        appearance: crate::workspace_artifacts::VisualViewerAppearance,
    ) -> HostResult<String> {
        use crate::workspace_artifacts::VisualViewerSource;
        use aiden_remote_host::chats::{MessageVisual, message_visual, message_visual_images};
        let Some(viewer) = &self.visual_viewer else { return Err(endpoint_unavailable()) };
        let named = (1..=256).contains(&visual_id.len())
            && visual_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
        if !named {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The visual identifier is invalid.", 400));
        }
        let chat = self.chat(chat_id)?;
        let unavailable = || HostError::service(ErrorCode::NotFound, "This visual is unavailable.", 404);
        let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let found = messages
            .iter()
            .filter_map(Value::as_object)
            .find_map(|message| message_visual(message, visual_id).map(|visual| (message, visual)));
        let Some((message, visual)) = found else { return Err(unavailable()) };
        let source = match visual {
            MessageVisual::Html { title, layout } => {
                let html = (viewer.html_for)(chat_id.to_owned(), visual_id.to_owned()).await?;
                let html = html.filter(|html| !html.is_empty()).ok_or_else(unavailable)?;
                VisualViewerSource::Html { title, html, layout }
            }
            MessageVisual::Ui { title, layout, visual } => {
                let stored = aiden_chats::message_fields::safe_stored_attachments(message.get("attachments"));
                // Stored images carry no bytes in the chat; read them back first so the same
                // eligibility rules as the desktop apply.
                let images = message_visual_images(&visual, &self.with_image_bytes(stored.unwrap_or_default()));
                VisualViewerSource::Ui { title, visual, attachments: images, layout }
            }
        };
        (viewer.render)(source, appearance).await.map_err(|error| match error {
            HostError::Service(_) => error,
            _ => unavailable(),
        })
    }

    /// `browserRecording(chatId, recordingId)`: the MIME type and bytes of a video one of this
    /// chat's own timelines names, saved or still running, so a device that may read one chat
    /// can't read another chat's recordings.
    pub async fn browser_recording(&self, chat_id: &str, recording_id: &str) -> HostResult<(String, Vec<u8>)> {
        let Some(recordings) = &self.browser_recordings else { return Err(endpoint_unavailable()) };
        if !aiden_generation_core::recaps::is_browser_recording_id(Some(&recording_id.into())) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The recording identifier is invalid.", 400));
        }
        let chat = self.chat(chat_id)?;
        let unavailable =
            || HostError::service(ErrorCode::NotFound, "This recording is no longer on your computer.", 404);
        let named = chat.get("messages").and_then(Value::as_array).is_some_and(|messages| {
            messages
                .iter()
                .filter_map(Value::as_object)
                .any(|message| aiden_remote_host::chats::message_names_recording(message, recording_id))
        });
        if !named && !recordings.named_by_live_run.as_ref().is_some_and(|live| live(chat_id, recording_id)) {
            return Err(unavailable());
        }
        (recordings.read)(recording_id.to_owned()).await.ok().flatten().ok_or_else(unavailable)
    }
}

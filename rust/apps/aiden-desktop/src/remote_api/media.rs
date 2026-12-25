//! What a phone may open from a chat beyond its text, and the spending limit its messages meet.

use std::sync::Arc;

use aiden_limits::spending_core::SpendingOwner;
use aiden_remote_host::HostError;
use aiden_remote_server::chats::{
    ChatBrowserRecordings, ChatService, ChatVisualViewer, InlineVisualsLookup, SpendingRefusal,
};
use aiden_remote_server::workspace_artifacts::{build_default_visual_viewer_document, visual_viewer_installed};

use super::DesktopRemoteDeps;

/// Off the async threads: every read here waits on files.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, HostError> + Send + 'static,
) -> Result<T, HostError> {
    tokio::task::spawn_blocking(work).await.map_err(|error| HostError::msg(error.to_string()))?
}

/// `spendingRefusal`, `inlineVisuals`, `visualViewer` (only when this build ships the viewer) and
/// `browserRecordings`.
pub(super) fn with_media(service: ChatService, deps: &DesktopRemoteDeps) -> ChatService {
    let service = service
        .with_spending_refusal(spending_refusal(deps))
        .with_inline_visuals(inline_visuals(deps))
        .with_browser_recordings(recordings(deps));
    if visual_viewer_installed() { service.with_visual_viewer(visual_viewer(deps)) } else { service }
}

/// `inlineVisuals()`: the Mac's Appearance preference a phone's turn draws with (revision 28).
/// `normalizeAppearanceConfig` reads an unknown stored value as `automatic`.
fn inline_visuals(deps: &DesktopRemoteDeps) -> InlineVisualsLookup {
    let stores = Arc::clone(&deps.stores);
    Arc::new(move || {
        let stores = Arc::clone(&stores);
        Box::pin(async move {
            let value = stores.settings.load().ok().and_then(|document| {
                document.get("settings")?.get("appearance")?.get("inlineVisuals")?.as_str().map(str::to_owned)
            });
            Some(match value.as_deref() {
                Some("off") => "off".to_owned(),
                Some("on_request") => "on_request".to_owned(),
                _ => "automatic".to_owned(),
            })
        })
    })
}

fn spending_refusal(deps: &DesktopRemoteDeps) -> SpendingRefusal {
    let spending = Arc::clone(&deps.spending);
    Arc::new(move |chat_id: String, bot_id: Option<String>| {
        let spending = Arc::clone(&spending);
        Box::pin(blocking(move || {
            let owner = bot_id.map_or_else(|| SpendingOwner::chat(&chat_id), |id| SpendingOwner::bot(&id));
            spending.refusal(&owner, None).map_err(|error| HostError::msg(error.to_string()))
        }))
    })
}

fn visual_viewer(deps: &DesktopRemoteDeps) -> ChatVisualViewer {
    let extensions = Arc::clone(&deps.window_extensions);
    ChatVisualViewer {
        html_for: Arc::new(move |chat_id: String, media_id: String| {
            let extensions = Arc::clone(&extensions);
            Box::pin(blocking(move || {
                extensions
                    .generative_ui_artifacts()
                    .html_for(&chat_id, &media_id)
                    .map_err(|error| HostError::msg(error.to_string()))
            }))
        }),
        render: Arc::new(|source, appearance| {
            Box::pin(blocking(move || build_default_visual_viewer_document(&source, &appearance)))
        }),
    }
}

fn recordings(deps: &DesktopRemoteDeps) -> ChatBrowserRecordings {
    let user_data = deps.user_data.clone();
    ChatBrowserRecordings {
        read: Arc::new(move |recording_id: String| {
            let user_data = user_data.clone();
            Box::pin(blocking(move || {
                Ok(aiden_browser::recordings::read_browser_recording(&user_data, &recording_id)
                    .map(|(mime_type, bytes)| (mime_type.as_str().to_owned(), bytes)))
            }))
        }),
        named_by_live_run: deps.run_records.journal().map(|runs| {
            let runs = Arc::clone(runs);
            Arc::new(move |chat_id: &str, recording_id: &str| runs.chat_run_names_recording(chat_id, recording_id)) as _
        }),
    }
}

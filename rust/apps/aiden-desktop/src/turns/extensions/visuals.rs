//! Inline visuals in a chat's turn (`render_artifact`, `render_ui`, `visualize_guide`,
//! `preview_visual`): whether the turn may draw, and with which limits.

use super::*;
use crate::turns::reply_visuals::snapshot_images;

impl DesktopExtensions {
    /// What decides whether this chat's turn may offer visuals (`generativeUiEligible`).
    fn visuals_scope(&self, chat_id: &str) -> GenerativeUiExtensionScope {
        let (workspace_id, folder, permission) = self.workspace_context(chat_id);
        let scheduled = crate::schedule_runtime::turn_policy(chat_id);
        let assistant_run = scheduled.as_ref().is_some_and(|policy| policy.mode.is_some());
        GenerativeUiExtensionScope {
            usage_source: Some(if scheduled.is_some() { "scheduled" } else { "chat" }.to_owned()),
            interaction_surface: Some(
                if self.remote_turn(chat_id).is_some() { "remote" } else { "desktop" }.to_owned(),
            ),
            assistant_mode: assistant_run || workspace_id.as_deref() == Some("assistant"),
            workspace_root: folder.filter(|_| permission != "none"),
            permission,
            excluded: self.chats.get_meta(chat_id).ok().flatten().is_some_and(|meta| meta.contains_key("botId")),
            inline_visuals: crate::turns::visual_snapshots::inline_visuals_mode(&self.stores),
        }
    }

    fn stored_chat(&self, chat_id: &str) -> Object {
        self.chats.get(chat_id).ok().flatten().unwrap_or_default()
    }

    /// `prepareGenerativeUiTurnStore` for this chat, before a reply that may draw a visual.
    fn prepare_visuals(
        &self,
        chat_id: &str,
        chat: &Object,
        on_request: bool,
        visualize: bool,
    ) -> Result<PreparedTurnStore, String> {
        let chat = RecoveryChat::of(chat_id, chat);
        prepare_generative_ui_turn_store(self.generative_ui_artifacts.as_ref(), &chat, on_request, visualize)
    }

    /// Why a turn that may draw a visual cannot start: its staging is broken or still holds a
    /// visual that could not be recovered. A plain turn while visuals are "On request" starts.
    pub fn visuals_start_refusal(&self, chat_id: &str, visualize: bool) -> Option<String> {
        let scope = self.visuals_scope(chat_id);
        if !should_enable_generative_ui_extension(&scope) {
            return None;
        }
        let on_request = scope.inline_visuals == Some(GenerativeUiInlineVisuals::OnRequest);
        self.prepare_visuals(chat_id, &self.stored_chat(chat_id), on_request, visualize).err()
    }

    /// The visuals extension (`createGenerativeUiExtensionRuntime`) with this chat's own limits and
    /// the places this turn has tools for.
    pub(super) fn visuals_extension(
        &self,
        chat_id: &str,
        stream_id: &str,
        model_id: &str,
        turn: &aiden_chat_orchestration::service::TurnExtensionContext<'_>,
        images: bool,
    ) -> Option<Arc<dyn RuntimeExtension>> {
        let scope = self.visuals_scope(chat_id);
        if !should_enable_generative_ui_extension(&scope) {
            return None;
        }
        let on_request = scope.inline_visuals == Some(GenerativeUiInlineVisuals::OnRequest);
        let chat = self.stored_chat(chat_id);
        let prepared = match self.prepare_visuals(chat_id, &chat, on_request, turn.visualize) {
            Ok(prepared) => prepared,
            // The turn was already checked before it started, so the staging broke since.
            Err(reason) => {
                eprintln!("aiden: visuals are off for this reply because their staging broke: {reason}");
                return None;
            }
        };
        if let Some(reason) = &prepared.unavailable_reason {
            let cause = prepared.reconcile_error.as_deref().unwrap_or_default();
            eprintln!(
                "aiden: inline visual staging needs repair; this reply answers without drawing. {reason} {cause}"
            );
        }
        let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let (stored_bytes, stored_count) = displayed_assistant_html_usage(messages);
        let offered = |name: &str| turn.tools.iter().any(|tool| tool.name() == name);
        let design_canvas = if offered("canvas_place_frame") {
            DesignCanvasState::On
        } else if offered(aiden_design_canvas::canvas_tools::design_mode_tool::DESIGN_MODE_TOOL_NAME) {
            DesignCanvasState::Offered
        } else {
            DesignCanvasState::Off
        };
        let (pending_ui, pending_html) = (Arc::clone(&self.pending_ui_visuals), Arc::clone(&self.pending_html_visuals));
        let store = Arc::clone(&self.generative_ui_artifacts);
        let (chat_for_ui, chat_for_html, generation) = (chat_id.to_owned(), chat_id.to_owned(), stream_id.to_owned());
        let model = (!model_id.is_empty()).then(|| model_id.to_owned());
        let (shown, chat_for_preview) = (Arc::clone(&self.pending_images), chat_id.to_owned());
        let capture = crate::turns::visual_snapshots::preview_capture_fn(
            Arc::clone(&self.visual_snapshots),
            chat_id.to_owned(),
            move || lock(&shown).get(&chat_for_preview).map(|images| snapshot_images(images)).unwrap_or_default(),
        );
        let options = GenerativeUiExtensionOptions {
            workspace_root: scope.workspace_root,
            artifact_namespace: format!("{stream_id}:html"),
            existing_chat_html_bytes: stored_bytes + prepared.pending_bytes,
            existing_chat_html_count: stored_count + prepared.pending_count,
            existing_chat_ui_count: displayed_assistant_ui_count(messages),
            on_request,
            prefer_artifact_this_turn: turn.visualize,
            remote_audience: self.remote_turn(chat_id).is_some(),
            workspace_artifacts: offered("workspace_artifact"),
            design_canvas,
            images,
            on_artifact: Arc::new(move |artifact, html, tool_call_id, layout| {
                store
                    .stage(StageHtmlInput {
                        chat_id: &chat_for_html,
                        generation_id: &generation,
                        model: model.as_deref(),
                        artifact: artifact.clone(),
                        html: &html,
                    })
                    .map_err(|error| error.to_string())?;
                let layout = match layout {
                    aiden_genui_core::placements::HtmlArtifactLayout::Wide => "wide",
                    aiden_genui_core::placements::HtmlArtifactLayout::Column => "column",
                };
                let shown = PendingHtmlVisual { artifact, html, tool_call_id, layout: layout.to_owned() };
                let mut pending = lock(&pending_html);
                let shown_before = pending.entry(chat_for_html.clone()).or_default();
                // Drawing the same visual again replaces it.
                match shown_before.iter_mut().find(|item| item.artifact.media_id == shown.artifact.media_id) {
                    Some(earlier) => *earlier = shown,
                    None => shown_before.push(shown),
                }
                Ok(true)
            }),
            on_ui_visual: Some(Arc::new(move |visual, tool_call_id| {
                let shown = PendingUiVisual { visual, tool_call_id };
                let mut pending = lock(&pending_ui);
                let shown_before = pending.entry(chat_for_ui.clone()).or_default();
                match shown_before.iter_mut().find(|item| item.visual.id == shown.visual.id) {
                    Some(earlier) => *earlier = shown,
                    None => shown_before.push(shown),
                }
                Ok(true)
            })),
        };
        let preview = GenerativeUiPreviewOptions { capture: Some(capture), supports_images: turn.supports_images };
        Some(create_generative_ui_extension_runtime_with_preview(options, preview).extension)
    }
}

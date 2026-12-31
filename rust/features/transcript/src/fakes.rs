//! A fake host for tests, stories and goldens: a snapshot, the transcript's view state, a fake
//! clock, and a record of everything the transcript asked for.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_markdown::{ImageView, MarkdownTheme, SvgDrawing};
use aiden_protocol::{Attachment, ChatMessage, GenerationTimeline};
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_theme::Scheme;
use aiden_transcript_core::effects::TranscriptEffect;
use rune::Tx;

use crate::host::{
    AttachmentImage, ChromeInsets, TranscriptActions, TranscriptClock, TranscriptHost, TranscriptSnapshot,
    TranscriptSource,
};
use crate::ui::TranscriptUi;

/// An opaque white image `width`×`height` (decoded synchronously).
pub fn solid_image(width: u32, height: u32) -> rune::Image {
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    let image = cache.rgba(width, height, vec![255u8; (width * height * 4) as usize]);
    // The mips are built on a worker; a picture drawn before they are ready has an empty tile.
    image.wait().ok();
    image
}

/// Draws one step's recording card from its key and the recording.
pub type RecordingView = Rc<dyn Fn(&str, &aiden_protocol::Value) -> rune::El>;

/// A host with no app behind it.
#[derive(Default)]
pub struct FakeHost {
    pub snapshot: TranscriptSnapshot,
    pub ui: TranscriptUi,
    /// Host ms.
    pub now: f64,
    pub reduced: bool,
    pub dark: bool,
    pub hidden: bool,
    pub effects: Vec<TranscriptEffect>,
    /// Quotes handed to the message box.
    pub quoted: Vec<aiden_composer_core::text_quotes::TextQuoteInput>,
    pub failure_actions: Vec<(String, ProviderFailureAction)>,
    /// Turn footer presses, in order (`diff:<turn>`, `rollback:<turn>`, `copy:<turn>`).
    pub turn_checkpoint_presses: Vec<String>,
    pub switched: usize,
    pub retried: usize,
    /// Read Aloud presses, in order (`play:<message>`, `pause`, `resume`, `stop`).
    pub read_aloud_presses: Vec<String>,
    /// Decoded attachment images by id (absent: still decoding).
    pub images: BTreeMap<String, Option<rune::Image>>,
    /// Whether this host opens PDFs.
    pub opens_documents: bool,
    /// Every attachment the view asked to decode, in order (what the picture loads from).
    pub image_requests: std::cell::RefCell<Vec<Attachment>>,
    /// SVG sources the drawer cannot draw.
    pub undrawable: Vec<String>,
    /// Chrome floating over the scrollport.
    pub insets: ChromeInsets,
    /// Running turn's live timeline returned via [`TranscriptSource::live_timeline`].
    pub live_timeline: Option<GenerationTimeline>,
    /// `(scope, src)` pairs for which the host reports external-image consent.
    pub host_image_consents: BTreeSet<(String, String)>,
    /// Host-resolved external Markdown images by `(scope, src)`.
    pub host_images: BTreeMap<(String, String), ImageView>,
    /// Override for [`TranscriptHost::chat_max_width`] (`None` uses the trait default).
    pub chat_max_width_override: Option<Option<f32>>,
    /// Optional fork summary card `(after_message_id, builder)`.
    pub fork_summary: Option<(String, Rc<dyn Fn() -> rune::El>)>,
    /// Optional monotonic Find-in-chat revision (`TranscriptSource::transcript_find_revision`).
    pub find_revision: Option<u64>,
    /// Optional cheap fork-summary fingerprint (`TranscriptHost::fork_summary_fingerprint`).
    pub fork_summary_fp: Option<u64>,
    /// Number of times `fork_summary_slot` was invoked (observability for tests).
    pub fork_summary_calls: std::cell::Cell<usize>,
    /// Optional body replacement covering the transcript and footer.
    pub body_replacement: Option<Rc<dyn Fn() -> rune::El>>,
    /// Optional empty-chat view (`EmptyState`) shown inside the scrollport when empty.
    pub empty_state: Option<Rc<dyn Fn() -> rune::El>>,
    /// A side panel floats over the conversation (Quick View).
    pub floating_panel: bool,
    /// An overlay opened from the transcript, built with the own-surface scope the view passes.
    pub hover_surface: Option<Rc<dyn Fn(crate::hover_surfaces::HoverSurfaceScope) -> rune::El>>,
    /// Prompts confirmed from inline visuals (`onVisualPrompt`).
    pub visual_prompts: Vec<String>,
    /// Active chat layout style (`Classic` default, opt-in `Cards`).
    pub chat_view_style: aiden_theme::ChatViewStyle,
    /// Review focus requests recorded from TurnDeck OutcomeShelf (`(focus_path, highlight_paths)`).
    pub review_focus_requests: Vec<(Option<String>, Vec<String>)>,
    /// How often the Artifacts tab was asked for.
    pub artifacts_opened: usize,
    /// Saved interactive state updates from native visuals `(message_id, visual_id, state)`.
    pub saved_visual_states: Vec<(String, String, BTreeMap<String, serde_json::Value>)>,
    /// Exported HTML visuals `(media_id, title)`.
    pub exported_html_visuals: Vec<(String, String)>,
    /// Evaluated `run()`/`compose()` actions emitted by artifact page buttons (`onAction`).
    pub artifact_ui_actions: Vec<crate::visuals::AidenUiEvaluatedAction>,
    /// Kept native visuals `(chat_id, message_id, visual_id)`.
    pub kept_visuals: Vec<(String, String, String)>,
    /// Optional refusal error returned by `keep_ui_visual`.
    pub keep_visual_error: Option<String>,
    /// Recorded `designCanvas:placeArtifact` calls `(chat_id, media_id, view_size)`.
    pub placed_design_artifacts: Vec<(String, String, Option<crate::host::DesignCanvasViewSize>)>,
    /// Scripted answer returned by `place_design_artifact` (`None` returns `Placed { frame_id: "frame-1" }`).
    pub place_design_artifact_reply: Option<Result<crate::host::PlaceDesignArtifactResult, String>>,
    /// Recorded `designControls.set(enabled, source)` calls `(chat_id, enabled, source)`.
    pub design_mode_changes: Vec<(String, bool, crate::host::DesignModeSource)>,
    /// PDFs the full view asked to save.
    pub saved_documents: Vec<String>,
    /// Link opener effects recorded by `TranscriptActions::link_opener_effect`.
    pub link_effects: Vec<aiden_browser::link_opener::LinkOpenerEffect>,
    /// What activity rows offer for the files they name, and what was asked.
    pub file_offer: aiden_ui::components::file_actions::FileActionsOffer,
    pub file_actions: Vec<(aiden_ui::components::file_actions::FileAction, String)>,
    /// When set, `OpenInBrowser` fails with this reason and falls back to the system browser.
    pub fail_browser_open: Option<String>,
    /// Subagent run IDs opened via `TranscriptActions::open_subagent`.
    pub opened_subagents: Vec<String>,
    /// Subagent follow-ups requested via `(run_id, label)`.
    pub follow_up_subagents: Vec<(String, String)>,
    /// Whether finished helper rows offer Follow up.
    pub subagent_follow_up: bool,
    /// `chats:htmlArtifactSrcdoc` calls `(chat_id, media_id, theme)`.
    pub html_preview_requests: Vec<(String, String, serde_json::Value)>,
    /// The reply to each preview request (`None`: it stays outstanding).
    pub html_preview_reply: Option<Result<Option<String>, String>>,
    /// Optional stored height returned alongside `html_preview_reply`.
    pub html_preview_height: Option<f32>,
    /// `chats:rememberHtmlArtifactHeight` calls `(chat_id, media_id, height)`.
    pub remembered_html_heights: Vec<(String, String, u32)>,
    /// Messages posted to guest pages `(media_id, message)`.
    pub guest_messages: Vec<(String, serde_json::Value)>,
    /// The fake draws guest pages (a stand-in surface per frame), as a host with a browser
    /// engine would.
    pub draws_guest_pages: bool,
    /// The guest frames the view asked to draw, every render.
    pub guest_frames: std::cell::RefCell<Vec<crate::html_frame::HtmlGuestFrame>>,
    /// Follow-ups confirmed on HTML visuals `(text, media_id)` (`onGuestPrompt`).
    pub html_visual_prompts: Vec<(String, String)>,
    /// What connector app frames asked their host for `(chat_id, request)`.
    pub mcp_app_requests: Vec<(String, crate::mcp_app_frame::McpAppRequest)>,
    /// The chats whose connector apps show, when not the transcript's own.
    pub mcp_app_chats: Option<Vec<crate::mcp_app_frame::McpAppChat>>,
    /// What connector apps are told about this computer.
    pub mcp_app_environment: crate::mcp_app_frame::McpAppEnvironment,
    /// Draws a step's recording card by `(key, recording)`, as a host with the browser feature does.
    pub recording_view: Option<RecordingView>,
    /// What a command's panel opens with, by `(stream, call)` (absent: unavailable).
    pub command_outputs: BTreeMap<(String, String), aiden_shared::command_output::CommandOutputSnapshot>,
    /// Every opened panel's command, in order; the panel's id is its place, from 1.
    pub command_output_subscribes: Vec<(String, String)>,
    /// The ids of the panels that closed.
    pub command_output_unsubscribes: Rc<std::cell::RefCell<Vec<u64>>>,
}

/// Records the end of a [`FakeHost`] command output subscription.
struct FakeCommandOutputGuard(u64, Rc<std::cell::RefCell<Vec<u64>>>);

impl Drop for FakeCommandOutputGuard {
    fn drop(&mut self) {
        self.1.borrow_mut().push(self.0);
    }
}

impl FakeHost {
    /// A chat with `messages`.
    pub fn new(chat_id: &str, messages: Vec<ChatMessage>) -> Self {
        let snapshot = TranscriptSnapshot { chat_id: chat_id.to_owned(), messages, ..TranscriptSnapshot::default() };
        Self { snapshot, ..Self::default() }
    }

    /// Messages from their wire JSON (camelCase, as the chat store saves them).
    ///
    /// # Panics
    /// When `value` is not an array of messages; fakes are for tests.
    pub fn messages(value: serde_json::Value) -> Vec<ChatMessage> {
        #[allow(clippy::expect_used, reason = "test fixture input")]
        serde_json::from_value(value).expect("messages")
    }

    /// The effects asked for so far, taken.
    pub fn take_effects(&mut self) -> Vec<TranscriptEffect> {
        std::mem::take(&mut self.effects)
    }
}

impl TranscriptSource for FakeHost {
    fn transcript(&self) -> &TranscriptSnapshot {
        &self.snapshot
    }
    fn live_timeline(&self) -> Option<&GenerationTimeline> {
        self.live_timeline.as_ref().or(self.snapshot.timeline.as_ref())
    }
    fn transcript_find_revision(&self) -> Option<u64> {
        self.find_revision
    }
}

impl TranscriptActions for FakeHost {
    fn transcript_effect(&mut self, effect: TranscriptEffect, _tx: &mut Tx) {
        self.effects.push(effect);
    }
    fn quote_selection(&mut self, quote: aiden_composer_core::text_quotes::TextQuoteInput, _tx: &mut Tx) {
        self.quoted.push(quote);
    }
    fn provider_failure_action(&mut self, message_id: &str, action: ProviderFailureAction, _tx: &mut Tx) {
        self.failure_actions.push((message_id.to_owned(), action));
    }
    fn switch_model(&mut self, _tx: &mut Tx) {
        self.switched += 1;
    }
    fn retry_usage_limit(&mut self, _tx: &mut Tx) {
        self.retried += 1;
    }
    fn subscribe_command_output(
        &mut self,
        stream_id: &str,
        tool_call_id: &str,
    ) -> crate::command_output_panel::CommandOutputSubscription {
        let command = (stream_id.to_owned(), tool_call_id.to_owned());
        self.command_output_subscribes.push(command.clone());
        let id = self.command_output_subscribes.len() as u64;
        let mut subscription = crate::command_output_panel::CommandOutputSubscription::unavailable();
        if let Some(snapshot) = self.command_outputs.get(&command) {
            subscription.snapshot = snapshot.clone();
        }
        subscription.id = id;
        subscription.guard = Some(Rc::new(FakeCommandOutputGuard(id, self.command_output_unsubscribes.clone())));
        subscription
    }
    fn read_aloud_play(&mut self, message_id: &str, _tx: &mut Tx) {
        self.read_aloud_presses.push(format!("play:{message_id}"));
    }
    fn read_aloud_pause(&mut self, _tx: &mut Tx) {
        self.read_aloud_presses.push("pause".to_owned());
    }
    fn read_aloud_resume(&mut self, _tx: &mut Tx) {
        self.read_aloud_presses.push("resume".to_owned());
    }
    fn read_aloud_stop(&mut self, _tx: &mut Tx) {
        self.read_aloud_presses.push("stop".to_owned());
    }
    fn send_visual_prompt(&mut self, text: &str, _tx: &mut Tx) {
        self.visual_prompts.push(text.to_owned());
    }
    fn save_ui_visual_state(
        &mut self,
        message_id: &str,
        visual_id: &str,
        state: &BTreeMap<String, serde_json::Value>,
        _tx: &mut Tx,
    ) {
        self.saved_visual_states.push((message_id.to_owned(), visual_id.to_owned(), state.clone()));
    }
    fn export_html_visual(&mut self, media_id: &str, title: &str, _tx: &mut Tx) {
        self.exported_html_visuals.push((media_id.to_owned(), title.to_owned()));
    }
    fn html_artifact_preview(
        &mut self,
        chat_id: &str,
        media_id: &str,
        theme: &serde_json::Value,
    ) -> Option<Result<Option<crate::host::HtmlArtifactPreview>, String>> {
        self.html_preview_requests.push((chat_id.to_owned(), media_id.to_owned(), theme.clone()));
        let height = self.html_preview_height;
        self.html_preview_reply
            .clone()
            .map(|res| res.map(|opt| opt.map(|src| crate::host::HtmlArtifactPreview { src, height })))
    }
    fn remember_html_artifact_height(&mut self, chat_id: &str, media_id: &str, height: u32) {
        self.remembered_html_heights.push((chat_id.to_owned(), media_id.to_owned(), height));
    }
    fn post_to_html_guest(&mut self, media_id: &str, message: serde_json::Value) {
        self.guest_messages.push((media_id.to_owned(), message));
    }
    fn mcp_app_request(&mut self, chat_id: &str, request: crate::mcp_app_frame::McpAppRequest) {
        self.mcp_app_requests.push((chat_id.to_owned(), request));
    }
    fn send_html_visual_prompt(&mut self, text: &str, media_id: &str, _tx: &mut Tx) {
        self.html_visual_prompts.push((text.to_owned(), media_id.to_owned()));
    }
    fn html_guest_surface(&self, frame: &crate::html_frame::HtmlGuestFrame) -> Option<rune::El> {
        self.guest_frames.borrow_mut().push(frame.clone());
        self.draws_guest_pages.then(|| rune::el().w_full().h_full())
    }
    fn artifact_ui_action(&mut self, _visual_id: &str, action: crate::visuals::AidenUiEvaluatedAction, _tx: &mut Tx) {
        self.artifact_ui_actions.push(action);
    }
    fn keep_ui_visual(&mut self, chat_id: &str, message_id: &str, visual_id: &str, _tx: &mut Tx) -> Result<(), String> {
        self.kept_visuals.push((chat_id.to_owned(), message_id.to_owned(), visual_id.to_owned()));
        if let Some(err) = self.keep_visual_error.clone() {
            return Err(err);
        }
        Ok(())
    }
    fn place_design_artifact(
        &mut self,
        chat_id: &str,
        media_id: &str,
        view_size: Option<crate::host::DesignCanvasViewSize>,
        _tx: &mut Tx,
    ) -> Result<crate::host::PlaceDesignArtifactResult, String> {
        self.placed_design_artifacts.push((chat_id.to_owned(), media_id.to_owned(), view_size));
        match &self.place_design_artifact_reply {
            Some(reply) => reply.clone(),
            None => Ok(crate::host::PlaceDesignArtifactResult::Placed { frame_id: "frame-1".to_owned() }),
        }
    }
    fn set_design_mode(&mut self, chat_id: &str, enabled: bool, source: crate::host::DesignModeSource, _tx: &mut Tx) {
        self.design_mode_changes.push((chat_id.to_owned(), enabled, source));
    }
    fn open_subagent(&mut self, run_id: &str, _tx: &mut Tx) {
        self.opened_subagents.push(run_id.to_owned());
    }
    fn follow_up_subagent(&mut self, run_id: &str, label: &str, _tx: &mut Tx) {
        self.follow_up_subagents.push((run_id.to_owned(), label.to_owned()));
    }
    fn subagent_follow_up_enabled(&self) -> bool {
        self.subagent_follow_up
    }
    fn open_turn_diff(&mut self, turn_id: &str, _tx: &mut Tx) {
        self.turn_checkpoint_presses.push(format!("diff:{turn_id}"));
    }
    fn rollback_turn(&mut self, turn_id: &str, _tx: &mut Tx) {
        self.turn_checkpoint_presses.push(format!("rollback:{turn_id}"));
    }
    fn copy_reverse_patch(&mut self, turn_id: &str, _tx: &mut Tx) {
        self.turn_checkpoint_presses.push(format!("copy:{turn_id}"));
    }
    fn open_artifacts(&mut self, _tx: &mut Tx) {
        self.artifacts_opened += 1;
    }
    fn open_review_focus(&mut self, focus_path: Option<&str>, highlight_paths: &[String], _tx: &mut Tx) {
        self.review_focus_requests.push((focus_path.map(str::to_owned), highlight_paths.to_vec()));
    }
    fn save_document(&mut self, attachment: &Attachment, _tx: &mut Tx) {
        self.saved_documents.push(attachment.name.to_string());
    }
    #[expect(clippy::only_used_in_recursion, reason = "the fake replays fallback effects through itself like the app")]
    fn link_opener_effect(&mut self, effect: aiden_browser::link_opener::LinkOpenerEffect, tx: &mut Tx) {
        match &effect {
            aiden_browser::link_opener::LinkOpenerEffect::OpenExternal { url } => {
                self.effects.push(TranscriptEffect::OpenLink(url.clone()));
            }
            aiden_browser::link_opener::LinkOpenerEffect::CopyText { text, .. } => {
                self.effects.push(TranscriptEffect::CopyText(text.clone()));
            }
            aiden_browser::link_opener::LinkOpenerEffect::OpenInBrowser { url, .. } => {
                if let Some(reason) = self.fail_browser_open.clone() {
                    let url = url.clone();
                    self.link_effects.push(effect);
                    for fb in
                        aiden_browser::link_opener::LinkOpenerState::on_open_in_browser_failed(&url, Some(&reason))
                    {
                        self.link_opener_effect(fb, tx);
                    }
                    return;
                }
            }
            _ => {}
        }
        self.link_effects.push(effect);
    }
    fn activity_file_action(
        &mut self,
        action: aiden_ui::components::file_actions::FileAction,
        path: &str,
        _tx: &mut rune::Tx,
    ) {
        self.file_actions.push((action, path.to_owned()));
    }
}

impl TranscriptClock for FakeHost {
    fn now_ms(&self) -> f64 {
        self.now
    }
}

impl TranscriptHost for FakeHost {
    fn mcp_app_chats(&self) -> Vec<crate::mcp_app_frame::McpAppChat> {
        let own = || crate::mcp_app_frame::McpAppChat {
            chat_id: self.snapshot.chat_id.clone(),
            accepts_messages: true,
            follow_up_busy: self.snapshot.visual_follow_up_busy,
            calls: None,
        };
        self.mcp_app_chats.clone().unwrap_or_else(|| vec![own()])
    }
    fn mcp_app_environment(&self) -> crate::mcp_app_frame::McpAppEnvironment {
        self.mcp_app_environment.clone()
    }
    fn activity_file_actions(&self) -> aiden_ui::components::file_actions::FileActionsOffer {
        self.file_offer
    }
    fn transcript_ui(&self) -> &TranscriptUi {
        &self.ui
    }
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi {
        &mut self.ui
    }
    fn chat_view_style(&self) -> aiden_theme::ChatViewStyle {
        self.chat_view_style
    }
    fn reduced_motion(&self) -> bool {
        self.reduced
    }
    fn markdown_theme(&self) -> MarkdownTheme {
        let mut theme = MarkdownTheme::fallback(if self.dark { Scheme::Dark } else { Scheme::Light });
        theme.reduced_motion = self.reduced;
        theme
    }
    fn svg_drawer(&self) -> Rc<dyn Fn(&str) -> SvgDrawing> {
        let undrawable = self.undrawable.clone();
        Rc::new(move |svg: &str| {
            if undrawable.iter().any(|u| svg.contains(u.as_str())) {
                SvgDrawing::Failed
            } else {
                SvgDrawing::Ready(solid_image(1, 1))
            }
        })
    }
    fn attachment_image(&self, attachment: &Attachment) -> AttachmentImage {
        self.image_requests.borrow_mut().push(attachment.clone());
        match self.images.get(&attachment.id) {
            Some(Some(image)) => AttachmentImage::Ready(image.clone()),
            Some(None) => AttachmentImage::Failed,
            None => AttachmentImage::Pending,
        }
    }
    fn document_opens(&self, attachment: &Attachment) -> bool {
        self.opens_documents && aiden_transcript_core::stored_attachments::has_document_source(attachment)
    }
    fn document_surface(&self, attachment: &Attachment) -> Option<rune::El> {
        Some(rune::text(format!("the pages of {}", attachment.name)))
    }
    fn window_hidden(&self) -> bool {
        self.hidden
    }
    fn browser_recording_view(&self, key: &str, recording: &aiden_protocol::Value) -> Option<rune::El> {
        self.recording_view.as_ref().map(|view| view(key, recording))
    }
    fn chrome_insets(&self) -> ChromeInsets {
        self.insets
    }
    fn transcript_image_consented(&self, scope: &str, src: &str) -> bool {
        self.host_image_consents.contains(&(scope.to_owned(), src.to_owned()))
    }
    fn transcript_image(&self, scope: &str, src: &str) -> ImageView {
        self.host_images.get(&(scope.to_owned(), src.to_owned())).cloned().unwrap_or_default()
    }
    fn chat_max_width(&self) -> Option<f32> {
        self.chat_max_width_override.unwrap_or(Some(crate::list::CHAT_COLUMN_MAX_W))
    }
    fn fork_summary_slot(&self, after_message_id: &str) -> Option<rune::El> {
        self.fork_summary_calls.set(self.fork_summary_calls.get().saturating_add(1));
        self.fork_summary.as_ref().filter(|(id, _)| id == after_message_id).map(|(_, f)| f())
    }
    fn fork_summary_fingerprint(&self) -> Option<u64> {
        self.fork_summary_fp
    }
    fn body_replacement_slot(&self) -> Option<rune::El> {
        self.body_replacement.as_ref().map(|f| f())
    }
    fn floating_panel_open(&self) -> bool {
        self.floating_panel
    }
    fn hover_surface_slot(&self, scope: crate::hover_surfaces::HoverSurfaceScope) -> Option<rune::El> {
        self.hover_surface.as_ref().map(|f| f(scope))
    }
    fn empty_state_slot(&self) -> Option<rune::El> {
        self.empty_state.as_ref().map(|f| f())
    }
}

/// Implements the transcript host traits for a test state by delegating to its [`FakeHost`]
/// field, so a test can mount one component with props of its own.
#[macro_export]
macro_rules! delegate_transcript_host {
    ($ty:ty, $field:ident) => {
        impl $crate::host::TranscriptSource for $ty {
            fn transcript(&self) -> &$crate::host::TranscriptSnapshot {
                $crate::host::TranscriptSource::transcript(&self.$field)
            }
            fn live_timeline(&self) -> Option<&aiden_protocol::GenerationTimeline> {
                $crate::host::TranscriptSource::live_timeline(&self.$field)
            }
            fn transcript_find_revision(&self) -> Option<u64> {
                $crate::host::TranscriptSource::transcript_find_revision(&self.$field)
            }
        }
        impl $crate::host::TranscriptActions for $ty {
            fn transcript_effect(
                &mut self,
                effect: aiden_transcript_core::effects::TranscriptEffect,
                tx: &mut rune::Tx,
            ) {
                $crate::host::TranscriptActions::transcript_effect(&mut self.$field, effect, tx)
            }
            fn provider_failure_action(
                &mut self,
                message_id: &str,
                action: aiden_shared::provider_failure::ProviderFailureAction,
                tx: &mut rune::Tx,
            ) {
                $crate::host::TranscriptActions::provider_failure_action(&mut self.$field, message_id, action, tx)
            }
            fn switch_model(&mut self, tx: &mut rune::Tx) {
                $crate::host::TranscriptActions::switch_model(&mut self.$field, tx)
            }
            fn subscribe_command_output(
                &mut self,
                stream_id: &str,
                tool_call_id: &str,
            ) -> $crate::command_output_panel::CommandOutputSubscription {
                $crate::host::TranscriptActions::subscribe_command_output(&mut self.$field, stream_id, tool_call_id)
            }
            fn retry_usage_limit(&mut self, tx: &mut rune::Tx) {
                $crate::host::TranscriptActions::retry_usage_limit(&mut self.$field, tx)
            }
            fn save_document(&mut self, attachment: &aiden_protocol::Attachment, tx: &mut rune::Tx) {
                $crate::host::TranscriptActions::save_document(&mut self.$field, attachment, tx)
            }
            fn activity_file_action(
                &mut self,
                action: aiden_ui::components::file_actions::FileAction,
                path: &str,
                tx: &mut rune::Tx,
            ) {
                $crate::host::TranscriptActions::activity_file_action(&mut self.$field, action, path, tx)
            }
            fn link_opener_effect(&mut self, effect: aiden_browser::link_opener::LinkOpenerEffect, tx: &mut rune::Tx) {
                $crate::host::TranscriptActions::link_opener_effect(&mut self.$field, effect, tx)
            }
        }
        impl $crate::host::TranscriptClock for $ty {
            fn now_ms(&self) -> f64 {
                $crate::host::TranscriptClock::now_ms(&self.$field)
            }
        }
        impl $crate::host::TranscriptHost for $ty {
            fn activity_file_actions(&self) -> aiden_ui::components::file_actions::FileActionsOffer {
                $crate::host::TranscriptHost::activity_file_actions(&self.$field)
            }
            fn transcript_ui(&self) -> &$crate::ui::TranscriptUi {
                $crate::host::TranscriptHost::transcript_ui(&self.$field)
            }
            fn transcript_ui_mut(&mut self) -> &mut $crate::ui::TranscriptUi {
                $crate::host::TranscriptHost::transcript_ui_mut(&mut self.$field)
            }
            fn chat_view_style(&self) -> aiden_theme::ChatViewStyle {
                $crate::host::TranscriptHost::chat_view_style(&self.$field)
            }
            fn reduced_motion(&self) -> bool {
                $crate::host::TranscriptHost::reduced_motion(&self.$field)
            }
            fn markdown_theme(&self) -> aiden_markdown::MarkdownTheme {
                $crate::host::TranscriptHost::markdown_theme(&self.$field)
            }
            fn approval_slot(&self) -> Option<rune::El> {
                $crate::host::TranscriptHost::approval_slot(&self.$field)
            }
            fn svg_drawer(&self) -> std::rc::Rc<dyn Fn(&str) -> aiden_markdown::SvgDrawing> {
                $crate::host::TranscriptHost::svg_drawer(&self.$field)
            }
            fn attachment_image(&self, attachment: &aiden_protocol::Attachment) -> $crate::host::AttachmentImage {
                $crate::host::TranscriptHost::attachment_image(&self.$field, attachment)
            }
            fn document_opens(&self, attachment: &aiden_protocol::Attachment) -> bool {
                $crate::host::TranscriptHost::document_opens(&self.$field, attachment)
            }
            fn document_surface(&self, attachment: &aiden_protocol::Attachment) -> Option<rune::El> {
                $crate::host::TranscriptHost::document_surface(&self.$field, attachment)
            }
            fn window_hidden(&self) -> bool {
                $crate::host::TranscriptHost::window_hidden(&self.$field)
            }
            fn chrome_insets(&self) -> $crate::host::ChromeInsets {
                $crate::host::TranscriptHost::chrome_insets(&self.$field)
            }
            fn transcript_image_consented(&self, scope: &str, src: &str) -> bool {
                $crate::host::TranscriptHost::transcript_image_consented(&self.$field, scope, src)
            }
            fn transcript_image(&self, scope: &str, src: &str) -> aiden_markdown::ImageView {
                $crate::host::TranscriptHost::transcript_image(&self.$field, scope, src)
            }
            fn chat_max_width(&self) -> Option<f32> {
                $crate::host::TranscriptHost::chat_max_width(&self.$field)
            }
            fn fork_summary_fingerprint(&self) -> Option<u64> {
                $crate::host::TranscriptHost::fork_summary_fingerprint(&self.$field)
            }
            fn empty_state_fingerprint(&self) -> Option<u64> {
                $crate::host::TranscriptHost::empty_state_fingerprint(&self.$field)
            }
        }
    };
}

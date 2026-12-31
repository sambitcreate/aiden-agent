//! The transcript's host traits (master plan 6.1): what it reads, what it asks for, and its
//! clock. The app's state implements them; tests use [`crate::fakes`].

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use aiden_composer_core::text_quotes::TextQuoteInput;
use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_markdown::{MarkdownTheme, SvgDrawing};
use aiden_protocol::{Attachment, ChatMessage, GenerationTimeline};
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_transcript_core::activity::AgentActivity;
use aiden_transcript_core::effects::TranscriptEffect;
use aiden_transcript_core::work_details::WorkDetailsMode;
use rune::Tx;

use crate::ui::TranscriptUi;

/// Actions the latest failed reply's card offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FailureActions {
    /// The reply the card's actions apply to (older cards show none).
    pub message_id: String,
    /// An action is running: the buttons wait.
    pub busy: bool,
    /// The host offers Switch model.
    pub switch_model: bool,
}

/// The interrupted reply's Resume (`InterruptedReplyActions`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InterruptedReply {
    /// Resume is sending.
    pub busy: bool,
    /// What the reply was waiting for approval to do.
    pub approval_summaries: Vec<String>,
}

/// What an image attachment shows (the host decodes bytes; the transcript never reads files).
#[derive(Clone, Default)]
pub enum AttachmentImage {
    /// Still decoding: an image-sized placeholder.
    #[default]
    Pending,
    Ready(rune::Image),
    /// It failed to decode: the safe file card instead.
    Failed,
}

/// Chrome the host floats over the transcript's scrollport besides the toolbar and footer slots
/// of [`crate::view_with_chrome`] (`ScrollArea`'s `scrollContentBottomOffset`,
/// `scrollToBottomButtonOffset` and the classic-scrollbar gutter `alignFooterToScrollContent`
/// keeps the footer and the jump button clear of).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChromeInsets {
    /// Overlaid top toolbar height, when not supplied via [`crate::TranscriptChrome::toolbar`].
    pub toolbar_height: f32,
    /// Overlaid bottom composer dock height, when not supplied via [`crate::TranscriptChrome::footer`].
    pub composer_height: f32,
    /// Chrome floating above the composer (the composer's floating row): the last row clears it
    /// (`composerFloatingRowOffsets`' `scrollContentBottomOffset`).
    pub content_bottom_offset: f32,
    /// The jump button lifts over that chrome (`scrollToBottomButtonOffset`).
    pub jump_button_offset: f32,
    /// A classic scrollbar's width (`offsetWidth - clientWidth`): the footer and the jump
    /// button's layer end there. Rune draws overlay scrollbars, so the desktop reports 0.
    pub scrollbar_gutter: f32,
}

/// Where a design mode change came from (`DesignModeSource`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesignModeSource {
    Toggle,
    Shortcut,
    Slash,
    Card,
}

/// The open chat's design mode controls (`DesignModeControls`), when design mode is available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignModeControls {
    /// The local chat these controls belong to; visuals in any other chat ignore them.
    pub chat_id: String,
    /// Whether design mode is currently on for this chat.
    pub on: bool,
}

/// The open design canvas's size on screen (`DesignViewState["viewSize"]`), sent with
/// `designCanvas:placeArtifact` so the new frame lands in view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesignCanvasViewSize {
    pub w: u32,
    pub h: u32,
}

/// Refusal codes from `designCanvas:placeArtifact`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceDesignArtifactError {
    Missing,
    Unsafe,
    Full,
}

/// Reply from `designCanvas:placeArtifact`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceDesignArtifactResult {
    Placed { frame_id: String },
    Already { frame_id: String, page: Option<String> },
    Error(PlaceDesignArtifactError),
}

/// A live or saved HTML visual item shown inline in the transcript (`ChatHtmlArtifactV1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlVisualItem {
    pub id: String,
    pub title: String,
    pub media_id: String,
    pub size: usize,
}

/// A live streaming HTML visual draft (`streamingVisualDrafts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlVisualDraft {
    pub src: String,
    pub title: Option<String>,
    /// `layout: "wide"`: the draft spans the chat pane.
    pub wide: bool,
}

/// Read Aloud playback phase for the selected latest assistant response.
/// (`ReadAloudActionProps.phase`; `Idle` is React's `ready`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadAloudPhase {
    /// Read aloud is off or has no key: the speaker opens its settings.
    NotConfigured,
    #[default]
    Idle,
    Busy,
    Playing,
    Paused,
    Error,
}

/// Read Aloud footer state projected onto the single eligible latest assistant response.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadAloudUiState {
    /// Assistant message id eligible for Read Aloud.
    pub message_id: String,
    pub phase: ReadAloudPhase,
    pub omissions: Vec<String>,
    pub error: Option<String>,
}

/// Everything the transcript shows, as the chat store has it.
#[derive(Clone, Debug, Default)]
pub struct TranscriptSnapshot {
    pub chat_id: String,
    /// Saved messages, oldest first.
    pub messages: Vec<ChatMessage>,
    /// The live reply's text; `None` when no reply streams.
    pub streaming_text: Option<String>,
    /// The live reply's reasoning.
    pub streaming_reasoning: Option<String>,
    /// Live image/file artifacts emitted during the current run (`streamingArtifacts`).
    pub streaming_artifacts: Vec<Attachment>,
    /// Live image attachment id → the public id of the call that produced it
    /// (`streamingArtifactPlacements`).
    pub streaming_artifact_placements: BTreeMap<String, String>,
    /// `chat:done` arrived: the reveal shows everything now.
    pub stream_complete: bool,
    /// The saved message the live reply is handing over to.
    pub persisted_handoff_message_id: Option<String>,
    /// The running turn's live timeline (`chat:timeline`): its tool steps, reasoning and
    /// compaction rows render with the same activity feed and step lines as a saved reply's.
    /// `None` while no turn runs or before its first timeline event.
    pub timeline: Option<GenerationTimeline>,
    /// The agent activity slot (transcript.md 2.6), as `resolveAgentActivity` has it. The
    /// transcript hides the phases its live edge already shows (`resolveVisibleAgentActivity`).
    pub agent_activity: Option<AgentActivity>,
    /// A live generation error.
    pub error: Option<String>,
    /// The latest failed reply's actions.
    pub failure_actions: Option<FailureActions>,
    /// Settled replies offer Fork from here.
    pub can_fork: bool,
    /// Eligible settled messages also offer "Fork with summary…" / "Edit in fork with summary…".
    pub can_fork_with_summary: bool,
    /// The chat works in a workspace of this computer: a reply whose turn changed files there
    /// offers its diff and Rollback.
    pub turn_checkpoints: bool,
    /// Why forking waits (a turn runs); `None` when it can run.
    pub fork_busy_reason: Option<String>,
    /// Work details mode (Settings → Chat).
    pub work_details: WorkDetailsMode,
    /// `From “<lead>”` for messages the chat that started this one sent.
    pub lead_chat_label: Option<String>,
    /// Aiden quit mid-reply: the Resume callout.
    pub interrupted: Option<InterruptedReply>,
    /// The latest exchange keeps its work details open until the next prompt
    /// (`workDetailsCollapseTiming: "next-input"`).
    pub retain_latest_work_details: bool,
    /// Live presented native (`render_ui`) visuals during the current run.
    pub streaming_ui_visuals: Vec<ChatUiVisualV1>,
    /// Live streaming native (`render_ui`) drafts keyed by `tool_call_id`.
    pub streaming_ui_drafts: BTreeMap<String, ChatUiVisualV1>,
    /// Live presented HTML (`render_artifact`) visuals during the current run.
    pub streaming_html_artifacts: Vec<HtmlVisualItem>,
    /// Live HTML visual placements (`media_id` -> `tool_call_id`).
    pub streaming_html_placements: BTreeMap<String, String>,
    /// Live HTML visual `media_id`s marked `layout: "wide"`.
    pub streaming_wide_visuals: BTreeSet<String>,
    /// Live streaming HTML visual drafts keyed by `tool_call_id`.
    pub streaming_html_drafts: BTreeMap<String, HtmlVisualDraft>,
    /// True while a reply is streaming and a visual's follow-up button should offer "Add to draft".
    pub visual_follow_up_busy: bool,
    /// Live subagent snapshots for the currently streaming generation (`liveSubagents`).
    pub live_subagents: Vec<aiden_subagents::wire::SubagentRunSnapshot>,
    /// Live/retained background subagent snapshots overlaid on saved messages or shown post-turn (`backgroundSubagents`).
    pub background_subagents: Vec<aiden_subagents::wire::SubagentRunSnapshot>,
    /// Whether the Subagents capability is enabled (`subagentsEnabled`).
    pub subagents_enabled: bool,
    /// When set, settled native (`render_ui`) visuals offer "Keep in Artifacts" from their
    /// caption menu (`KeepVisualChatContext`, only for local workspace chats).
    pub keep_visual_chat_id: Option<String>,
    /// Design mode controls for the open chat (`DesignModeControlsContext`); HTML visuals offer
    /// "Send to canvas" only when `Some(c)` and `c.chat_id == self.chat_id`.
    pub design_mode: Option<DesignModeControls>,
    /// The open canvas's viewport size (`noteDesignCanvasView`), passed to `place_design_artifact`
    /// when sending an HTML visual to the canvas.
    pub design_canvas_view_size: Option<DesignCanvasViewSize>,
    /// NOTE O-peers3: `forkBeforeFirstPrompt={false}`: the chat's first prompt offers no fork
    /// (a remote chat whose whole history is loaded; its host refuses to fork before it).
    pub unforkable_first_prompt: bool,
    /// Read Aloud speaker/playback controls for the selected latest assistant response.
    pub read_aloud: Option<ReadAloudUiState>,
}

/// What the transcript reads.
pub trait TranscriptSource {
    fn transcript(&self) -> &TranscriptSnapshot;
    /// The running turn's live timeline (`chat:timeline`); `None` by default.
    fn live_timeline(&self) -> Option<&GenerationTimeline> {
        None
    }
    /// Optional monotonic revision for the transcript's content and host-provided slots
    /// (messages, streaming state, live timeline, attachment decode states, fork summary, and
    /// empty-state view).
    ///
    /// When `Some(rev)` is returned, Find in chat hashes `rev`, the query, and cheap
    /// [`TranscriptUi`] state instead of re-hashing every message's content, JSON extras, and
    /// timelines on every sync tick. Hosts returning `Some` must change `rev` whenever rendered
    /// transcript content changes.
    fn transcript_find_revision(&self) -> Option<u64> {
        None
    }
}

/// Result of `chats:htmlArtifactSrcdoc`: preview URL plus the visual's last settled height, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct HtmlArtifactPreview {
    pub src: String,
    pub height: Option<f32>,
}

/// What the transcript asks its host to do.
pub trait TranscriptActions {
    /// Runs a transcript effect (open a link, copy, load an image, fork, resume).
    fn transcript_effect(&mut self, effect: TranscriptEffect, tx: &mut Tx);
    /// Adds a quote of this chat to its next message (`textQuoteDelivery`). The host says so when no
    /// message box can take it.
    fn quote_selection(&mut self, _quote: TextQuoteInput, _tx: &mut Tx) {}
    /// Copies the whole text of a sent message's quote, and says so when that fails.
    fn copy_quoted_text(&mut self, text: &str, tx: &mut Tx) {
        self.transcript_effect(TranscriptEffect::CopyText(text.to_owned()), tx);
    }
    /// The latest failed reply's action.
    fn provider_failure_action(&mut self, message_id: &str, action: ProviderFailureAction, tx: &mut Tx);
    /// Switch model from a failure card.
    fn switch_model(&mut self, tx: &mut Tx);
    /// Retry now, from a usage-limit wait.
    fn retry_usage_limit(&mut self, _tx: &mut Tx) {}
    /// Send or queue a follow-up prompt confirmed from an inline visual.
    fn send_visual_prompt(&mut self, _text: &str, _tx: &mut Tx) {}
    /// Persist updated interactive state for a settled native (`render_ui`) visual.
    fn save_ui_visual_state(
        &mut self,
        _message_id: &str,
        _visual_id: &str,
        _state: &BTreeMap<String, serde_json::Value>,
        _tx: &mut Tx,
    ) {
    }
    /// Copy a visual's plain-text fallback to the clipboard.
    fn copy_visual_text(&mut self, text: &str, tx: &mut Tx) {
        self.transcript_effect(TranscriptEffect::CopyText(text.to_owned()), tx);
    }
    /// Start Read Aloud on the eligible latest assistant response.
    fn read_aloud_play(&mut self, _message_id: &str, _tx: &mut Tx) {}
    /// Opens a panel on the output of the running (or lately finished) command `tool_call_id` of
    /// generation `stream_id` (`chat:command-output:subscribe`). Frames that follow go to
    /// [`TranscriptUi::apply_command_output_frame`].
    fn subscribe_command_output(
        &mut self,
        _stream_id: &str,
        _tool_call_id: &str,
    ) -> crate::command_output_panel::CommandOutputSubscription {
        crate::command_output_panel::CommandOutputSubscription::unavailable()
    }
    /// Pause active Read Aloud playback.
    fn read_aloud_pause(&mut self, _tx: &mut Tx) {}
    /// Resume paused Read Aloud playback.
    fn read_aloud_resume(&mut self, _tx: &mut Tx) {}
    /// Stop active or paused Read Aloud playback.
    fn read_aloud_stop(&mut self, _tx: &mut Tx) {}
    /// Export an HTML visual (`Export <title>`).
    fn export_html_visual(&mut self, _media_id: &str, _title: &str, _tx: &mut Tx) {}
    /// Handle an artifact page's `run()` or `compose()` action button (`onAction`).
    fn artifact_ui_action(&mut self, _visual_id: &str, _action: crate::visuals::AidenUiEvaluatedAction, _tx: &mut Tx) {}
    /// Keep a settled native (`render_ui`) visual in the workspace's Artifacts panel
    /// (`workspaces:artifacts:keepVisual`). Returns `Err(reason)` if refused.
    fn keep_ui_visual(
        &mut self,
        _chat_id: &str,
        _message_id: &str,
        _visual_id: &str,
        _tx: &mut Tx,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Place an HTML visual on the workspace's design canvas (`designCanvas:placeArtifact`).
    ///
    /// Defaults to `Err(SEND_TO_CANVAS_FAILED)` so a host that exposes `design_mode` without
    /// implementing canvas placement never reports false `"Sent to the canvas."` success.
    fn place_design_artifact(
        &mut self,
        _chat_id: &str,
        _media_id: &str,
        _view_size: Option<DesignCanvasViewSize>,
        _tx: &mut Tx,
    ) -> Result<PlaceDesignArtifactResult, String> {
        Err(crate::visuals::SEND_TO_CANVAS_FAILED.to_owned())
    }
    /// Change design mode for `chat_id` (`designControls.set(enabled, source)`).
    fn set_design_mode(&mut self, _chat_id: &str, _enabled: bool, _source: DesignModeSource, _tx: &mut Tx) {}
    /// Open a subagent run in the side panel / helper chat (`onOpenSubagent`).
    fn open_subagent(&mut self, _run_id: &str, _tx: &mut Tx) {}
    /// `subagentsApi.get(chatId, runId)`: the saved snapshot behind a finished run's Findings,
    /// read when the disclosure opens. `None` means it could not be loaded.
    fn read_subagent_findings(&mut self, _run_id: &str) -> Option<aiden_subagents::wire::SubagentRunSnapshot> {
        None
    }
    /// Seed the main chat composer to follow up with a finished helper.
    fn follow_up_subagent(&mut self, _run_id: &str, _label: &str, _tx: &mut Tx) {}
    /// Whether finished helper rows offer the inline "Follow up" button.
    fn subagent_follow_up_enabled(&self) -> bool {
        false
    }
    /// `chatsApi.htmlArtifactSrcdoc(chatId, mediaId, theme)`: ask main for the preview URL (and
    /// last settled height, if any) a presented HTML visual loads. `None` means the reply comes
    /// later through [`crate::html_frame::deliver_preview`]; `Some` is the reply now. `Ok(None)` is
    /// "no longer available". Not asked when [`TranscriptHost::html_visual_unavailable`] already
    /// says why no guest page can load; the default leaves the request outstanding.
    fn html_artifact_preview(
        &mut self,
        _chat_id: &str,
        _media_id: &str,
        _theme: &serde_json::Value,
    ) -> Option<Result<Option<HtmlArtifactPreview>, String>> {
        None
    }
    /// `chatsApi.rememberHtmlArtifactHeight(chatId, mediaId, height)`: persist a visual's settled
    /// height so reopening the chat opens its frame at that height instead of growing from 160 px.
    fn remember_html_artifact_height(&mut self, _chat_id: &str, _media_id: &str, _height: u32) {}
    /// `guest.postMessage(message, "*")` to the guest page of the frame showing `media_id`.
    fn post_to_html_guest(&mut self, _media_id: &str, _message: serde_json::Value) {}
    /// The user confirmed a visual's follow-up on Aiden's own chip (`onGuestPrompt(text, mediaId)`).
    fn send_html_visual_prompt(&mut self, text: &str, _media_id: &str, tx: &mut Tx) {
        self.send_visual_prompt(text, tx);
    }
    /// The sandboxed guest page for `frame` (`<iframe sandbox="allow-scripts" src=…>`), drawn by
    /// the host's browser engine; `None` when this host cannot draw guest pages.
    fn html_guest_surface(&self, _frame: &crate::html_frame::HtmlGuestFrame) -> Option<rune::El> {
        None
    }
    /// Something a connector app's frame in `chat_id` needs (`mcpAppsApi`), answered later through
    /// [`crate::mcp_app_frame::deliver`]. The default leaves it outstanding.
    fn mcp_app_request(&mut self, _chat_id: &str, _request: crate::mcp_app_frame::McpAppRequest) {}
    /// The person confirmed a connector app's message in `chat_id` (`onPrompt`).
    fn send_mcp_app_message(&mut self, _chat_id: &str, text: &str, tx: &mut Tx) {
        self.send_visual_prompt(text, tx);
    }
    /// Open Environment → Review focused on `focus_path` with optional `highlight_paths`
    /// (`OutcomeShelf` diff pill click in `TurnDeck`).
    fn open_review_focus(&mut self, _focus_path: Option<&str>, _highlight_paths: &[String], _tx: &mut Tx) {}
    /// Show what the turn changed (`openReview("turn", { turnId })`).
    fn open_turn_diff(&mut self, _turn_id: &str, _tx: &mut Tx) {}
    /// Put the files of the turn back; the person confirmed it (`git:rollbackTurn`). The answer
    /// goes to [`TranscriptUi::set_rollback_step`].
    fn rollback_turn(&mut self, _turn_id: &str, _tx: &mut Tx) {}
    /// Copy the patch that takes the turn back; [`TranscriptUi::reverse_patch_copied`] says it is there.
    fn copy_reverse_patch(&mut self, _turn_id: &str, _tx: &mut Tx) {}
    /// Open the Environment panel's Artifacts tab (`OutcomeShelf`'s artifact pill,
    /// `showTools("artifacts")`).
    fn open_artifacts(&mut self, _tx: &mut Tx) {}
    /// Save the PDF open in the full view as a new file in Downloads.
    fn save_document(&mut self, _attachment: &Attachment, _tx: &mut Tx) {}
    /// Open a workspace file an activity row names, or show it in its folder
    /// (`environmentActions.openFile` / `revealFile`).
    fn activity_file_action(
        &mut self,
        _action: aiden_ui::components::file_actions::FileAction,
        _path: &str,
        _tx: &mut Tx,
    ) {
    }
    /// Handle an effect emitted by the in-app link opener (`LinkOpenerProvider`).
    fn link_opener_effect(&mut self, effect: aiden_browser::link_opener::LinkOpenerEffect, tx: &mut Tx) {
        match effect {
            aiden_browser::link_opener::LinkOpenerEffect::OpenExternal { url } => {
                self.transcript_effect(TranscriptEffect::OpenLink(url), tx);
            }
            aiden_browser::link_opener::LinkOpenerEffect::CopyText { text, .. } => {
                self.transcript_effect(TranscriptEffect::CopyText(text), tx);
            }
            _ => {}
        }
    }
}

/// The transcript's clock (ms); tests drive a fake one.
pub trait TranscriptClock {
    fn now_ms(&self) -> f64;
}

/// The whole host: source, actions, clock and the transcript's own view state.
pub trait TranscriptHost: TranscriptSource + TranscriptActions + TranscriptClock {
    fn transcript_ui(&self) -> &TranscriptUi;
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi;
    /// A subagent card (`group_key` = generation id, mounted in `slot_id`) came on screen or
    /// left it (`observeSubagentGroup`). Hosts with a composer pill override this to re-check it.
    fn subagent_group_visibility_changed(&mut self, group_key: &str, slot_id: &str, on: bool) {
        self.transcript_ui_mut().set_subagent_group_on_screen(group_key, slot_id, on);
    }
    /// Active chat layout style (`Classic` continuous scroll by default, opt-in `Cards` deck).
    fn chat_view_style(&self) -> aiden_theme::ChatViewStyle {
        aiden_theme::ChatViewStyle::Classic
    }
    /// Aiden's folded Reduce Motion.
    fn reduced_motion(&self) -> bool {
        false
    }
    /// NOTE O-peers8: `MessageImageActions`: whether settled replies' images offer Copy and Save,
    /// which read the chat this computer stores. `false` for another computer's chat, whose
    /// images still Expand.
    fn image_actions_offered(&self) -> bool {
        true
    }
    /// What activity rows can do with the workspace files they name (`useOptionalEnvironmentActions`):
    /// nothing where no workspace panel is beside the chat.
    fn activity_file_actions(&self) -> aiden_ui::components::file_actions::FileActionsOffer {
        aiden_ui::components::file_actions::FileActionsOffer::default()
    }
    /// The approval card slot under the live reply (features/approvals).
    fn approval_slot(&self) -> Option<rune::El> {
        None
    }
    /// Prose, code and chrome colours for the applied appearance.
    fn markdown_theme(&self) -> MarkdownTheme;
    /// Draws an SVG fence's source for Preview (Rune's rasterizer in the app).
    fn svg_drawer(&self) -> Rc<dyn Fn(&str) -> SvgDrawing> {
        Rc::new(|_| SvgDrawing::Failed)
    }
    /// A decoded image attachment.
    fn attachment_image(&self, _attachment: &Attachment) -> AttachmentImage {
        AttachmentImage::Pending
    }
    /// Whether this host can open a PDF of the chat in the full view (`inlineDocumentSource`).
    fn document_opens(&self, _attachment: &Attachment) -> bool {
        false
    }
    /// The PDF open in the full view (`<iframe src=…>`), filling its place in the dialog.
    fn document_surface(&self, _attachment: &Attachment) -> Option<rune::El> {
        None
    }
    /// Why guest HTML visuals cannot load in this build (`HtmlArtifactFrame`'s preview `error`),
    /// e.g. the browser engine that draws guest pages is not installed. `None` (the default) keeps
    /// the loading well until a preview arrives.
    fn html_visual_unavailable(&self) -> Option<String> {
        None
    }
    /// The chats on screen whose connector apps show (`McpAppsTranscriptProvider`): by default this
    /// transcript's.
    fn mcp_app_chats(&self) -> Vec<crate::mcp_app_frame::McpAppChat> {
        let snap = self.transcript();
        let chat = || crate::mcp_app_frame::McpAppChat {
            chat_id: snap.chat_id.clone(),
            accepts_messages: true,
            follow_up_busy: snap.visual_follow_up_busy,
            calls: None,
        };
        if snap.chat_id.is_empty() { Vec::new() } else { vec![chat()] }
    }
    /// What a connector app is told about this computer.
    fn mcp_app_environment(&self) -> crate::mcp_app_frame::McpAppEnvironment {
        crate::mcp_app_frame::McpAppEnvironment::default()
    }
    /// `BrowserRecordingCard` for a timeline step's `recording` recap (`BrowserRecordingRecapV1`),
    /// keyed `key`. `None` (the default) draws nothing.
    fn browser_recording_view(&self, _key: &str, _recording: &aiden_protocol::Value) -> Option<rune::El> {
        None
    }
    /// `readGenerativeUiTheme()`: the theme guests are sent (`colorScheme` + allowlisted vars).
    fn generative_ui_theme(&self) -> aiden_genui_core::html::GenerativeUiThemeTokens {
        let dark = self.markdown_theme().pal.dark;
        aiden_genui_core::html::GenerativeUiThemeTokens {
            color_scheme: if dark { "dark" } else { "light" }.to_owned(),
            ..aiden_genui_core::html::GenerativeUiThemeTokens::default()
        }
    }
    /// The window is hidden or minimized: live shimmers pause.
    fn window_hidden(&self) -> bool {
        false
    }
    /// Chrome floating over the scrollport (see [`ChromeInsets`]); none by default.
    fn chrome_insets(&self) -> ChromeInsets {
        ChromeInsets::default()
    }
    /// Whether the host reports consent to load the external Markdown image `src` in `scope`.
    /// Defaults to `false` so the view never requests image bytes before consent.
    fn transcript_image_consented(&self, _scope: &str, _src: &str) -> bool {
        false
    }
    /// An external Markdown image the host resolved for `(scope, src)` after consent.
    /// Defaults to [`aiden_markdown::ImageView::default()`] (the unconsented placeholder).
    fn transcript_image(&self, _scope: &str, _src: &str) -> aiden_markdown::ImageView {
        aiden_markdown::ImageView::default()
    }
    /// `<MessageList compact>`: Quick Chat's small window sets the rows closer (`gap-4 p-4`).
    fn compact(&self) -> bool {
        false
    }
    /// Maximum width for the centered transcript column (`None` fills the pane).
    fn chat_max_width(&self) -> Option<f32> {
        Some(crate::list::CHAT_COLUMN_MAX_W)
    }
    /// The cards a saved reply shows below its text (`message.appPanels`,
    /// `message.appProposals`). A row with cards builds
    /// every frame, so they may change without the message changing.
    fn message_cards(&self, _message: &ChatMessage) -> Vec<rune::El> {
        Vec::new()
    }
    /// Optional fork summary card anchored directly after `after_message_id` (`forkSummary`).
    fn fork_summary_slot(&self, _after_message_id: &str) -> Option<rune::El> {
        None
    }
    /// Optional cheap fingerprint for the open chat's fork-summary state, so Find in chat does not
    /// have to construct a `fork_summary_slot` element for every message on every sync tick when
    /// [`TranscriptSource::transcript_find_revision`] is `None`.
    fn fork_summary_fingerprint(&self) -> Option<u64> {
        None
    }
    /// Optional body replacement covering the transcript and footer (`ScrollArea::bodyReplacement`).
    fn body_replacement_slot(&self) -> Option<rune::El> {
        None
    }
    /// A side panel floats over the conversation (`DismissHoverSurfaces when={floating}`): the
    /// entering edge closes the transcript's open hover cards and tooltips once.
    fn floating_panel_open(&self) -> bool {
        false
    }
    /// Whether the host draws [`crate::list::window_dialogs`] itself, over its whole window.
    fn draws_window_dialogs(&self) -> bool {
        false
    }
    /// Overlays the transcript opens over its scrollport (a popover, dialog or alert dialog):
    /// rendered outside the covered subtree, in the uncovered [`crate::hover_surfaces::HoverSurfaceScope::own_surface`]
    /// the view hands it, so their own hover surfaces still show.
    fn hover_surface_slot(&self, _scope: crate::hover_surfaces::HoverSurfaceScope) -> Option<rune::El> {
        None
    }
    /// Optional empty-chat view shown inside the transcript scrollport when a chat has no rows
    /// or draft worktree send (`EmptyState` / load error in `chat-pane.tsx`). Find in chat
    /// searches it inside `[data-scroll-content]`.
    fn empty_state_slot(&self) -> Option<rune::El> {
        None
    }
    /// Optional cheap fingerprint for the empty-chat view, avoiding building `empty_state_slot`
    /// on every sync tick while Find in chat is open on an empty chat.
    fn empty_state_fingerprint(&self) -> Option<u64> {
        None
    }
}

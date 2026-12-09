//! The transcript's host traits (master plan 6.1): what it reads, what it asks for, and its
//! clock. The app's state implements them; tests use [`crate::fakes`].

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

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

/// A live or saved HTML visual item shown inline in the transcript (`ChatHtmlArtifactV1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlVisualItem {
    pub id: String,
    pub title: String,
    pub media_id: String,
    pub size: usize,
}

/// A live streaming HTML visual draft (`streamingVisualDrafts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlVisualDraft {
    pub src: String,
    pub title: Option<String>,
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
}

/// What the transcript reads.
pub trait TranscriptSource {
    fn transcript(&self) -> &TranscriptSnapshot;
    /// The running turn's live timeline (`chat:timeline`); `None` by default.
    fn live_timeline(&self) -> Option<&GenerationTimeline> {
        None
    }
}

/// What the transcript asks its host to do.
pub trait TranscriptActions {
    /// Runs a transcript effect (open a link, copy, load an image, fork, resume).
    fn transcript_effect(&mut self, effect: TranscriptEffect, tx: &mut Tx);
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
    /// Export an HTML visual (`Export <title>`).
    fn export_html_visual(&mut self, _media_id: &str, _title: &str, _tx: &mut Tx) {}
}

/// The transcript's clock (ms); tests drive a fake one.
pub trait TranscriptClock {
    fn now_ms(&self) -> f64;
}

/// The whole host: source, actions, clock and the transcript's own view state.
pub trait TranscriptHost: TranscriptSource + TranscriptActions + TranscriptClock {
    fn transcript_ui(&self) -> &TranscriptUi;
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi;
    /// Aiden's folded Reduce Motion.
    fn reduced_motion(&self) -> bool {
        false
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
    /// The chat's shared math engine (`renderer/lib/markdown-math.ts` in the app): every reply's
    /// Markdown typesets its formulas through this one engine so a re-parse hits its cache.
    /// `None` leaves formulas as typed.
    fn math_typesetter(&self) -> Option<Rc<std::cell::RefCell<aiden_markdown::math::MathTypesetter>>> {
        None
    }
    /// A decoded image attachment.
    fn attachment_image(&self, _attachment: &Attachment) -> AttachmentImage {
        AttachmentImage::Pending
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
    /// Maximum width for the centered transcript column (`None` fills the pane).
    fn chat_max_width(&self) -> Option<f32> {
        Some(crate::list::CHAT_COLUMN_MAX_W)
    }
    /// Optional fork summary card anchored directly after `after_message_id` (`forkSummary`).
    fn fork_summary_slot(&self, _after_message_id: &str) -> Option<rune::El> {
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
}

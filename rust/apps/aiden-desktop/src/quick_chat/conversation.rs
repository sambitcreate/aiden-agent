//! Quick Chat's conversation: the main window's transcript (`<MessageList compact>` in
//! `renderer/quick-chat/floating-chat-app.tsx`) over the Quick Chat window's own chat, with its
//! Markdown, message bubbles, work details and live edge.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use aiden_feature_transcript::{
    AttachmentImage, TranscriptActions, TranscriptClock, TranscriptHost, TranscriptSnapshot, TranscriptSource,
    TranscriptUi,
};
use aiden_markdown::MarkdownTheme;
use aiden_markdown::math::MathTypesetter;
use aiden_protocol::{Attachment, GenerationTimeline};
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_transcript_core::activity::{AgentActivity, AgentActivityInput, resolve_agent_activity};
use aiden_transcript_core::effects::TranscriptEffect;
use rune::{Tx, el};

use crate::app::App;
use crate::hosts::transcript::{drawn_svg, stored_attachment_image, transcript_messages, work_details_mode};
use crate::quick_chat::window::{QuickChatBridge, QuickChatMainCommand, QuickChatWindow};

/// What the running reply shows besides its words, for the chat Quick Chat has open.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveReplyDetail {
    /// The reply's reasoning.
    pub reasoning: Option<String>,
    /// Its steps (`chat:timeline`).
    pub timeline: Option<GenerationTimeline>,
    /// Images it showed.
    pub images: Vec<Attachment>,
    /// `resolveAgentActivity`: the live edge's one line.
    pub activity: Option<AgentActivity>,
}

impl LiveReplyDetail {
    /// The running reply of `chat_id`, with `waits_for_approval` for its approval card.
    pub(super) fn of(s: &App, chat_id: &str, waits_for_approval: bool) -> Option<Self> {
        let live = s.turns.live.get(chat_id)?;
        Some(Self {
            reasoning: (!live.reasoning.is_empty()).then(|| live.reasoning.clone()),
            timeline: live.live_timeline.clone(),
            images: live.displayed_images.clone(),
            // No `onRetryUsageLimit` here: a wait for a usage limit only says how long.
            activity: live
                .agent_activity(waits_for_approval, s.now())
                .map(|activity| AgentActivity { can_retry_now: None, ..activity }),
        })
    }
}

/// The conversation the window keeps: what it shows, and how it is being read.
pub(super) struct Conversation {
    snapshot: TranscriptSnapshot,
    ui: TranscriptUi,
    math: Rc<RefCell<MathTypesetter>>,
    images: Arc<rune::ImageCache>,
    thumbnails: RefCell<HashMap<String, Option<rune::Image>>>,
    drawings: Rc<RefCell<HashMap<String, rune::Image>>>,
    /// Pictures drawn as pending, until they are decoded.
    decoding: Rc<RefCell<Vec<rune::Image>>>,
    /// The copy of the chat the messages were read from: its id, time and length.
    read: Option<(String, i64, usize)>,
    /// When the transcript asked to be looked at again.
    due: Option<f64>,
}

impl Conversation {
    pub(super) fn new(bridge: &Arc<QuickChatBridge>) -> Self {
        let bridge = Arc::downgrade(bridge);
        let math = Rc::new(RefCell::new(MathTypesetter::new()));
        math.borrow_mut().load();
        Self {
            snapshot: TranscriptSnapshot::default(),
            ui: TranscriptUi::default(),
            math,
            images: Arc::new(rune::ImageCache::new(Arc::new(move || {
                if let Some(bridge) = bridge.upgrade() {
                    bridge.wake_window();
                }
            }))),
            thumbnails: RefCell::default(),
            drawings: Rc::default(),
            decoding: Rc::default(),
            read: None,
            due: None,
        }
    }

    fn picture(&self, image: rune::Image) -> AttachmentImage {
        if !image.is_ready() {
            self.decoding.borrow_mut().push(image);
            AttachmentImage::Pending
        } else if image.error().is_some() {
            AttachmentImage::Failed
        } else {
            AttachmentImage::Ready(image)
        }
    }

    fn take_decoded(&self) -> bool {
        let mut decoding = self.decoding.borrow_mut();
        let ready = decoding.iter().any(rune::Image::is_ready);
        if ready {
            decoding.clear();
        }
        ready
    }

    /// An external picture the person asked for arrived.
    fn picture_arrived(&mut self, src: &str, result: Result<rune::Image, Option<String>>) {
        self.ui.image_fetched_src(src, result);
    }
}

/// Brings the conversation up to date with the window's chat and its running reply. Returns
/// whether it needs drawing.
pub(super) fn refresh(qc: &mut QuickChatWindow, tx: &mut Tx) -> bool {
    let mut dirty = read_chat(qc);
    qc.bridge.show_chat(qc.conversation.snapshot.chat_id.clone());
    let (detail, appearance) = (qc.bridge.live_detail(), qc.bridge.appearance());
    let state = &qc.state;
    let shown = &mut qc.conversation.snapshot;
    let live = state.is_generating();
    let detail = detail.filter(|_| live).unwrap_or_default();
    // A reply that has sent nothing yet still has its line at the live edge.
    let activity = detail.activity.or_else(|| {
        live.then(|| {
            resolve_agent_activity(&AgentActivityInput {
                is_starting: true,
                pending_approval: state.approvals.pending.is_some(),
                now: qc.bridge.now() as f64,
                ..AgentActivityInput::default()
            })
        })?
    });
    let mut set = |changed: bool| dirty |= changed;
    set(replace(&mut shown.streaming_text, state.streaming_text.clone()));
    set(replace(&mut shown.streaming_reasoning, detail.reasoning));
    set(replace(&mut shown.streaming_artifacts, detail.images));
    set(replace(&mut shown.timeline, detail.timeline));
    set(replace(&mut shown.agent_activity, activity));
    set(replace(&mut shown.error, state.error.clone()));
    if let Some(appearance) = appearance {
        set(replace(&mut shown.work_details, work_details_mode(appearance.config.work_details)));
        set(replace(
            &mut shown.retain_latest_work_details,
            appearance.config.work_details_collapse_timing == aiden_theme::CollapseTiming::NextInput,
        ));
    }
    for (src, result) in qc.bridge.take_loaded_pictures() {
        qc.conversation.picture_arrived(&src, result);
        dirty = true;
    }
    dirty | qc.conversation.take_decoded() | settle(qc, tx)
}

fn replace<T: PartialEq>(slot: &mut T, next: T) -> bool {
    let changed = *slot != next;
    if changed {
        *slot = next;
    }
    changed
}

/// Reads the chat's saved messages again when the window took a newer copy of it.
fn read_chat(qc: &mut QuickChatWindow) -> bool {
    let next = qc.state.chat.as_ref().map(|chat| (chat.id.clone(), chat.updated_at, chat.messages.len()));
    if qc.conversation.read == next {
        return false;
    }
    let chat_id = next.as_ref().map(|(id, ..)| id.clone()).unwrap_or_default();
    qc.conversation.snapshot.messages =
        qc.bridge.saved_chat(&chat_id).map(|c| transcript_messages(&c)).unwrap_or_default();
    qc.conversation.snapshot.chat_id = chat_id;
    qc.conversation.read = next;
    true
}

/// The transcript's own layout effects: the reveal of new words, rows it hands over, and when it
/// wants to be looked at again (as the main window's `poll` runs them).
fn settle(qc: &mut QuickChatWindow, tx: &mut Tx) -> bool {
    fn seen(ui: &TranscriptUi) -> impl PartialEq + use<> {
        let reveal: Vec<(String, usize, usize)> =
            ui.reveal.iter().map(|(key, r)| (key.clone(), r.gate.text.len(), r.gate.flushed)).collect();
        (reveal, ui.reasoning.clone(), ui.copied.clone(), ui.handed_off.clone())
    }
    let before = seen(&qc.conversation.ui);
    let next = aiden_feature_transcript::sync_with_tx(qc, Some(tx));
    let now = qc.bridge.now() as f64;
    let mut dirty = seen(&qc.conversation.ui) != before;
    if let Some(due) = qc.conversation.due.take_if(|due| now >= *due) {
        dirty |= qc.conversation.ui.redraw_due(due, tx);
    }
    if let Some(next) = next {
        tx.wake_after(std::time::Duration::from_millis((next - now).clamp(1.0, 1_000.0) as u64));
        qc.conversation.due = Some(next);
    }
    dirty
}

/// The conversation's part of the window.
pub(super) fn view(qc: &QuickChatWindow, cx: &rune::Cx<QuickChatWindow>) -> rune::El {
    el().key("quick-chat-transcript")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(aiden_feature_transcript::view(qc, cx).grow(1.0).min_h(0.0))
}

impl TranscriptSource for QuickChatWindow {
    fn transcript(&self) -> &TranscriptSnapshot {
        &self.conversation.snapshot
    }
}

impl TranscriptActions for QuickChatWindow {
    fn transcript_effect(&mut self, effect: TranscriptEffect, tx: &mut Tx) {
        match effect {
            TranscriptEffect::CopyText(text) => tx.copy(text),
            TranscriptEffect::OpenLink(url) => {
                self.bridge.send_to_main(QuickChatMainCommand::OpenLink { url }, false);
            }
            TranscriptEffect::LoadTranscriptImage(src) => self.bridge.ask_for_picture(src),
            // `forkBeforeFirstPrompt={false}`, `storedImageActions={false}`, no `onResume`: the
            // rest is never offered here.
            _ => {}
        }
    }
    // No `providerFailureActions`: a failed reply says what happened, without buttons.
    fn provider_failure_action(&mut self, _message_id: &str, _action: ProviderFailureAction, _tx: &mut Tx) {}
    fn switch_model(&mut self, _tx: &mut Tx) {}
}

impl TranscriptClock for QuickChatWindow {
    fn now_ms(&self) -> f64 {
        self.bridge.now() as f64
    }
}

impl TranscriptHost for QuickChatWindow {
    fn transcript_ui(&self) -> &TranscriptUi {
        &self.conversation.ui
    }
    fn transcript_ui_mut(&mut self) -> &mut TranscriptUi {
        &mut self.conversation.ui
    }
    fn chat_view_style(&self) -> aiden_theme::ChatViewStyle {
        self.bridge.appearance().map(|applied| applied.config.chat_view_style).unwrap_or_default()
    }
    fn reduced_motion(&self) -> bool {
        self.bridge.appearance().is_some_and(|applied| applied.reduce_motion)
    }
    fn image_actions_offered(&self) -> bool {
        false
    }
    fn compact(&self) -> bool {
        true
    }
    fn chat_max_width(&self) -> Option<f32> {
        None
    }
    fn markdown_theme(&self) -> MarkdownTheme {
        match self.bridge.appearance() {
            Some(applied) => MarkdownTheme::new(&applied, applied.reduce_motion),
            None => MarkdownTheme::fallback(aiden_theme::Scheme::Light),
        }
    }
    fn math_typesetter(&self) -> Option<Rc<RefCell<MathTypesetter>>> {
        Some(Rc::clone(&self.conversation.math))
    }
    fn attachment_image(&self, attachment: &Attachment) -> AttachmentImage {
        let mut kept = self.conversation.thumbnails.borrow_mut();
        let image = kept.entry(attachment.id.clone()).or_insert_with(|| {
            let chats = self.bridge.chats()?;
            stored_attachment_image(&chats, &self.conversation.images, attachment)
        });
        match image.clone() {
            Some(image) => self.conversation.picture(image),
            None => AttachmentImage::Failed,
        }
    }
    fn svg_drawer(&self) -> Rc<dyn Fn(&str) -> aiden_markdown::SvgDrawing> {
        drawn_svg(&self.conversation.images, &self.conversation.drawings, &self.conversation.decoding)
    }
}

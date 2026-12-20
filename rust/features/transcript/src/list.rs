//! `MessageList` (`renderer/components/message-list.tsx`): rows with stable keys, the live reply
//! settling in place, the activity slot, callouts and the follow wiring.
//!
//! Keys (transcript.md 3.3): a sent prompt is `message:{id}`; a reply is `reply:{prompt id}`
//! (`reply:start` before any prompt). The live reply renders under the key its saved message
//! will take, so the finished reply settles without a remount; a saved reply that would collide
//! with the live row takes `~1`, `~2`… ([`plan_rows`]).
//!
//! The view is pure. [`sync`] is the TS layout effects: it advances reveal gates, remembers
//! live reasoning lines and the keys handed over, forgets state of rows that left, and returns
//! when it needs to run again. The host calls it after every snapshot change and at that time.

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_protocol::{AgentStep, Attachment, AttachmentKind, ChatMessage, ChatRole, GenerationTimeline};
use aiden_shared::provider_failure::parse_provider_failure_v1;
use aiden_transcript_core::effects::ForkPosition;
use aiden_transcript_core::presentation::{
    PresentationRow, activity_timeline_fragment, assistant_presentation_rows, is_questionnaire_step,
    live_assistant_presentation_rows,
};
use aiden_transcript_core::reveal::RevealGateInput;
use aiden_transcript_core::steps::reasoning_activity_label;
use aiden_transcript_core::timeline::{has_active_thinking_step, is_tool_step, questionnaire};
use aiden_transcript_core::work_details::latest_work_details_start;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{Cx, El, GrowthSpec, ScrollSpec, col, row};

use aiden_transcript_core::activity::{
    AgentActivity, live_presentation_activity_visibility, resolve_visible_agent_activity,
};

use crate::activity_feed::{self, FeedModel};
use crate::bubble::{self, ForkOffer};
use crate::callouts;
use crate::follow::ScrollPadding;
use crate::host::{AttachmentImage, TranscriptHost, TranscriptSnapshot, TranscriptSource};
use crate::image_generation::ImageGenerationSlot;
use crate::reasoning::{self, ReasoningProps};
use crate::recap;
use crate::reveal::reveal_source;
use crate::strings::SCROLL_TO_BOTTOM;
use crate::ui::TranscriptUi;

/// The transcript's root key.
pub const TRANSCRIPT_KEY: &str = "transcript";
/// `--scroll-fade-size` of `.scroll-edge-mask` (styles.css).
pub const SCROLL_EDGE_FADE: f32 = 14.0;

/// The scrollport's key (`Tx::scroll_to_bottom` target).
pub const SCROLL_KEY: &str = "transcript-scroll";
/// The row stack's key.
pub const STACK_KEY: &str = "transcript-stack";
/// `--chat-content-max-width: 52rem`.
pub const CHAT_COLUMN_MAX_W: f32 = 832.0;
/// The jump button shows this far from the end (`scroll-follow.ts`, idle threshold).
pub const JUMP_THRESHOLD: f32 = 80.0;
/// The row list's key: a virtual growth stack at every length, so crossing a length never
/// reparents and remounts the rows (TS defers layout of all but the last 32 messages).
pub const ROWS_KEY: &str = "transcript-rows";
/// A row's height before it is measured: `.transcript-settled-contained`'s
/// `contain-intrinsic-size: auto 200px`, the size Chromium gives a deferred row it skipped.
///
/// The mounted window keeps Rune's default overscan (2 viewports) with its 32-row floor at the
/// end, which is TS's `deferOffscreenLayout` rule (all but the last 32 messages deferred).
/// Chromium lays a deferred row out only within 150% of the viewport, but Rune 15041b2's
/// `El::virtual_overscan` drops the pinned 32-row floor and never refills a pinned window, so a
/// long chat mounts a few more offscreen rows than React does.
pub const ESTIMATED_ROW_HEIGHT: f32 = 200.0;

/// `clamp(1rem, 50% - cap / 2 + 6rem, 6rem)`: the column's inline padding at `width`.
/// When `max_width` is `None` (`Full`), CSS `.aiden-dock-inset` narrows against Default's `52rem`.
pub fn column_gutter_for(width: f32, max_width: Option<f32>) -> f32 {
    if !width.is_finite() {
        return 16.0;
    }
    let cap = max_width.filter(|w| w.is_finite() && *w > 0.0).unwrap_or(CHAT_COLUMN_MAX_W);
    (width / 2.0 - cap / 2.0 + 96.0).clamp(16.0, 96.0)
}

/// `clamp(1rem, 50% - 26rem + 6rem, 6rem)`: the column's inline padding at `width`.
pub fn column_gutter(width: f32) -> f32 {
    column_gutter_for(width, Some(CHAT_COLUMN_MAX_W))
}

/// One transcript row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowSlot {
    /// `messages[index]`.
    Message { index: usize, key: String },
    /// The live reply.
    Live { key: String },
}

impl RowSlot {
    pub fn key(&self) -> &str {
        match self {
            RowSlot::Message { key, .. } | RowSlot::Live { key } => key,
        }
    }
}

/// The rows and the bookkeeping [`sync`] keeps between frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowPlan {
    pub rows: Vec<RowSlot>,
    /// A reply streams (text, reasoning or a timeline).
    pub live_visible: bool,
    /// The live row's base and key.
    pub live_key: Option<(String, String)>,
    /// The prompt the live run started from.
    pub prompt_id: Option<String>,
    /// The saved message the live row stands in for.
    pub settling: Option<String>,
    pub settled_reply_keys: BTreeSet<String>,
    /// `latestWorkDetailsStart`.
    pub latest_exchange_start: usize,
}

fn reply_row_key(previous: Option<&ChatMessage>) -> String {
    format!("reply:{}", previous.map_or("start", |m| m.id.as_str()))
}

fn transcript_row_key(message: &ChatMessage, previous: Option<&ChatMessage>) -> String {
    if message.role == ChatRole::Assistant { reply_row_key(previous) } else { format!("message:{}", message.id) }
}

fn role_str(role: &ChatRole) -> &'static str {
    match role {
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::System => "system",
    }
}

/// The running turn's live timeline from [`TranscriptSource::live_timeline`], falling back to
/// [`TranscriptSnapshot::timeline`] when unset.
pub fn resolved_live_timeline<H: TranscriptSource + ?Sized>(host: &H) -> Option<&GenerationTimeline> {
    host.live_timeline().or_else(|| host.transcript().timeline.as_ref())
}

/// Whether a reply streams (`streamingRowVisible`).
pub fn live_visible_with_timeline(snap: &TranscriptSnapshot, timeline: Option<&GenerationTimeline>) -> bool {
    timeline.is_some()
        || !snap.streaming_artifacts.is_empty()
        || snap.streaming_reasoning.as_deref().is_some_and(|r| !r.is_empty())
        || snap.streaming_text.as_deref().is_some_and(|t| !t.is_empty())
        || (snap.subagents_enabled && !snap.live_subagents.is_empty())
}

/// Whether a reply streams (`streamingRowVisible`).
pub fn live_visible(snap: &TranscriptSnapshot) -> bool {
    live_visible_with_timeline(snap, snap.timeline.as_ref())
}

/// The rows and their keys for `snap`, given what `ui` held at the last [`sync`].
pub fn plan_rows(snap: &TranscriptSnapshot, ui: &TranscriptUi) -> RowPlan {
    plan_rows_with_timeline(snap, snap.timeline.as_ref(), ui)
}

/// [`plan_rows`] with an explicit live `timeline` (from [`TranscriptSource::live_timeline`]).
pub fn plan_rows_with_timeline(
    snap: &TranscriptSnapshot,
    timeline: Option<&GenerationTimeline>,
    ui: &TranscriptUi,
) -> RowPlan {
    let messages = &snap.messages;
    let visible = live_visible_with_timeline(snap, timeline);
    let settling = if visible { snap.persisted_handoff_message_id.clone() } else { None };
    let settling_index = settling.as_ref().and_then(|id| messages.iter().position(|m| &m.id == id));
    let live_run = ui
        .live_run
        .as_ref()
        .filter(|(_, handoff)| visible && handoff.as_ref().is_none_or(|h| Some(h) == settling.as_ref()));
    let started_from = live_run.and_then(|(prompt, _)| messages.iter().find(|m| &m.id == prompt));
    let prompt = started_from.or_else(|| match settling_index {
        Some(i) => i.checked_sub(1).and_then(|p| messages.get(p)),
        None => messages.last(),
    });
    let mut rows = Vec::with_capacity(messages.len() + 1);
    let mut settled_reply_keys = BTreeSet::new();
    let mut previous: Option<&ChatMessage> = None;
    let mut settled_keys = Vec::with_capacity(messages.len());
    for message in messages {
        if Some(&message.id) != settling.as_ref() {
            let key = ui.handed_off.get(&message.id).cloned().unwrap_or_else(|| transcript_row_key(message, previous));
            if message.role == ChatRole::Assistant {
                settled_reply_keys.insert(key.clone());
            }
            settled_keys.push(Some(key));
        } else {
            settled_keys.push(None);
        }
        previous = Some(message);
    }
    let live_key = visible.then(|| {
        let base = reply_row_key(prompt);
        let held = ui.live_key.as_ref().filter(|(b, k)| *b == base && !settled_reply_keys.contains(k));
        let key = match held {
            Some((_, k)) => k.clone(),
            None => {
                let mut key = base.clone();
                let mut n = 1;
                while ui.settled_reply_keys.contains(&key) || settled_reply_keys.contains(&key) {
                    key = format!("{base}~{n}");
                    n += 1;
                }
                key
            }
        };
        (base, key)
    });
    for (index, key) in settled_keys.into_iter().enumerate() {
        match key {
            Some(key) => rows.push(RowSlot::Message { index, key }),
            None => {
                if let Some((_, live)) = &live_key {
                    rows.push(RowSlot::Live { key: live.clone() });
                }
            }
        }
    }
    if settling_index.is_none()
        && let Some((_, live)) = &live_key
    {
        rows.push(RowSlot::Live { key: live.clone() });
    }
    RowPlan {
        rows,
        live_visible: visible,
        live_key,
        prompt_id: prompt.map(|m| m.id.clone()),
        settling,
        settled_reply_keys,
        latest_exchange_start: latest_work_details_start(messages.iter().map(|m| role_str(&m.role))),
    }
}

/// The live reply's inputs.
struct Live<'a> {
    complete: bool,
    reduced: bool,
    ui: &'a TranscriptUi,
}

/// One reply's content: what `AssistantResponse` takes.
struct Reply<'a> {
    row_key: &'a str,
    message_id: Option<&'a str>,
    scope: String,
    content: &'a str,
    timeline: Option<&'a GenerationTimeline>,
    reasoning: &'a str,
    attachments: &'a [Attachment],
    /// The message's own attachments (`message.attachments`), for its native visuals' `<Image>`.
    visual_attachments: &'a [Attachment],
    ui_visuals: &'a [aiden_genui_core::aiden_ui::ChatUiVisualV1],
    ui_drafts: &'a BTreeMap<String, aiden_genui_core::aiden_ui::ChatUiVisualV1>,
    html_visuals: &'a [crate::host::HtmlVisualItem],
    html_placements: &'a BTreeMap<String, String>,
    html_wide: &'a BTreeSet<String>,
    html_drafts: &'a BTreeMap<String, crate::host::HtmlVisualDraft>,
    /// NOTE O-peers8: `imagePlacements`: image attachment id → the call that produced it.
    image_placements: BTreeMap<String, String>,
    /// The settled message whose `TurnFooter` follows the actions, built after they are painted.
    footer: Option<&'a ChatMessage>,
    fork: Option<ForkOffer>,
    retain: bool,
    /// `Some` while it streams.
    live: Option<Live<'a>>,
    /// Subagent chips for this reply (reference + live/background snapshots), when enabled.
    subagents: Option<ReplySubagents<'a>>,
    /// Read Aloud controls for the selected latest assistant response tail.
    read_aloud: Option<&'a crate::host::ReadAloudUiState>,
}

struct ReplySubagents<'a> {
    reference: Option<aiden_subagents::wire::SubagentMessageReferenceV1>,
    runs: &'a [aiden_subagents::wire::SubagentRunSnapshot],
}

/// The `subagent` tool call that started a reply's subagents; their card stands for it.
fn is_subagent_launch_step(step: &AgentStep) -> bool {
    matches!(step, AgentStep::Tool(tool) if tool.tool_name == "subagent")
}

fn reasoning_key(row_key: &str, part: &str) -> String {
    format!("{row_key}-{part}")
}

fn text_doc_key(row_key: &str, part: &str) -> String {
    format!("{row_key}-{part}")
}

/// `imagePlacements` on a saved reply (`parseChatImagePlacements`, as the mapper and store write
/// it): the first call per attachment. Replies saved before every image recorded its call pair
/// them only when the pairing is unambiguous (`withInferredImagePlacements`).
fn image_placements(message: &ChatMessage) -> BTreeMap<String, String> {
    let mut saved: Vec<(String, String)> = Vec::new();
    for entry in message.extra.get("imagePlacements").and_then(|v| v.as_array()).into_iter().flatten() {
        if let (Some(attachment), Some(call)) =
            (entry.get("attachmentId").and_then(|v| v.as_str()), entry.get("toolCallId").and_then(|v| v.as_str()))
            && !saved.iter().any(|(id, _)| id == attachment)
        {
            saved.push((attachment.to_owned(), call.to_owned()));
        }
    }
    let attachments = message.attachments.as_deref().unwrap_or(&[]);
    let unplaced = |a: &Attachment| a.kind == AttachmentKind::Image && !saved.iter().any(|(id, _)| *id == a.id);
    // Most replies have every image placed: only an unplaced one is worth the conversion.
    if message.timeline.is_some()
        && attachments.iter().any(unplaced)
        && let Some(timeline) = message.timeline.as_ref().and_then(|t| aiden_json::to_value(t).ok())
    {
        let images: Vec<aiden_json::Value> = attachments
            .iter()
            .filter(|a| a.kind == AttachmentKind::Image)
            .map(|a| {
                let mut image = aiden_json::Object::new();
                image.insert("id", a.id.as_str().into());
                image.insert("kind", "image".into());
                aiden_json::Value::Object(image)
            })
            .collect();
        saved = aiden_chats::with_inferred_image_placements(Some(&timeline), &images, &saved);
    }
    saved.into_iter().collect()
}

/// The media of one place in a reply: `generate_image` placeholders, then images.
#[derive(Default)]
struct ReplyMedia {
    placeholders: Vec<ImageGenerationSlot>,
    images: Vec<Attachment>,
}

/// `imageGenerationRowSlots`: each placeholder and image placed at the activity row holding the
/// call that produced it, the rest trailing the reply.
fn image_row_slots(
    rows: Option<&[PresentationRow]>,
    slots: Vec<ImageGenerationSlot>,
    attachments: &[Attachment],
    placements: &BTreeMap<String, String>,
) -> (BTreeMap<String, ReplyMedia>, ReplyMedia) {
    let mut row_key_by_call: BTreeMap<&str, &str> = BTreeMap::new();
    for row in rows.unwrap_or_default() {
        if let PresentationRow::Activity { key, steps, .. } = row {
            for step in steps {
                if let AgentStep::Tool(tool) = step {
                    row_key_by_call.insert(tool.tool_call_id.as_str(), key.as_str());
                }
            }
        }
    }
    let mut by_row_key: BTreeMap<String, ReplyMedia> = BTreeMap::new();
    let mut trailing = ReplyMedia::default();
    for slot in slots {
        match row_key_by_call.get(slot.tool_call_id.as_str()) {
            Some(row_key) => by_row_key.entry((*row_key).to_owned()).or_default().placeholders.push(slot),
            None => trailing.placeholders.push(slot),
        }
    }
    for attachment in attachments {
        match placements.get(&attachment.id).and_then(|call| row_key_by_call.get(call.as_str())) {
            Some(row_key) => by_row_key.entry((*row_key).to_owned()).or_default().images.push(attachment.clone()),
            None => trailing.images.push(attachment.clone()),
        }
    }
    (by_row_key, trailing)
}

/// `AssistantResponse`: chronological rows when the timeline places them, else the
/// activity-first layout; one action row closes the turn.
///
/// Find-in-chat paints each visible piece as it is built ([`FindPaint`]); a footer's words are
/// `a11y_hidden`, so they are attached without ever being searched.
fn reply_view<H: TranscriptHost + 'static>(
    host: &H,
    reply: Reply<'_>,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> Vec<El> {
    let snap = host.transcript();
    let ui = host.transcript_ui();
    let streaming = reply.live.is_some();
    let complete = reply.live.as_ref().is_none_or(|l| l.complete);
    let running = streaming && !complete;
    let paused = host.window_hidden() || ui.far;
    let rows = if streaming {
        live_assistant_presentation_rows(reply.content, reply.timeline, reply.reasoning)
    } else {
        assistant_presentation_rows(reply.content, reply.timeline, reply.reasoning)
    };
    let row_key = reply.row_key;
    let retain = reply.retain || running;
    let mut out: Vec<El> = Vec::new();
    let text_row = |part: &str, content: &str, closed: bool| -> El {
        let doc = text_doc_key(row_key, part);
        let source = match &reply.live {
            Some(live) => {
                let gate = live.ui.reveal.get(&doc).map(|r| &r.gate);
                reveal_source(content, gate, live.complete, closed, live.reduced, 0)
            }
            None => crate::reveal::RevealSource { source: content.to_owned(), fading: false },
        };
        let doc_el = col().key(format!("{doc}-wrap")).w_full().min_w(0.0).child(bubble::assistant_text(
            host,
            &doc,
            &reply.scope,
            &source.source,
            source.fading,
            theme,
        ));
        crate::chat_find_bar::painted(find, doc_el)
    };
    let sticky_top = ui.sticky_top.get();
    let feed = |key: String, timeline: Option<&GenerationTimeline>| -> Option<El> {
        let choice = ui.activity_choice.get(&key).copied();
        FeedModel::new(timeline, snap.work_details, retain, choice).map(|m| {
            let lives = (m.disclosure && m.open).then(|| ui.sticky_lives_for(&key));
            activity_feed::view_with_find_and_sticky::<H>(&key, &m, paused, theme, find, sticky_top, lives.as_ref())
        })
    };
    let reasoning_row = |key: String, content: &str, active: bool, label: &str| -> El {
        let r_ui = ui.reasoning(&key);
        let props = ReasoningProps { key: &key, content, streaming: active, active, label, paused };
        let lives = (r_ui.phase == aiden_transcript_core::reasoning::ReasoningDisclosurePhase::Open)
            .then(|| ui.sticky_lives_for(&key));
        reasoning::view_with_find_and_sticky::<H>(&props, &r_ui, theme, find, sticky_top, lives.as_ref())
    };
    let ui_slots = aiden_transcript_core::ui_visual_transcript::ui_visual_slots(
        rows.as_deref(),
        reply.ui_visuals,
        reply.ui_drafts,
    );
    let html_slots = crate::visuals::html_visual_slots(
        rows.as_deref(),
        reply.html_visuals,
        reply.html_placements,
        reply.html_drafts,
    );
    // Settled replies' stored images get Copy and Save (`MessageImageActions`).
    let image_chat = (!streaming && host.image_actions_offered())
        .then(|| host.transcript().chat_id.as_str())
        .filter(|id| !id.is_empty());
    // Only a live reply shows placeholders; an image one is revealing is not in the grid too.
    let generating = if streaming {
        crate::image_generation::reconcile(
            &ui.image_slots,
            crate::image_generation::SlotsInput {
                timeline: reply.timeline,
                attachments: reply.attachments,
                placements: &reply.image_placements,
                now: host.now_ms(),
            },
        )
    } else {
        crate::image_generation::Slots::default()
    };
    let shown: Vec<Attachment> =
        reply.attachments.iter().filter(|a| !generating.hidden_attachment_ids.contains(&a.id)).cloned().collect();
    let (row_media, trailing_media) =
        image_row_slots(reply.timeline.and(rows.as_deref()), generating.slots, &shown, &reply.image_placements);
    let media_at = |key: &str, media: &ReplyMedia| -> Vec<El> {
        let mut views: Vec<El> = media
            .placeholders
            .iter()
            .map(|slot| crate::image_generation::view(host, row_key, slot, paused, theme))
            .collect();
        views.extend(
            crate::attachments::view(host, key, &media.images, false, image_chat, theme)
                .map(|images| crate::chat_find_bar::painted(find, images)),
        );
        views
    };
    let render_subagents = |slot_id: &str| -> Option<El> {
        let sub = reply.subagents.as_ref()?;
        crate::subagent_chips::view::<H>(
            host,
            crate::subagent_chips::SubagentChipsProps {
                reference: sub.reference.as_ref(),
                runs: sub.runs,
                post_turn: false,
                slot_id,
            },
            theme,
        )
    };
    let has_subagent_card = reply.subagents.is_some();
    match (rows, reply.timeline) {
        (Some(rows), Some(timeline)) => {
            let count = rows.len();
            let subagent_activity_key = rows.iter().find_map(|r| match r {
                PresentationRow::Activity { key, steps, .. } if steps.iter().any(is_subagent_launch_step) => {
                    Some(key.as_str())
                }
                _ => None,
            });
            if has_subagent_card && subagent_activity_key.is_none() {
                out.extend(render_subagents("lead"));
            }
            for (i, presentation) in rows.iter().enumerate() {
                match presentation {
                    PresentationRow::Reasoning { key, content, step } => {
                        let active = running && step.finished_at.is_none();
                        let fragment = activity_timeline_fragment(timeline, &[AgentStep::Thinking(step.clone())]);
                        let label = reasoning_activity_label(Some(&fragment), active);
                        out.push(reasoning_row(reasoning_key(row_key, key), content, active, &label));
                    }
                    PresentationRow::Questionnaire { key, step } => {
                        if let Some(r) = questionnaire(step)
                            .and_then(aiden_composer_core::ask_user_question::parse_ask_user_question_recap)
                        {
                            out.push(crate::chat_find_bar::painted(
                                find,
                                recap::view(&format!("{row_key}-{key}"), &r, theme),
                            ));
                        }
                    }
                    PresentationRow::Activity { key, steps, .. } => {
                        let visible_steps: Vec<AgentStep> = if has_subagent_card {
                            steps.iter().filter(|s| !is_subagent_launch_step(s)).cloned().collect()
                        } else {
                            steps.clone()
                        };
                        if !visible_steps.is_empty() {
                            let fragment = activity_timeline_fragment(timeline, &visible_steps);
                            out.extend(feed(format!("{row_key}-{key}"), Some(&fragment)));
                        }
                        if let Some(drafts) = html_slots.drafts_by_row_key.get(key) {
                            for (call_id, draft) in drafts {
                                out.push(crate::visuals::html_draft_view::<H>(
                                    host,
                                    call_id,
                                    draft,
                                    theme,
                                    host.now_ms() / 1000.0,
                                ));
                            }
                        }
                        if let Some(items) = html_slots.by_row_key.get(key) {
                            for item in items {
                                let is_wide = reply.html_wide.contains(&item.media_id);
                                out.push(crate::visuals::html_visual_view::<H>(host, item, is_wide, theme));
                            }
                        }
                        // Images sit at their producing call's row (`imageGenerationRowSlots`).
                        if let Some(media) = row_media.get(key) {
                            out.extend(media_at(&format!("{row_key}-{key}"), media));
                        }
                        if let Some(visuals) = ui_slots.by_row_key.get(key) {
                            for visual in visuals {
                                out.push(crate::visuals::native_visual_view::<H>(
                                    host,
                                    reply.message_id,
                                    visual,
                                    false,
                                    reply.visual_attachments,
                                    theme,
                                ));
                            }
                        }
                        if let Some(drafts) = ui_slots.drafts_by_row_key.get(key) {
                            for draft in drafts {
                                out.push(crate::visuals::native_visual_view::<H>(
                                    host,
                                    reply.message_id,
                                    draft,
                                    true,
                                    &[],
                                    theme,
                                ));
                            }
                        }
                        if has_subagent_card && subagent_activity_key == Some(key.as_str()) {
                            out.extend(render_subagents(key));
                        }
                    }
                    PresentationRow::Text { key, content, .. } => out.push(text_row(key, content, i + 1 < count)),
                    PresentationRow::Extraction { key, step } => {
                        if let Some(recap) = aiden_transcript_core::timeline::extraction(step)
                            .and_then(crate::web_extract_recap::parse_recap_value)
                        {
                            out.push(crate::chat_find_bar::painted(
                                find,
                                crate::web_extract_recap::view(&format!("{row_key}-{key}"), &recap, theme),
                            ));
                        }
                    }
                    PresentationRow::Recording { key, step } => {
                        if let Some(recording) = aiden_transcript_core::timeline::recording(step)
                            && let Some(card) = host.browser_recording_view(&format!("{row_key}-{key}"), recording)
                        {
                            out.push(crate::chat_find_bar::painted(find, card));
                        }
                    }
                }
            }
        }
        _ => {
            let activity = reply.timeline.and_then(|t| {
                let steps: Vec<AgentStep> = t
                    .steps
                    .iter()
                    .filter(|s| {
                        is_tool_step(s)
                            && !is_questionnaire_step(s)
                            && !(has_subagent_card && is_subagent_launch_step(s))
                    })
                    .cloned()
                    .collect();
                (!steps.is_empty()).then(|| activity_timeline_fragment(t, &steps))
            });
            out.extend(feed(format!("{row_key}-activity"), activity.as_ref()));
            if let Some(t) = reply.timeline {
                // `timeline.steps.filter(isRecordingStep)`: each recording's card under the feed.
                for step in &t.steps {
                    if let AgentStep::Tool(tool) = step
                        && let Some(recording) = aiden_transcript_core::timeline::recording(tool)
                        && let Some(card) =
                            host.browser_recording_view(&format!("{row_key}-recording-{}", tool.id), recording)
                    {
                        out.push(crate::chat_find_bar::painted(find, card));
                    }
                }
                for step in t.steps.iter().filter(|s| is_questionnaire_step(s)) {
                    if let AgentStep::Tool(tool) = step
                        && let Some(r) = questionnaire(tool)
                            .and_then(aiden_composer_core::ask_user_question::parse_ask_user_question_recap)
                    {
                        out.push(crate::chat_find_bar::painted(
                            find,
                            recap::view(&format!("{row_key}-questionnaire-{}", tool.id), &r, theme),
                        ));
                    }
                }
            }
            if has_subagent_card {
                out.extend(render_subagents("fallback"));
            }
            if !reply.reasoning.is_empty() {
                let active = running
                    && (has_active_thinking_step(reply.timeline)
                        || (reply.timeline.is_none() && reply.content.is_empty()));
                let label = reasoning_activity_label(reply.timeline, active);
                out.push(reasoning_row(reasoning_key(row_key, "reasoning"), reply.reasoning, active, &label));
            }
            if !reply.content.is_empty() {
                out.push(text_row("text-0", reply.content, false));
            }
        }
    }
    for item in &html_slots.trailing {
        let is_wide = reply.html_wide.contains(&item.media_id);
        out.push(crate::visuals::html_visual_view::<H>(host, item, is_wide, theme));
    }
    for visual in &ui_slots.trailing {
        out.push(crate::visuals::native_visual_view::<H>(
            host,
            reply.message_id,
            visual,
            false,
            reply.visual_attachments,
            theme,
        ));
    }
    out.extend(media_at(row_key, &trailing_media));
    let actions_key = format!("{row_key}-actions");
    let copied = ui.copied.as_ref().is_some_and(|(k, _)| *k == format!("{actions_key}-copy"));
    let fork = if streaming { None } else { reply.fork.as_ref() };
    let footer = reply.footer.map(|m| (format!("{row_key}-footer"), m));
    if !reply.content.is_empty() {
        out.push(bubble::message_actions_with_read_aloud::<H>(
            host,
            &actions_key,
            reply.content,
            running,
            footer.as_ref().map(|(k, m)| (k.as_str(), *m)),
            fork,
            copied,
            if running { None } else { reply.read_aloud },
            theme,
            find,
        ));
    } else if fork.is_some() {
        let footer = footer.as_ref().map(|(k, m)| (k.as_str(), *m));
        out.push(bubble::message_actions_with_read_aloud::<H>(
            host,
            &actions_key,
            "",
            false,
            footer,
            fork,
            false,
            None,
            theme,
            find,
        ));
    } else if let Some(footer) = footer.and_then(|(k, m)| bubble::turn_footer_with_find(&k, m, theme, find)) {
        out.push(footer);
    }
    out
}

fn fork_offer(
    snap: &TranscriptSnapshot,
    message: &ChatMessage,
    summary_rows: Option<&std::collections::HashSet<String>>,
) -> Option<ForkOffer> {
    if !snap.can_fork || message.role == ChatRole::System || message.extra.contains_key("notice") {
        return None;
    }
    if snap.unforkable_first_prompt
        && snap.messages.iter().find(|m| m.role == ChatRole::User).is_some_and(|first| first.id == message.id)
    {
        return None;
    }
    let position = if message.role == ChatRole::User { ForkPosition::Before } else { ForkPosition::At };
    let can_summarize = summary_rows.is_some_and(|rows| rows.contains(&message.id));
    Some(ForkOffer {
        message_id: message.id.clone(),
        position,
        busy_reason: snap.fork_busy_reason.clone(),
        can_summarize,
    })
}

/// One saved message's row.
fn settled_row<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    index: usize,
    key: &str,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let snap = host.transcript();
    let message = &snap.messages[index];
    let scope = format!("{}:{key}", snap.chat_id);
    let summary_rows =
        snap.can_fork_with_summary.then(|| aiden_transcript_core::chat_copy_view::fork_summary_rows(&snap.messages));
    let offer = fork_offer(snap, message, summary_rows.as_ref());
    let mut row_el = col().key(key.to_owned()).w_full().min_w(0.0).gap(12.0);
    match message.role {
        ChatRole::Assistant => {
            let attachments = crate::attachments::attachments_shown_with_visuals(message);
            let live_ui_ids: BTreeSet<&str> = snap.streaming_ui_visuals.iter().map(|v| v.id.as_str()).collect();
            let streaming_visible = snap.streaming_text.is_some()
                || snap.streaming_reasoning.is_some()
                || !snap.streaming_ui_visuals.is_empty()
                || !snap.streaming_ui_drafts.is_empty()
                || !snap.streaming_html_artifacts.is_empty()
                || !snap.streaming_html_drafts.is_empty();
            let ui_visuals: Vec<_> = crate::visuals::parse_message_ui_visuals(message)
                .into_iter()
                .filter(|v| !streaming_visible || !live_ui_ids.contains(v.id.as_str()))
                .collect();
            let live_html_media_ids: BTreeSet<&str> =
                snap.streaming_html_artifacts.iter().map(|a| a.media_id.as_str()).collect();
            let (raw_html_visuals, html_placements, html_wide) = crate::visuals::parse_message_html_visuals(message);
            let html_visuals: Vec<_> = raw_html_visuals
                .into_iter()
                .filter(|a| !streaming_visible || !live_html_media_ids.contains(a.media_id.as_str()))
                .collect();
            let empty_ui_drafts = BTreeMap::new();
            let empty_html_drafts = BTreeMap::new();
            let footer = Some(message);
            let subagents = snap
                .subagents_enabled
                .then(|| aiden_transcript_core::subagent_view::parse_message_subagent_reference(message))
                .flatten()
                .map(|reference| ReplySubagents { reference: Some(reference), runs: &snap.background_subagents });
            let reply = Reply {
                row_key: key,
                message_id: Some(message.id.as_str()),
                scope,
                content: message.content.as_str(),
                timeline: message.timeline.as_ref(),
                reasoning: message.reasoning.as_ref().map_or("", |r| r.as_str()),
                attachments: &attachments,
                visual_attachments: message.attachments.as_deref().unwrap_or(&[]),
                ui_visuals: &ui_visuals,
                ui_drafts: &empty_ui_drafts,
                html_visuals: &html_visuals,
                html_placements: &html_placements,
                html_wide: &html_wide,
                html_drafts: &empty_html_drafts,
                image_placements: image_placements(message),
                footer,
                fork: offer.clone(),
                retain: snap.retain_latest_work_details && index >= plan.latest_exchange_start,
                live: None,
                subagents,
                read_aloud: snap.read_aloud.as_ref().filter(|ra| ra.message_id == message.id),
            };
            row_el = row_el.hover_group().children(reply_view(host, reply, theme, find));
            if let Some(failure) = parse_provider_failure_v1(message.provider_failure.as_ref()) {
                row_el = row_el.child(crate::chat_find_bar::painted(
                    find,
                    callouts::provider_failure::<H>(
                        &format!("{key}-failure"),
                        &message.id,
                        &failure,
                        snap.failure_actions.as_ref(),
                        theme,
                    ),
                ));
            }
        }
        // NOTE S-final2: a follow-up notice shows as `AgentNoticeCard` in place of the bubble.
        ChatRole::User if let Some(notice) = crate::notice_card::parse_notice(message) => {
            row_el = row_el.child(crate::notice_card::notice_card(host, key, message, &notice, theme));
        }
        ChatRole::User => {
            row_el =
                row_el.child(bubble::user_message_with_find(host, key, message, offer.as_ref(), true, theme, find));
            if let Some(blocked) = &message.hook_blocked {
                row_el = row_el.child(crate::chat_find_bar::painted(
                    find,
                    callouts::hook_blocked(&format!("{key}-hook-blocked"), blocked.reason.as_str(), theme),
                ));
            }
        }
        ChatRole::System => {
            row_el = row_el.child(crate::chat_find_bar::painted(
                find,
                bubble::assistant_text(host, &format!("{key}-text-0"), &scope, message.content.as_str(), false, theme),
            ));
        }
    }
    if let Some(offer) = offer {
        let menu_message_id = offer.message_id;
        let position = offer.position;
        let can_summarize = offer.can_summarize;
        let anchor_key = format!("{key}-fork-menu-anchor");
        let menu_anchor = anchor_key.clone();
        row_el = row_el.on_secondary_press_local(move |h: &mut H, at: rune::PointerEvent, tx: &mut rune::Tx| {
            h.transcript_ui_mut().fork_context_menu = Some(crate::ui::ForkContextMenu {
                message_id: menu_message_id.clone(),
                position,
                can_summarize,
                anchor_key: menu_anchor.clone(),
                x: at.x,
                y: at.y,
                highlighted: Some(0),
            });
            tx.focus(FORK_CONTEXT_MENU_KEY, false);
        });
        if let Some(ctx) = host.transcript_ui().fork_context_menu.as_ref().filter(|c| c.anchor_key == anchor_key) {
            row_el = row_el.child(rune::el().key(anchor_key).absolute(ctx.x, ctx.y).size(0.0, 0.0));
        }
    }
    if let Some(card) = host.fork_summary_slot(&message.id) {
        row_el = row_el.child(crate::chat_find_bar::painted(find, card));
    }
    row_el
}

/// The live reply's row, under the key its saved message will take.
fn live_row<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    key: &str,
    timeline: Option<&GenerationTimeline>,
    theme: &MarkdownTheme,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> El {
    let snap = host.transcript();
    let settling_index = plan.settling.as_ref().and_then(|id| snap.messages.iter().position(|m| &m.id == id));
    let reply = Reply {
        row_key: key,
        message_id: None,
        scope: format!("{}:{key}", snap.chat_id),
        content: snap.streaming_text.as_deref().unwrap_or(""),
        timeline,
        reasoning: snap.streaming_reasoning.as_deref().unwrap_or(""),
        attachments: &snap.streaming_artifacts,
        visual_attachments: &[],
        ui_visuals: &snap.streaming_ui_visuals,
        ui_drafts: &snap.streaming_ui_drafts,
        html_visuals: &snap.streaming_html_artifacts,
        html_placements: &snap.streaming_html_placements,
        html_wide: &snap.streaming_wide_visuals,
        html_drafts: &snap.streaming_html_drafts,
        image_placements: snap.streaming_artifact_placements.clone(),
        footer: None,
        fork: None,
        retain: snap.retain_latest_work_details && settling_index.is_none_or(|i| i >= plan.latest_exchange_start),
        live: Some(Live { complete: snap.stream_complete, reduced: host.reduced_motion(), ui: host.transcript_ui() }),
        subagents: (snap.subagents_enabled && !snap.live_subagents.is_empty())
            .then_some(ReplySubagents { reference: None, runs: &snap.live_subagents }),
        read_aloud: None,
    };
    col().key(key.to_owned()).w_full().min_w(0.0).gap(12.0).hover_group().children(reply_view(host, reply, theme, find))
}

/// The painter for one mounted row, when the bar is open and the row's scan found matches.
fn row_painter<'a, H: TranscriptHost>(
    host: &'a H,
    key: &str,
    pal: &'a aiden_ui::pal::Pal,
) -> Option<crate::chat_find_bar::FindPaint<'a>> {
    let find = &host.transcript_ui().find;
    let start = find.row_start(key)?;
    crate::chat_find_bar::FindPaint::row(&find.query.text, pal, start, find.current)
}

/// Element key for the empty-chat view inside the transcript scrollport.
pub const EMPTY_STATE_SLOT_KEY: &str = "transcript-empty-state";
fn hash_el_text(el: El, hasher: &mut DefaultHasher) {
    let cell = std::cell::RefCell::new(hasher);
    let _ = el.highlight_texts(move |s| {
        s.hash(&mut **cell.borrow_mut());
        Vec::new()
    });
}

/// Directly hashes a JSON value without serializing it to formatted UTF-8 text.
fn hash_json_value(value: &aiden_protocol::Value, hasher: &mut DefaultHasher) {
    match value {
        aiden_protocol::Value::Null => 0u8.hash(hasher),
        aiden_protocol::Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        aiden_protocol::Value::Number(n) => {
            2u8.hash(hasher);
            n.to_bits().hash(hasher);
        }
        aiden_protocol::Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        aiden_protocol::Value::Array(items) => {
            4u8.hash(hasher);
            items.len().hash(hasher);
            for item in items {
                hash_json_value(item, hasher);
            }
        }
        aiden_protocol::Value::Object(map) => {
            5u8.hash(hasher);
            map.len().hash(hasher);
            for (k, v) in map {
                k.hash(hasher);
                hash_json_value(v, hasher);
            }
        }
    }
}

fn hash_json(value: Option<&aiden_protocol::Value>, hasher: &mut DefaultHasher) {
    match value {
        Some(v) => {
            1u8.hash(hasher);
            hash_json_value(v, hasher);
        }
        None => 0u8.hash(hasher),
    }
}

/// An attachment's name and, for one that draws inline, whether its image decoded: a failed
/// decode turns the picture into a file card whose name Find counts.
fn hash_attachments<H: TranscriptHost>(host: &H, attachments: &[Attachment], hasher: &mut DefaultHasher) {
    attachments.len().hash(hasher);
    for a in attachments {
        a.id.hash(hasher);
        a.name.hash(hasher);
        if crate::attachments::shows_inline(a) {
            let state: u8 = match host.attachment_image(a) {
                AttachmentImage::Pending => 0,
                AttachmentImage::Ready(_) => 1,
                AttachmentImage::Failed => 2,
            };
            state.hash(hasher);
        }
    }
}

fn hash_timeline(tl: &GenerationTimeline, hasher: &mut DefaultHasher) {
    std::mem::discriminant(&tl.status).hash(hasher);
    tl.claim_check.is_some().hash(hasher);
    tl.steps.len().hash(hasher);
    for step in &tl.steps {
        match step {
            AgentStep::Tool(t) => {
                0u8.hash(hasher);
                t.id.hash(hasher);
                t.tool_name.hash(hasher);
                t.label.hash(hasher);
                t.target.hash(hasher);
                std::mem::discriminant(&t.status).hash(hasher);
                t.finished_at.is_some().hash(hasher);
                if let Some(lc) = &t.line_changes {
                    lc.additions.to_bits().hash(hasher);
                    lc.deletions.to_bits().hash(hasher);
                }
                t.detail.hash(hasher);
                hash_json(t.extra.get("producedFile"), hasher);
                hash_json(t.extra.get("questionnaire"), hasher);
            }
            AgentStep::Thinking(t) => {
                1u8.hash(hasher);
                t.id.hash(hasher);
                t.finished_at.is_some().hash(hasher);
                t.reasoning_start_offset.map(f64::to_bits).hash(hasher);
                t.reasoning_end_offset.map(f64::to_bits).hash(hasher);
                t.duration_ms.map(f64::to_bits).hash(hasher);
            }
        }
    }
}

/// Sentinel fingerprint when the find query is blank (matches are always empty).
const EMPTY_FIND_FINGERPRINT: u64 = 0x454d_5054_595f_4650;

fn hash_find_ui_state(ui: &TranscriptUi, hasher: &mut DefaultHasher) {
    for (k, r) in &ui.reasoning {
        k.hash(hasher);
        std::mem::discriminant(&r.phase).hash(hasher);
    }
    ui.activity_choice.hash(hasher);
    for (k, r) in &ui.reveal {
        k.hash(hasher);
        r.gate.text.len().hash(hasher);
    }
    ui.unfolded.hash(hasher);
    ui.copied.as_ref().map(|(k, _)| k).hash(hasher);
    for ((scope, src), entry) in &ui.images {
        scope.hash(hasher);
        src.hash(hasher);
        (entry.consent.loading, entry.consent.loaded, &entry.consent.error).hash(hasher);
        entry.image.as_ref().map(|i| (i.is_ready(), i.error().is_some())).hash(hasher);
    }
    ui.fork_summary_open.hash(hasher);
    ui.fork_summary_busy.hash(hasher);
    ui.code_previews.hash(hasher);
}

/// Cheap content fingerprint of everything that affects Find-in-chat matches, so [`sync_with_tx`]
/// rescans only when the transcript or query actually changed (mirroring React's `MutationObserver`).
///
/// Returns `(fingerprint, ran_full_scan)`. Blank queries and hosts providing
/// [`TranscriptSource::transcript_find_revision`] bypass the full message walk entirely; hosts
/// providing [`TranscriptHost::fork_summary_fingerprint`] skip per-message `fork_summary_slot`
/// element construction during the fallback walk.
fn find_fingerprint<H: TranscriptHost + 'static>(
    host: &H,
    snap: &TranscriptSnapshot,
    live_tl: Option<&GenerationTimeline>,
    plan: &RowPlan,
) -> (u64, bool) {
    let ui = host.transcript_ui();
    if ui.find.query.text.trim().is_empty() {
        return (EMPTY_FIND_FINGERPRINT, false);
    }
    let mut h = DefaultHasher::new();
    ui.find.query.text.hash(&mut h);
    if let Some(rev) = host.transcript_find_revision() {
        1u8.hash(&mut h);
        rev.hash(&mut h);
        snap.chat_id.hash(&mut h);
        if let Some(fp) = host.fork_summary_fingerprint() {
            1u8.hash(&mut h);
            fp.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        hash_find_ui_state(ui, &mut h);
        if plan.rows.is_empty() {
            if let Some(empty_fp) = host.empty_state_fingerprint() {
                2u8.hash(&mut h);
                empty_fp.hash(&mut h);
            } else if let Some(empty) = host.empty_state_slot() {
                1u8.hash(&mut h);
                hash_el_text(empty, &mut h);
            }
        }
        return (h.finish(), false);
    }
    2u8.hash(&mut h);
    snap.chat_id.hash(&mut h);
    std::mem::discriminant(&snap.work_details).hash(&mut h);
    snap.retain_latest_work_details.hash(&mut h);
    snap.can_fork.hash(&mut h);
    snap.can_fork_with_summary.hash(&mut h);
    snap.fork_busy_reason.hash(&mut h);
    snap.lead_chat_label.hash(&mut h);
    snap.stream_complete.hash(&mut h);
    snap.persisted_handoff_message_id.hash(&mut h);
    snap.streaming_text.hash(&mut h);
    snap.streaming_reasoning.hash(&mut h);
    hash_attachments(host, &snap.streaming_artifacts, &mut h);
    snap.error.hash(&mut h);
    if let Some(int) = &snap.interrupted {
        1u8.hash(&mut h);
        int.busy.hash(&mut h);
        int.approval_summaries.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    if let Some(act) = &snap.agent_activity {
        1u8.hash(&mut h);
        std::mem::discriminant(&act.phase).hash(&mut h);
        act.label.hash(&mut h);
        act.can_retry_now.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    if let Some(fa) = &snap.failure_actions {
        1u8.hash(&mut h);
        fa.message_id.hash(&mut h);
        fa.busy.hash(&mut h);
        fa.switch_model.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    let fork_summary_fp = host.fork_summary_fingerprint();
    if let Some(fp) = fork_summary_fp {
        1u8.hash(&mut h);
        fp.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    snap.messages.len().hash(&mut h);
    for m in &snap.messages {
        m.id.hash(&mut h);
        role_str(&m.role).hash(&mut h);
        m.content.hash(&mut h);
        m.reasoning.hash(&mut h);
        m.model.hash(&mut h);
        hash_json(m.turn_stats.as_ref(), &mut h);
        hash_json(m.provider_failure.as_ref(), &mut h);
        hash_json(m.skill.as_ref(), &mut h);
        m.hook_blocked.as_ref().map(|b| b.reason.as_str()).hash(&mut h);
        hash_attachments(host, m.attachments.as_deref().unwrap_or_default(), &mut h);
        for key in ["visualSnapshots", "uiVisuals", "htmlArtifacts"] {
            hash_json(m.extra.get(key), &mut h);
        }
        if let Some(tl) = &m.timeline {
            1u8.hash(&mut h);
            hash_timeline(tl, &mut h);
        } else {
            0u8.hash(&mut h);
        }
        m.extra.get("inputSource").and_then(|v| v.as_str()).hash(&mut h);
        m.extra.get("fromLeadChat").and_then(|v| v.as_bool()).hash(&mut h);
        if fork_summary_fp.is_none()
            && let Some(card) = host.fork_summary_slot(&m.id)
        {
            1u8.hash(&mut h);
            hash_el_text(card, &mut h);
        }
    }
    if let Some(tl) = live_tl {
        1u8.hash(&mut h);
        hash_timeline(tl, &mut h);
    } else {
        0u8.hash(&mut h);
    }
    hash_find_ui_state(ui, &mut h);
    if plan.rows.is_empty() {
        if let Some(empty_fp) = host.empty_state_fingerprint() {
            2u8.hash(&mut h);
            empty_fp.hash(&mut h);
        } else if let Some(empty) = host.empty_state_slot() {
            1u8.hash(&mut h);
            hash_el_text(empty, &mut h);
        }
    }
    (h.finish(), true)
}

/// Re-scans rendered transcript rows for Find-in-chat matches (`findChatMatches`).
///
/// Each row is built with a painter, so only the text a reader can see is counted, exactly as
/// it is painted in the frame.
pub fn refresh_find_matches<H: TranscriptHost + 'static>(host: &mut H, reveal: bool, tx: Option<&mut rune::Tx>) {
    refresh_find_matches_with_fp(host, reveal, tx, None);
}

fn refresh_find_matches_with_fp<H: TranscriptHost + 'static>(
    host: &mut H,
    reveal: bool,
    tx: Option<&mut rune::Tx>,
    precomputed_fp: Option<u64>,
) {
    if !host.transcript_ui().find.open {
        return;
    }
    let now = host.now_ms();
    let snap = host.transcript().clone();
    let live_tl = resolved_live_timeline(host).cloned();
    let plan = plan_rows_with_timeline(&snap, live_tl.as_ref(), host.transcript_ui());
    let fp = match precomputed_fp {
        Some(fp) => fp,
        None => {
            let (fp, ran_full) = find_fingerprint(host, &snap, live_tl.as_ref(), &plan);
            if ran_full {
                let find = &mut host.transcript_ui_mut().find;
                find.full_fingerprint_count = find.full_fingerprint_count.saturating_add(1);
            }
            fp
        }
    };
    let query = host.transcript_ui().find.query.text.clone();
    if query.trim().is_empty() {
        let find = &mut host.transcript_ui_mut().find;
        find.last_fingerprint = Some(fp);
        find.last_refresh_ms = if reveal { None } else { Some(now) };
        find.scan_count = find.scan_count.saturating_add(1);
        find.update_matches(Vec::new(), 0, reveal, tx);
        return;
    }
    let theme = host.markdown_theme();
    let mut rows = Vec::new();
    let mut total = 0usize;
    let limit = aiden_transcript_core::chat_find::CHAT_FIND_MATCH_LIMIT;
    if plan.rows.is_empty() {
        if let Some(empty) = host.empty_state_slot() {
            let painter = crate::chat_find_bar::FindPaint::row(&query, &theme.pal, total, 0);
            let _ = crate::chat_find_bar::painted(painter.as_ref(), empty);
            let count = painter.as_ref().map_or(0, |p| p.next_match() - total);
            if count > 0 {
                rows.push(crate::chat_find_bar::RowMatches {
                    row_key: EMPTY_STATE_SLOT_KEY.to_owned(),
                    start: total,
                    count,
                });
                total += count;
            }
        }
    } else {
        for slot in &plan.rows {
            if total >= limit {
                break;
            }
            let painter = crate::chat_find_bar::FindPaint::row(&query, &theme.pal, total, 0);
            let _ = match slot {
                RowSlot::Message { index, key } => settled_row(host, &plan, *index, key, &theme, painter.as_ref()),
                RowSlot::Live { key } => live_row(host, &plan, key, live_tl.as_ref(), &theme, painter.as_ref()),
            };
            let count = painter.as_ref().map_or(0, |p| p.next_match() - total);
            if count > 0 {
                rows.push(crate::chat_find_bar::RowMatches { row_key: slot.key().to_owned(), start: total, count });
                total += count;
            }
        }
    }
    // `MessageList`'s tail sits inside the same `[data-scroll-content]` React walks.
    for slot in TailSlot::ALL {
        if total >= limit {
            break;
        }
        let painter = crate::chat_find_bar::FindPaint::row(&query, &theme.pal, total, 0);
        let _ = tail_slot(host, &plan, live_tl.as_ref(), &theme, slot, painter.as_ref());
        let count = painter.as_ref().map_or(0, |p| p.next_match() - total);
        if count > 0 {
            rows.push(crate::chat_find_bar::RowMatches { row_key: slot.key().to_owned(), start: total, count });
            total += count;
        }
    }
    let find = &mut host.transcript_ui_mut().find;
    find.last_fingerprint = Some(fp);
    find.last_refresh_ms = if reveal { None } else { Some(now) };
    find.scan_count = find.scan_count.saturating_add(1);
    find.update_matches(rows, total, reveal, tx);
}

/// The slots after the rows, in `MessageList`'s order: the interrupted-reply callout, the agent
/// activity line, and the generation failure. React renders them
/// inside the transcript's `[data-scroll-content]`, so Find in chat searches them after the last
/// row. (The approval card is not one: React docks it in the `ScrollArea` footer, outside the
/// searched content.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TailSlot {
    Interrupted,
    AgentActivity,
    GenerationFailed,
}

impl TailSlot {
    const ALL: [Self; 3] = [Self::Interrupted, Self::AgentActivity, Self::GenerationFailed];

    /// The slot's element key, which is also its row key in the find match table.
    fn key(self) -> &'static str {
        match self {
            Self::Interrupted => "interrupted-reply",
            Self::AgentActivity => "agent-activity-slot",
            Self::GenerationFailed => "generation-error",
        }
    }
}

/// One tail slot, painted for Find in chat when `find` is given; `None` when it is not shown.
fn tail_slot<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    live_tl: Option<&GenerationTimeline>,
    theme: &MarkdownTheme,
    slot: TailSlot,
    find: Option<&crate::chat_find_bar::FindPaint<'_>>,
) -> Option<El> {
    let snap = host.transcript();
    match slot {
        TailSlot::Interrupted => match (&snap.interrupted, plan.live_visible) {
            (Some(reply), false) => Some(crate::chat_find_bar::painted(find, callouts::interrupted::<H>(reply, theme))),
            _ => None,
        },
        TailSlot::AgentActivity => callouts::agent_activity::<H>(
            visible_agent_activity_with_timeline(snap, live_tl).as_ref(),
            snap.streaming_text.is_some(),
            host.window_hidden() || host.transcript_ui().far,
            theme,
            find,
        ),
        TailSlot::GenerationFailed => snap
            .error
            .as_ref()
            .map(|error| crate::chat_find_bar::painted(find, callouts::generation_failed(error, theme))),
    }
}

/// The chat's toolbar and footer, floating over the scrollport (`ScrollArea`'s `toolbar` and
/// `footer`). The scrollport runs under both and keeps their measured heights clear; the footer
/// (the composer dock) is never scrolled away.
#[derive(Default)]
pub struct TranscriptChrome {
    /// The chat's top bar.
    pub toolbar: Option<El>,
    /// The composer dock (and anything docked above it).
    pub footer: Option<El>,
}

/// The toolbar layer's key.
pub const TOOLBAR_KEY: &str = "transcript-toolbar";
/// The toolbar paints over the scrollport, footer and jump button it precedes in the tree.
const TOOLBAR_PAINT_ORDER: i16 = 1;
/// Hover surfaces, the image menu and the lightbox paint over the toolbar.
const OVERLAY_PAINT_ORDER: i16 = 2;
/// The footer layer's key.
pub const FOOTER_KEY: &str = "transcript-footer";
/// The column's own block padding (`py-6`), inside the room kept for the chrome.
pub const STACK_PADDING_Y: f32 = 24.0;
/// The jump button's layer, which floats over the scrollport like the footer.
pub const JUMP_LAYER_KEY: &str = "transcript-jump-layer";
/// The chat column the jump button centres on (`.aiden-dock-inset.chat-content-column`).
pub const JUMP_COLUMN_KEY: &str = "transcript-jump-column";
/// The jump button sits this far above the footer (`bottom: footerHeight + 12`).
pub const JUMP_BUTTON_GAP: f32 = 12.0;

/// The transcript: rows, the activity slot, callouts, and the jump button over the scrollport.
pub fn view<H: TranscriptHost + 'static>(host: &H, cx: &Cx<H>) -> El {
    view_with_chrome(host, cx, TranscriptChrome::default())
}

/// [`view`] with the chat's toolbar and footer floating over the scrollport.
pub fn view_with_chrome<H: TranscriptHost + 'static>(host: &H, cx: &Cx<H>, chrome: TranscriptChrome) -> El {
    let snap = host.transcript();
    let ui = host.transcript_ui();
    // This pass's subagent cards register themselves as they draw (see `sync_with_tx`).
    ui.drawn_subagent_cards.borrow_mut().clear();
    let theme = host.markdown_theme();
    let insets = host.chrome_insets();
    let live_tl = resolved_live_timeline(host);
    let plan = Rc::new(plan_rows_with_timeline(snap, live_tl, ui));
    // Rows are built by index for the mounted window only; both closures read this commit's
    // plan, so a row's key and its content always come from the same slot.
    let (keys, built) = (plan.clone(), plan.clone());
    let rows = col().key(ROWS_KEY).w_full().gap(20.0).growth(GrowthSpec::default()).virtual_rows(
        plan.rows.len(),
        ESTIMATED_ROW_HEIGHT,
        move |_: &H, i| keys.rows.get(i).map_or(Cow::Borrowed(""), |slot| Cow::Owned(slot.key().to_owned())),
        move |h: &H, i| match built.rows.get(i) {
            Some(RowSlot::Message { index, key }) => {
                settled_row(h, &built, *index, key, &theme, row_painter(h, key, &theme.pal).as_ref())
            }
            Some(RowSlot::Live { key }) => {
                live_row(h, &built, key, resolved_live_timeline(h), &theme, row_painter(h, key, &theme.pal).as_ref())
            }
            None => col(),
        },
    );
    let size = cx.layout_size(TRANSCRIPT_KEY);
    let width = size.map_or(1024.0, |s| s[0]);
    // The chrome's measured heights (`ResizeObserver` in `ScrollArea`): a layout read settles
    // in the commit that changed it, so the room kept never lags a frame behind the chrome.
    let measured = |present: bool, key: &str| if present { cx.layout_size(key).map_or(0.0, |s| s[1]) } else { 0.0 };
    let toolbar_h = measured(chrome.toolbar.is_some(), TOOLBAR_KEY).max(insets.toolbar_height.max(0.0));
    ui.sticky_top.set(toolbar_h);
    let footer_h = measured(chrome.footer.is_some(), FOOTER_KEY).max(insets.composer_height.max(0.0));
    // The viewport's `padding-top`/`padding-bottom`: it scrolls with the rows, so they run
    // under the toolbar and the composer and rest clear of both at either end.
    let padding = ScrollPadding::new(toolbar_h, footer_h, insets.content_bottom_offset.max(0.0));
    let gutter = insets.scrollbar_gutter.max(0.0);
    let max_width = host.chat_max_width();
    let mut stack = col()
        .key(STACK_KEY)
        .w_full()
        // `.chat-content-column` is border-box (Tailwind preflight): the gutter sits inside the
        // configured cap, so at Default (`52rem`) the text column is 832 - 2 * gutter wide.
        .px(column_gutter_for(width - gutter, max_width))
        .pt(STACK_PADDING_Y + padding.top)
        .pb(STACK_PADDING_Y + padding.bottom)
        .gap(20.0);
    if let Some(max_w) = max_width {
        stack = stack.max_w(max_w);
    }
    let empty_state = if plan.rows.is_empty() { host.empty_state_slot() } else { None };
    if let Some(empty) = empty_state {
        // `flex min-h-full items-center justify-center` inside `[data-scroll-content]`: the
        // stack fills the scrollport so the empty state centres between the toolbar and footer.
        if let Some([_, h]) = size {
            stack = stack.min_h(h);
        }
        let find = row_painter(host, EMPTY_STATE_SLOT_KEY, &theme.pal);
        stack = stack.child(
            col()
                .key(EMPTY_STATE_SLOT_KEY)
                .w_full()
                .grow(1.0)
                .items_center()
                .justify_center()
                .child(crate::chat_find_bar::painted(find.as_ref(), empty)),
        );
    } else {
        stack = stack.child(rows);
    }
    if snap.subagents_enabled && !snap.background_subagents.is_empty() {
        let mut referenced = BTreeSet::new();
        for message in &snap.messages {
            if let Some(reference) = aiden_transcript_core::subagent_view::parse_message_subagent_reference(message) {
                for run_id in reference.run_ids {
                    referenced.insert(run_id);
                }
            }
        }
        if plan.live_visible {
            for run in &snap.live_subagents {
                referenced.insert(aiden_transcript_core::subagent_view::snapshot_fields(run).run_id.to_owned());
            }
        }
        let mut by_gen: BTreeMap<String, Vec<aiden_subagents::wire::SubagentRunSnapshot>> = BTreeMap::new();
        for run in &snap.background_subagents {
            let f = aiden_transcript_core::subagent_view::snapshot_fields(run);
            if referenced.contains(f.run_id) {
                continue;
            }
            by_gen.entry(f.generation_id.to_owned()).or_default().push(run.clone());
        }
        for (gen_id, runs) in by_gen {
            if let Some(card) = crate::subagent_chips::view::<H>(
                host,
                crate::subagent_chips::SubagentChipsProps {
                    reference: None,
                    runs: &runs,
                    post_turn: !plan.live_visible,
                    slot_id: &format!("bg-{gen_id}"),
                },
                &theme,
            ) {
                stack = stack.child(card);
            }
        }
    }
    for slot in TailSlot::ALL {
        let find = row_painter(host, slot.key(), &theme.pal);
        if let Some(el) = tail_slot(host, &plan, live_tl, &theme, slot, find.as_ref()) {
            stack = stack.child(el);
        }
    }
    if let Some(approval) = host.approval_slot() {
        stack = stack.child(approval);
    }
    let replacement = host.body_replacement_slot();
    let covered = replacement.is_some();
    let hover_scope = ui.hover.scope(covered);
    let scroll_pos = ui.scroll_pos.clone();
    let following = ui.following.clone();
    let mut scroll = col()
        .key(SCROLL_KEY)
        .scroll(ScrollSpec::stick_bottom())
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .pr(gutter)
        .items_center()
        .role("log")
        // `.scroll-edge-mask`: a 14 px linear fade on each edge while content is hidden under
        // it (the mask a scroll listener toggles on in React), none at the edge it rests on.
        // The viewport runs under the toolbar and the composer, so the fade sits under them.
        .scroll_fade(rune::ScrollFade::strength(SCROLL_EDGE_FADE).full_at(1.0).linear())
        .drawn_rect_into(&ui.viewport_live)
        .on_scroll_offset(move |pos| {
            let prev_max = scroll_pos.get().map_or(0.0, |p| p.max[1]);
            scroll_pos.set(Some(pos));
            let at_end = (pos.max[1] - pos.offset[1]).max(0.0) <= 1.0;
            if !at_end {
                following.set(false);
            } else if pos.max[1] >= prev_max - 1.0
                || matches!(pos.source, rune::ScrollSource::Direct | rune::ScrollSource::Momentum)
            {
                following.set(true);
            }
        })
        .on_far_from_bottom(JUMP_THRESHOLD, |h: &mut H, far| {
            let now = h.now_ms();
            h.transcript_ui_mut().set_far(far, now);
        })
        .child(stack);
    if covered {
        scroll = scroll.inert().a11y_hidden();
    }
    let mut root = col().key(TRANSCRIPT_KEY).w_full().h_full().min_h(0.0).fill(theme.pal.window_base);
    // React renders the chat `<header>` before the transcript and the composer, so the toolbar
    // comes first in tree (accessibility and Tab) order and paints over the scrollport by
    // `paint_order`, as its `z-index` does; the overlays below paint over it in turn.
    if let Some(toolbar) = chrome.toolbar {
        // `.scroll-area-header`: opaque composite of `--surface-background` over `window_base`
        // (no persistent `.backdrop_blur`, keeping macOS Metal `framebufferOnly = true`) plus the
        // 16 px fade to transparent just below the header.
        let toolbar_fill = crate::sticky::opaque_over(theme.pal.background, theme.pal.window_base);
        root = root.child(
            col()
                .key(TOOLBAR_KEY)
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .paint_order(TOOLBAR_PAINT_ORDER)
                .fill(toolbar_fill)
                .child(toolbar),
        );
        if toolbar_h > 0.0 {
            root = root.child(
                rune::el()
                    .key(format!("{TOOLBAR_KEY}-fade"))
                    .pin(Some(0.0), Some(toolbar_h), Some(0.0), None)
                    .h(16.0)
                    .gradient(toolbar_fill, toolbar_fill.alpha(0.0))
                    .paint_order(TOOLBAR_PAINT_ORDER)
                    .inert()
                    .a11y_hidden(),
            );
        }
    }
    root = root.child(scroll);
    if !covered && let Some(footer) = chrome.footer {
        // Nothing scrolls the footer, so it never grows under the toolbar; anything too tall
        // leaves through the top, keeping the composer's input and actions in view.
        let mut layer = col().key(FOOTER_KEY).pin(Some(0.0), None, Some(gutter), Some(0.0)).justify_end();
        if let Some([_, h]) = size {
            layer = layer.max_h((h - toolbar_h).max(0.0));
        }
        root = root.child(layer.child(footer));
    }
    if !covered && ui.jump_visible(host.now_ms()) {
        root = root.child(jump_layer::<H>(
            &theme,
            width - gutter,
            gutter,
            max_width,
            footer_h + insets.jump_button_offset.max(0.0),
        ));
    }
    if let Some(replacement) = replacement {
        root = root.child(
            col()
                .key("transcript-body-replacement")
                .pin(Some(0.0), Some(toolbar_h), Some(0.0), Some(0.0))
                .fill(theme.pal.window_base)
                .child(replacement),
        );
    }
    // A popover, dialog or alert dialog opened from the transcript is outside the covered
    // subtree (`own_surface`), so its own hover cards and tooltips still show.
    if let Some(surface) = host.hover_surface_slot(hover_scope.own_surface()) {
        root = root.child(surface.paint_order(OVERLAY_PAINT_ORDER));
    }
    if !covered && let Some(find_bar) = crate::chat_find_bar::view(host, &theme.pal, &theme.ty) {
        root = root.child(
            find_bar.pin(None, Some(toolbar_h + 8.0), Some(gutter + 12.0), None).paint_order(OVERLAY_PAINT_ORDER),
        );
    }
    if let Some(fork_menu) = fork_context_menu_overlay(host, &theme) {
        root = root.child(fork_menu.paint_order(OVERLAY_PAINT_ORDER));
    }
    if let Some(menu) = crate::attachments::image_context_menu_overlay(host, &theme) {
        root = root.child(menu.paint_order(OVERLAY_PAINT_ORDER));
    }
    if let Some(lightbox) =
        crate::attachments::image_lightbox_overlay(host, &theme, size.map_or((width, 800.0), |s| (s[0], s[1])))
    {
        root = root.child(lightbox.paint_order(OVERLAY_PAINT_ORDER));
    }
    if let Some(expanded) =
        crate::visuals::html_visual_expanded_overlay(host, &theme, size.map_or((width, 800.0), |s| (s[0], s[1])))
    {
        root = root.child(expanded.paint_order(OVERLAY_PAINT_ORDER));
    }
    if let Some(prompt) =
        crate::link_open::link_open_overlay(host, &theme, size.map_or((width, 800.0), |s| (s[0], s[1])))
    {
        root = root.child(prompt.paint_order(OVERLAY_PAINT_ORDER));
    }
    // The menu opens where the link was right-clicked (`clientX`/`clientY`), mapped from window
    // points into this root; a menu opened without a pointer keeps the top-left inset. The anchor
    // mounts with the menu so it appears in place rather than sliding from an old spot.
    if host.transcript_ui().link_opener.menu.is_some() {
        let (x, y) = match host.transcript_ui().link_menu_at {
            Some((x, y)) => {
                let origin = cx.window_layout_with(TRANSCRIPT_KEY, |r| (r[0].round() as i32, r[1].round() as i32));
                let (ox, oy) = origin.unwrap_or((0, 0));
                ((x - ox).max(0) as f32, (y - oy).max(0) as f32)
            }
            None => (24.0, 24.0),
        };
        root = root.child(
            rune::el()
                .key(crate::link_open::LINK_CONTEXT_MENU_ANCHOR_KEY)
                .absolute(x, y)
                .size(0.0, 0.0)
                // A menu reopened while the last one still fades out lands at the new press
                // instead of sliding over from the old one.
                .instant_changes(),
        );
    }
    if let Some(ctx_menu) =
        crate::link_open::link_context_menu_overlay(host, &theme, size.map_or((width, 800.0), |s| (s[0], s[1])))
    {
        root = root.child(ctx_menu.paint_order(OVERLAY_PAINT_ORDER));
    }
    root
}

/// The jump button floats over the scrollport like the footer, centred on the same chat column
/// as the composer (`.aiden-dock-inset.chat-content-column`), so a classic scrollbar's gutter
/// moves both alike.
fn jump_layer<H: TranscriptHost + 'static>(
    theme: &MarkdownTheme,
    layer_width: f32,
    gutter: f32,
    max_width: Option<f32>,
    lift: f32,
) -> El {
    let p = &theme.pal;
    let reduced = theme.reduced_motion;
    // `bg-popover/95 shadow-popover hover:bg-popover` (`ui.tsx` ScrollToBottomButton).
    let mut jump = Button::<H>::new("transcript-jump", SCROLL_TO_BOTTOM)
        .variant(Variant::Filled)
        .size(Size::Medium)
        .icon(&aiden_icons::lucide::ARROW_DOWN_TO_LINE)
        .icon_only()
        .reduced(reduced)
        .on_press(move |h, tx| {
            if reduced {
                tx.scroll_to_bottom_instant(SCROLL_KEY);
            } else {
                tx.scroll_to_bottom(SCROLL_KEY);
            }
            let now = h.now_ms();
            h.transcript_ui_mut().set_far(false, now);
        })
        .build(p, &theme.ty)
        .help(SCROLL_TO_BOTTOM)
        .fill(p.popover.alpha(0.95))
        .hover_fill(p.popover);
    for shadow in aiden_ui::Pal::shadows(p.elevation.popover) {
        jump = jump.box_shadow(shadow);
    }
    let mut column = col()
        .key(JUMP_COLUMN_KEY)
        .w_full()
        .px(column_gutter_for(layer_width, max_width))
        .pb(lift + JUMP_BUTTON_GAP)
        .items_center()
        .child(jump);
    if let Some(max_w) = max_width {
        column = column.max_w(max_w);
    }
    row().key(JUMP_LAYER_KEY).pin(Some(0.0), None, Some(gutter), Some(0.0)).justify_center().child(column)
}

/// `resolveVisibleAgentActivity` over the live presentation rows: the activity line steps aside
/// for the phase the live edge already shows (a live reasoning row, a running tool row).
pub fn visible_agent_activity_with_timeline(
    snap: &TranscriptSnapshot,
    timeline: Option<&GenerationTimeline>,
) -> Option<AgentActivity> {
    let activity = snap.agent_activity.clone()?;
    let rows = live_visible_with_timeline(snap, timeline)
        .then(|| {
            live_assistant_presentation_rows(
                snap.streaming_text.as_deref().unwrap_or(""),
                timeline,
                snap.streaming_reasoning.as_deref().unwrap_or(""),
            )
        })
        .flatten();
    resolve_visible_agent_activity(Some(activity), live_presentation_activity_visibility(rows.as_deref()))
}

/// [`visible_agent_activity_with_timeline`] reading `snap.timeline`.
pub fn visible_agent_activity(snap: &TranscriptSnapshot) -> Option<AgentActivity> {
    visible_agent_activity_with_timeline(snap, snap.timeline.as_ref())
}

/// Every reveal, reasoning and activity key the live row owns this frame.
fn live_text_rows(snap: &TranscriptSnapshot, timeline: Option<&GenerationTimeline>) -> Vec<(String, String, bool)> {
    let content = snap.streaming_text.as_deref().unwrap_or("");
    let reasoning = snap.streaming_reasoning.as_deref().unwrap_or("");
    match (live_assistant_presentation_rows(content, timeline, reasoning), timeline) {
        (Some(rows), Some(_)) => {
            let count = rows.len();
            rows.into_iter()
                .enumerate()
                .filter_map(|(i, r)| match r {
                    PresentationRow::Text { key, content, .. } => Some((key, content, i + 1 < count)),
                    _ => None,
                })
                .collect()
        }
        _ if !content.is_empty() => vec![("text-0".to_owned(), content.to_owned(), false)],
        _ => Vec::new(),
    }
}

/// Every activity disclosure `(feed_key, open)` rendered by `plan`, matching `reply_view`.
fn collect_activity_disclosures(
    snap: &TranscriptSnapshot,
    live_tl: Option<&GenerationTimeline>,
    plan: &RowPlan,
    choices: &std::collections::BTreeMap<String, bool>,
    tracked: &BTreeSet<String>,
) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut push_reply = |row_key: &str,
                          content: &str,
                          timeline: Option<&GenerationTimeline>,
                          reasoning: &str,
                          retain: bool,
                          streaming: bool| {
        let rows = if streaming {
            live_assistant_presentation_rows(content, timeline, reasoning)
        } else {
            assistant_presentation_rows(content, timeline, reasoning)
        };
        let mut push_feed = |key: String, tl: Option<&GenerationTimeline>| {
            let choice = choices.get(&key).copied();
            if let Some(open) = activity_feed::disclosure_open(tl, snap.work_details, retain, choice) {
                out.push((key, open));
            }
        };
        match (rows, timeline) {
            (Some(rows), Some(tl)) => {
                for presentation in &rows {
                    if let PresentationRow::Activity { key, steps, .. } = presentation {
                        let fragment = activity_timeline_fragment(tl, steps);
                        push_feed(format!("{row_key}-{key}"), Some(&fragment));
                    }
                }
            }
            _ => {
                let activity = timeline.map(|t| {
                    let steps: Vec<AgentStep> =
                        t.steps.iter().filter(|s| is_tool_step(s) && !is_questionnaire_step(s)).cloned().collect();
                    activity_timeline_fragment(t, &steps)
                });
                push_feed(format!("{row_key}-activity"), activity.as_ref());
            }
        }
    };
    // Only an open -> closed change restores anything, so only rows holding a disclosure that was
    // drawn open are examined: a long settled chat costs nothing per poll.
    let tracked_row = |row_key: &str| {
        let prefix = format!("{row_key}-");
        tracked.iter().any(|k| k.starts_with(prefix.as_str()))
    };
    for slot in &plan.rows {
        if !tracked_row(slot.key()) {
            continue;
        }
        match slot {
            RowSlot::Message { index, key } => {
                let Some(message) = snap.messages.get(*index) else {
                    continue;
                };
                if message.role != ChatRole::Assistant {
                    continue;
                }
                let retain = snap.retain_latest_work_details && *index >= plan.latest_exchange_start;
                push_reply(
                    key,
                    message.content.as_str(),
                    message.timeline.as_ref(),
                    message.reasoning.as_deref().unwrap_or(""),
                    retain,
                    false,
                );
            }
            RowSlot::Live { key } => {
                let settling_index =
                    plan.settling.as_ref().and_then(|id| snap.messages.iter().position(|m| &m.id == id));
                let running = !snap.stream_complete;
                let retain = (snap.retain_latest_work_details
                    && settling_index.is_none_or(|i| i >= plan.latest_exchange_start))
                    || running;
                push_reply(
                    key,
                    snap.streaming_text.as_deref().unwrap_or(""),
                    live_tl,
                    snap.streaming_reasoning.as_deref().unwrap_or(""),
                    retain,
                    true,
                );
            }
        }
    }
    out
}

/// The TS layout effects: advance the live reply's reveal gates, keep the live reasoning
/// lines, record the keys handed over, and forget state of rows that left. Returns the next
/// time (host ms) it needs to run again.
pub fn sync<H: TranscriptHost + 'static>(host: &mut H) -> Option<f64> {
    sync_with_tx(host, None)
}

/// [`sync`] with a live [`rune::Tx`] so automatic sticky-section collapses restore scroll position
/// (`useStickySectionCollapse` / `DisclosureCollapseBoundary`).
pub fn sync_with_tx<H: TranscriptHost + 'static>(host: &mut H, mut tx: Option<&mut rune::Tx>) -> Option<f64> {
    let now = host.now_ms();
    let reduced = host.reduced_motion();
    let floating = host.floating_panel_open();
    host.transcript_ui_mut().hover.set_floating(floating);
    let snap = host.transcript().clone();
    let live_tl = resolved_live_timeline(host).cloned();
    host.transcript_ui_mut().open_chat(&snap.chat_id);
    // `useObserveSubagentGroup` cleanup: a card the last view stopped drawing left the tree
    // without an `on_visible(false)`, so it is off screen and no longer observed.
    for (group_key, slot_id) in host.transcript_ui().undrawn_subagent_cards() {
        host.subagent_group_visibility_changed(&group_key, &slot_id, false);
        host.transcript_ui_mut().forget_subagent_group_card(&group_key, &slot_id);
    }
    let plan = plan_rows_with_timeline(&snap, live_tl.as_ref(), host.transcript_ui());
    let live_key = plan.live_key.as_ref().map(|(_, k)| k.clone());
    let reasoning_live = live_key.as_ref().map(|key| {
        let reasoning = snap.streaming_reasoning.clone().unwrap_or_default();
        (key.clone(), reasoning)
    });
    let texts = if plan.live_visible { live_text_rows(&snap, live_tl.as_ref()) } else { Vec::new() };
    let ui = host.transcript_ui_mut();
    let has_subagent_step = live_tl.as_ref().is_some_and(|tl| {
        tl.steps.iter().any(|step| matches!(step, aiden_protocol::AgentStep::Tool(t) if t.tool_name == "subagent"))
    });
    let next_subagent_slot = if snap.subagents_enabled && !snap.live_subagents.is_empty() {
        Some(if has_subagent_step { "step" } else { "standalone" })
    } else {
        None
    };
    let subagent_slot_moved =
        ui.live_subagent_slot.is_some() && next_subagent_slot.is_some() && ui.live_subagent_slot != next_subagent_slot;
    ui.live_subagent_slot = next_subagent_slot;
    if subagent_slot_moved && let Some(key) = ui.focused_subagent_key.clone() {
        ui.pending_subagent_focus = Some(key.clone());
        if let Some(tx) = tx.as_deref_mut() {
            tx.focus(key, true);
        }
    }
    let mut advanced = BTreeSet::new();
    if let Some(key) = &live_key {
        for (part, content, closed) in texts {
            let doc = text_doc_key(key, &part);
            let input =
                RevealGateInput { content: &content, complete: snap.stream_complete, closed, reduced_motion: reduced };
            ui.advance_reveal(&doc, input, now);
            advanced.insert(doc);
        }
        if let Some((key, reasoning)) = reasoning_live {
            let line = aiden_transcript_core::reasoning::latest_reasoning_line(&reasoning);
            if !line.is_empty() && !snap.stream_complete {
                let entry = ui.reasoning.entry(reasoning_key(&key, "reasoning")).or_default();
                entry.last_line = line;
            }
        }
    }
    // `liveRunRef`, `liveKeyRef`, `handedOffKeysRef`, `settledReplyKeysRef`.
    if plan.live_visible {
        let handoff = plan.settling.clone();
        ui.live_run = plan.prompt_id.clone().map(|p| (p, handoff.clone()));
        ui.live_key = plan.live_key.clone();
        if let (Some(settling), Some(key)) = (&plan.settling, &live_key) {
            ui.handed_off.insert(settling.clone(), key.clone());
        }
    } else {
        ui.live_run = None;
        ui.live_key = None;
    }
    ui.settled_reply_keys = plan.settled_reply_keys.clone();
    let present: Vec<String> = plan.rows.iter().map(|r| format!("{}-", r.key())).collect();
    let keep = |k: &String| present.iter().any(|p| k.starts_with(p.as_str()));
    ui.reasoning.retain(|k, _| keep(k));
    ui.activity_choice.retain(|k, _| keep(k));
    ui.sticky_sections.retain(|k, _| keep(k));
    ui.sticky_lives.borrow_mut().retain(|k, _| keep(k));
    ui.reveal.retain(|k, _| keep(k));
    if let Some(tx) = tx {
        // Sections drawn open (live rect handles) or last reconciled open.
        let mut tracked: BTreeSet<String> = ui.sticky_lives.borrow().keys().cloned().collect();
        tracked.extend(ui.sticky_sections.iter().filter(|(_, s)| s.was_open()).map(|(k, _)| k.clone()));
        let mut disclosures = if tracked.is_empty() {
            Vec::new()
        } else {
            collect_activity_disclosures(&snap, live_tl.as_ref(), &plan, &ui.activity_choice, &tracked)
        };
        for key in &tracked {
            if let Some(r) = ui.reasoning.get(key) {
                let open = r.phase == aiden_transcript_core::reasoning::ReasoningDisclosurePhase::Open;
                disclosures.push((key.clone(), open));
            }
        }
        for (key, open) in disclosures {
            let geom = ui.sticky_geometry(&key);
            ui.sync_activity_collapse(&key, open, geom, tx);
        }
    }
    // A gate no longer fed by a live stream keeps its released text but has nothing left to
    // time: a stale wake here would wake an idle window every frame.
    for (doc, reveal) in &mut ui.reveal {
        if !advanced.contains(doc) {
            reveal.wake = None;
        }
    }
    ui.code_previews.retain(|(k, _)| keep(k));
    let mut next = ui.tick(now);
    // The bar's `MutationObserver`: rescan only when the transcript or query changed, at most
    // once per `REFRESH_DELAY_MS`; an idle open bar schedules no wakeup and runs no scan.
    if host.transcript_ui().find.open {
        let (fp, ran_full) = find_fingerprint(host, &snap, live_tl.as_ref(), &plan);
        if ran_full {
            let find = &mut host.transcript_ui_mut().find;
            find.full_fingerprint_count = find.full_fingerprint_count.saturating_add(1);
        }
        if host.transcript_ui().find.last_fingerprint != Some(fp) {
            let delay = crate::chat_find_bar::CHAT_FIND_REFRESH_DELAY_MS;
            match host.transcript_ui().find.last_refresh_ms {
                Some(last) if now - last < delay => {
                    let due = last + delay;
                    next = Some(next.map_or(due, |n| n.min(due)));
                }
                _ => {
                    refresh_find_matches_with_fp(host, false, None, Some(fp));
                }
            }
        }
    }
    // The live reply's `generate_image` placeholders (`useImageGenerationSlots`).
    let generating = plan.live_visible.then(|| crate::image_generation::SlotsInput {
        timeline: live_tl.as_ref(),
        attachments: &snap.streaming_artifacts,
        placements: &snap.streaming_artifact_placements,
        now,
    });
    if let Some(due) = crate::image_generation::sync(&mut host.transcript_ui_mut().image_slots, generating, reduced) {
        next = Some(next.map_or(due, |n| n.min(due)));
    }
    // `HtmlArtifactFrame` mounts, preview fetches, settle timers and theme pushes.
    if let Some(due) = crate::html_frame::sync(host) {
        next = Some(next.map_or(due, |n| n.min(due)));
    }
    next
}

/// The message fork context menu's key (`MessageForkContextMenu`).
pub const FORK_CONTEXT_MENU_KEY: &str = "message-fork-context-menu";

/// Renders the right-click / Shift+F10 context menu for a settled message (`MessageForkContextMenu`).
fn fork_context_menu_overlay<H: TranscriptHost + 'static>(host: &H, theme: &MarkdownTheme) -> Option<El> {
    let ctx = host.transcript_ui().fork_context_menu.clone()?;
    let disabled = host.transcript().fork_busy_reason.is_some();
    let (fork_label, fork_icon) = match ctx.position {
        ForkPosition::At => (crate::strings::FORK_FROM_HERE, &aiden_icons::lucide::GIT_FORK),
        ForkPosition::Before => (crate::strings::EDIT_IN_FORK, &aiden_icons::lucide::SQUARE_PEN),
    };
    let mut entries = vec![aiden_ui::components::overlay::MenuEntry::Item(
        aiden_ui::components::overlay::MenuItem::new("fork", fork_label).icon(fork_icon).disabled(disabled),
    )];
    if ctx.can_summarize {
        let summary_label = match ctx.position {
            ForkPosition::At => "Fork with summary…",
            ForkPosition::Before => "Edit in fork with summary…",
        };
        entries.push(aiden_ui::components::overlay::MenuEntry::Item(
            aiden_ui::components::overlay::MenuItem::new("fork-with-summary", summary_label)
                .icon(&aiden_icons::lucide::LIST_COLLAPSE)
                .disabled(disabled),
        ));
    }
    let message_id = ctx.message_id.clone();
    let position = ctx.position;
    let motion = aiden_ui::Motion::new(host.reduced_motion());
    let handlers = aiden_ui::components::overlay::MenuHandlers {
        select: Rc::new(move |h: &mut H, id: &str, tx: &mut rune::Tx| {
            h.transcript_ui_mut().fork_context_menu = None;
            let chat_id = h.transcript().chat_id.clone();
            match id {
                "fork" => h.transcript_effect(
                    aiden_transcript_core::effects::TranscriptEffect::Fork {
                        chat_id,
                        message_id: message_id.clone(),
                        position,
                    },
                    tx,
                ),
                "fork-with-summary" => h.transcript_effect(
                    aiden_transcript_core::effects::TranscriptEffect::ForkWithSummary {
                        chat_id,
                        message_id: message_id.clone(),
                        position,
                    },
                    tx,
                ),
                _ => {}
            }
        }),
        highlight: Rc::new(|h: &mut H, row: Option<usize>| {
            if let Some(m) = &mut h.transcript_ui_mut().fork_context_menu {
                m.highlighted = row;
            }
        }),
        dismiss: Box::new(|h: &mut H, _tx: &mut rune::Tx| {
            h.transcript_ui_mut().fork_context_menu = None;
        }),
    };
    Some(aiden_ui::components::overlay::menu(
        FORK_CONTEXT_MENU_KEY,
        &ctx.anchor_key,
        &entries,
        ctx.highlighted,
        handlers,
        &motion,
        &theme.pal,
        &theme.ty,
    ))
}

/// The visible rows' keys, top to bottom (tests and the e2e driver read it).
pub fn row_keys(snap: &TranscriptSnapshot, ui: &TranscriptUi) -> Vec<String> {
    plan_rows(snap, ui).rows.iter().map(|r| r.key().to_owned()).collect()
}

/// [`row_keys`] as the view plans them, with the host's live timeline
/// ([`TranscriptSource::live_timeline`]) deciding whether the live row shows.
pub fn host_row_keys<H: TranscriptHost>(host: &H) -> Vec<String> {
    plan_rows_with_timeline(host.transcript(), resolved_live_timeline(host), host.transcript_ui())
        .rows
        .iter()
        .map(|r| r.key().to_owned())
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use aiden_rune_test::Harness;
    use serde_json::json;

    use super::*;
    use crate::fakes::FakeHost;

    #[test]
    fn chat_max_width_scales_stack_column_and_gutters() {
        assert_eq!(column_gutter_for(1528.0, Some(704.0)), 96.0);
        assert_eq!(column_gutter_for(628.0, Some(832.0)), 16.0);
        assert_eq!(column_gutter_for(628.0, Some(704.0)), 58.0);
        assert_eq!(column_gutter_for(1528.0, None), 96.0);
        assert_eq!(column_gutter_for(320.0, None), 16.0);
        assert_eq!(column_gutter_for(f32::NAN, Some(832.0)), 16.0);
        assert_eq!(column_gutter_for(1528.0, Some(f32::INFINITY)), 96.0);

        let messages: Vec<_> = (0..18)
            .map(|i| {
                json!({
                    "id": format!("m{i}"),
                    "role": if i % 2 == 0 { "user" } else { "assistant" },
                    "content": format!("Chat width geometry probe line {i}"),
                    "createdAt": i + 1
                })
            })
            .collect();
        let mut host = FakeHost::new("width-probe", FakeHost::messages(serde_json::Value::Array(messages)));
        host.reduced = true;
        crate::sync(&mut host);
        let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (1280.0, 400.0), false);
        let mut measure = |max_w: Option<Option<f32>>| {
            h.update(|s, _| {
                s.chat_max_width_override = max_w;
            });
            h.settle();
            h.by_key(STACK_KEY).expect("transcript stack").info.rect[2]
        };
        let narrow = measure(Some(Some(704.0)));
        let default = measure(None);
        let wide = measure(Some(Some(1024.0)));
        let full = measure(Some(None));
        assert!(narrow < default && default < wide && wide < full, "{narrow} < {default} < {wide} < {full}");
        assert!((narrow - 704.0).abs() <= 1.0, "narrow={narrow}");
        assert!((default - 832.0).abs() <= 1.0, "default={default}");
        assert!((wide - 1024.0).abs() <= 1.0, "wide={wide}");
        assert!((full - 1280.0).abs() <= 1.0, "full={full}");

        // Full width with a classic scrollbar gutter keeps the jump layer inside the scrollport.
        h.update(|s, tx| {
            s.insets.scrollbar_gutter = 16.0;
            tx.scroll_to_y(SCROLL_KEY, 0.0);
        });
        h.advance(50.0);
        h.update(|s, _| {
            s.now += aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;
            crate::sync(s);
        });
        h.advance(50.0);
        let jump_col = h.by_key(JUMP_COLUMN_KEY).expect("jump column").info.rect;
        assert!((jump_col[2] - 1264.0).abs() <= 1.0, "jump column honors scrollbar gutter: {jump_col:?}");
    }
}

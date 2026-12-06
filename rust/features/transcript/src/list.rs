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
use std::collections::BTreeSet;
use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_protocol::{AgentStep, Attachment, ChatMessage, ChatRole, GenerationTimeline};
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
use crate::host::{TranscriptHost, TranscriptSnapshot, TranscriptSource};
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
    scope: String,
    content: &'a str,
    timeline: Option<&'a GenerationTimeline>,
    reasoning: &'a str,
    attachments: &'a [Attachment],
    footer: Option<El>,
    fork: Option<ForkOffer>,
    retain: bool,
    /// `Some` while it streams.
    live: Option<Live<'a>>,
}

fn reasoning_key(row_key: &str, part: &str) -> String {
    format!("{row_key}-{part}")
}

fn text_doc_key(row_key: &str, part: &str) -> String {
    format!("{row_key}-{part}")
}

/// `AssistantResponse`: chronological rows when the timeline places them, else the
/// activity-first layout; one action row closes the turn.
fn reply_view<H: TranscriptHost + 'static>(host: &H, reply: Reply<'_>, theme: &MarkdownTheme) -> Vec<El> {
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
        col().key(format!("{doc}-wrap")).w_full().min_w(0.0).child(bubble::assistant_text(
            host,
            &doc,
            &reply.scope,
            &source.source,
            source.fading,
            theme,
        ))
    };
    let feed = |key: String, timeline: Option<&GenerationTimeline>| -> Option<El> {
        let choice = ui.activity_choice.get(&key).copied();
        FeedModel::new(timeline, snap.work_details, retain, choice)
            .map(|m| activity_feed::view::<H>(&key, &m, paused, theme))
    };
    let reasoning_row = |key: String, content: &str, active: bool, label: &str| -> El {
        let props = ReasoningProps { key: &key, content, streaming: active, active, label, paused };
        reasoning::view::<H>(&props, &ui.reasoning(&key), theme)
    };
    match (rows, reply.timeline) {
        (Some(rows), Some(timeline)) => {
            let count = rows.len();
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
                            out.push(recap::view(&format!("{row_key}-{key}"), &r, theme));
                        }
                    }
                    PresentationRow::Activity { key, steps, .. } => {
                        let fragment = activity_timeline_fragment(timeline, steps);
                        out.extend(feed(format!("{row_key}-{key}"), Some(&fragment)));
                    }
                    PresentationRow::Text { key, content, .. } => out.push(text_row(key, content, i + 1 < count)),
                    // Web extraction recaps and browser recordings arrive in v0.2.
                    PresentationRow::Extraction { .. } | PresentationRow::Recording { .. } => {}
                }
            }
        }
        _ => {
            let activity = reply.timeline.map(|t| {
                let steps: Vec<AgentStep> =
                    t.steps.iter().filter(|s| is_tool_step(s) && !is_questionnaire_step(s)).cloned().collect();
                activity_timeline_fragment(t, &steps)
            });
            out.extend(feed(format!("{row_key}-activity"), activity.as_ref()));
            if let Some(t) = reply.timeline {
                for step in t.steps.iter().filter(|s| is_questionnaire_step(s)) {
                    if let AgentStep::Tool(tool) = step
                        && let Some(r) = questionnaire(tool)
                            .and_then(aiden_composer_core::ask_user_question::parse_ask_user_question_recap)
                    {
                        out.push(recap::view(&format!("{row_key}-questionnaire-{}", tool.id), &r, theme));
                    }
                }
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
    // Settled replies' stored images get Copy and Save (`MessageImageActions`).
    let image_chat = (!streaming).then(|| host.transcript().chat_id.as_str()).filter(|id| !id.is_empty());
    if let Some(media) = crate::attachments::view(host, row_key, reply.attachments, false, image_chat, theme) {
        out.push(media);
    }
    let actions_key = format!("{row_key}-actions");
    let copied = ui.copied.as_ref().is_some_and(|(k, _)| *k == format!("{actions_key}-copy"));
    let fork = if streaming { None } else { reply.fork.as_ref() };
    if !reply.content.is_empty() {
        out.push(bubble::message_actions::<H>(
            host,
            &actions_key,
            reply.content,
            running,
            reply.footer,
            fork,
            copied,
            theme,
        ));
    } else if fork.is_some() {
        out.push(bubble::message_actions::<H>(host, &actions_key, "", false, reply.footer, fork, false, theme));
    } else if let Some(footer) = reply.footer {
        out.push(footer);
    }
    out
}

fn fork_offer(snap: &TranscriptSnapshot, message: &ChatMessage) -> Option<ForkOffer> {
    if !snap.can_fork || message.role == ChatRole::System || message.extra.contains_key("notice") {
        return None;
    }
    let position = if message.role == ChatRole::User { ForkPosition::Before } else { ForkPosition::At };
    Some(ForkOffer { message_id: message.id.clone(), position, busy_reason: snap.fork_busy_reason.clone() })
}

/// One saved message's row.
fn settled_row<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    index: usize,
    key: &str,
    theme: &MarkdownTheme,
) -> El {
    let snap = host.transcript();
    let message = &snap.messages[index];
    let scope = format!("{}:{key}", snap.chat_id);
    let mut row_el = col().key(key.to_owned()).w_full().min_w(0.0).gap(12.0);
    match message.role {
        ChatRole::Assistant => {
            let attachments = crate::attachments::attachments_shown_with_visuals(message);
            let footer = bubble::turn_footer(&format!("{key}-footer"), message, theme);
            let reply = Reply {
                row_key: key,
                scope,
                content: message.content.as_str(),
                timeline: message.timeline.as_ref(),
                reasoning: message.reasoning.as_ref().map_or("", |r| r.as_str()),
                attachments: &attachments,
                footer,
                fork: fork_offer(snap, message),
                retain: snap.retain_latest_work_details && index >= plan.latest_exchange_start,
                live: None,
            };
            row_el = row_el.hover_group().children(reply_view(host, reply, theme));
            if let Some(failure) = parse_provider_failure_v1(message.provider_failure.as_ref()) {
                row_el = row_el.child(callouts::provider_failure::<H>(
                    &format!("{key}-failure"),
                    &message.id,
                    &failure,
                    snap.failure_actions.as_ref(),
                    theme,
                ));
            }
        }
        ChatRole::User => {
            row_el =
                row_el.child(bubble::user_message(host, key, message, fork_offer(snap, message).as_ref(), true, theme));
            if let Some(blocked) = &message.hook_blocked {
                row_el = row_el.child(callouts::hook_blocked(
                    &format!("{key}-hook-blocked"),
                    blocked.reason.as_str(),
                    theme,
                ));
            }
        }
        ChatRole::System => {
            row_el = row_el.child(bubble::assistant_text(
                host,
                &format!("{key}-text-0"),
                &scope,
                message.content.as_str(),
                false,
                theme,
            ));
        }
    }
    if let Some(card) = host.fork_summary_slot(&message.id) {
        row_el = row_el.child(card);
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
) -> El {
    let snap = host.transcript();
    let settling_index = plan.settling.as_ref().and_then(|id| snap.messages.iter().position(|m| &m.id == id));
    let reply = Reply {
        row_key: key,
        scope: format!("{}:{key}", snap.chat_id),
        content: snap.streaming_text.as_deref().unwrap_or(""),
        timeline,
        reasoning: snap.streaming_reasoning.as_deref().unwrap_or(""),
        attachments: &snap.streaming_artifacts,
        footer: None,
        fork: None,
        retain: snap.retain_latest_work_details && settling_index.is_none_or(|i| i >= plan.latest_exchange_start),
        live: Some(Live { complete: snap.stream_complete, reduced: host.reduced_motion(), ui: host.transcript_ui() }),
    };
    col().key(key.to_owned()).w_full().min_w(0.0).gap(12.0).hover_group().children(reply_view(host, reply, theme))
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
            Some(RowSlot::Message { index, key }) => settled_row(h, &built, *index, key, &theme),
            Some(RowSlot::Live { key }) => live_row(h, &built, key, resolved_live_timeline(h), &theme),
            None => col(),
        },
    );
    let size = cx.layout_size(TRANSCRIPT_KEY);
    let width = size.map_or(1024.0, |s| s[0]);
    // The chrome's measured heights (`ResizeObserver` in `ScrollArea`): a layout read settles
    // in the commit that changed it, so the room kept never lags a frame behind the chrome.
    let measured = |present: bool, key: &str| if present { cx.layout_size(key).map_or(0.0, |s| s[1]) } else { 0.0 };
    let toolbar_h = measured(chrome.toolbar.is_some(), TOOLBAR_KEY).max(insets.toolbar_height.max(0.0));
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
    if !plan.rows.is_empty() {
        stack = stack.child(rows);
    }
    if let (Some(reply), false) = (&snap.interrupted, plan.live_visible) {
        stack = stack.child(callouts::interrupted::<H>(reply, &theme));
    }
    let paused = host.window_hidden() || ui.far;
    if let Some(slot) = callouts::agent_activity::<H>(
        visible_agent_activity_with_timeline(snap, live_tl).as_ref(),
        snap.streaming_text.is_some(),
        paused,
        &theme,
    ) {
        stack = stack.child(slot);
    }
    if let Some(error) = &snap.error {
        stack = stack.child(callouts::generation_failed(error, &theme));
    }
    if let Some(approval) = host.approval_slot() {
        stack = stack.child(approval);
    }
    let replacement = host.body_replacement_slot();
    let covered = replacement.is_some();
    let hover_scope = ui.hover.scope(covered);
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
        root = root.child(
            col()
                .key(TOOLBAR_KEY)
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .paint_order(TOOLBAR_PAINT_ORDER)
                .child(toolbar),
        );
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
    if let Some(menu) = crate::attachments::image_context_menu_overlay(host, &theme) {
        root = root.child(menu.paint_order(OVERLAY_PAINT_ORDER));
    }
    if let Some(lightbox) =
        crate::attachments::image_lightbox_overlay(host, &theme, size.map_or((width, 800.0), |s| (s[0], s[1])))
    {
        root = root.child(lightbox.paint_order(OVERLAY_PAINT_ORDER));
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

/// The TS layout effects: advance the live reply's reveal gates, keep the live reasoning
/// lines, record the keys handed over, and forget state of rows that left. Returns the next
/// time (host ms) it needs to run again.
pub fn sync<H: TranscriptHost>(host: &mut H) -> Option<f64> {
    let now = host.now_ms();
    let reduced = host.reduced_motion();
    let floating = host.floating_panel_open();
    host.transcript_ui_mut().hover.set_floating(floating);
    let snap = host.transcript().clone();
    let live_tl = resolved_live_timeline(host).cloned();
    host.transcript_ui_mut().open_chat(&snap.chat_id);
    let plan = plan_rows_with_timeline(&snap, live_tl.as_ref(), host.transcript_ui());
    let live_key = plan.live_key.as_ref().map(|(_, k)| k.clone());
    let reasoning_live = live_key.as_ref().map(|key| {
        let reasoning = snap.streaming_reasoning.clone().unwrap_or_default();
        (key.clone(), reasoning)
    });
    let texts = if plan.live_visible { live_text_rows(&snap, live_tl.as_ref()) } else { Vec::new() };
    let ui = host.transcript_ui_mut();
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
    ui.reveal.retain(|k, _| keep(k));
    // A gate no longer fed by a live stream keeps its released text but has nothing left to
    // time: a stale wake here would wake an idle window every frame.
    for (doc, reveal) in &mut ui.reveal {
        if !advanced.contains(doc) {
            reveal.wake = None;
        }
    }
    ui.code_previews.retain(|(k, _)| keep(k));
    ui.tick(now)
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

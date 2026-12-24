//! Opt-in Chat bubbles magnetic turn-card deck (`renderer/components/turn-deck.tsx`,
//! `assistant-bubble.tsx`, `outcome-shelf.tsx`, `turn-work-trace-popover.tsx`, `origin/main`
//! `#1128`).
//!
//! Renders one prompt + reply per card with:
//! - a floating left scrubber rail with dot indicators and hover/focus peeks,
//! - previous/next turn peeks,
//! - calm `WorkingBubble` during active work,
//! - opt-in `TurnWorkTracePopover` (unmounted while closed),
//! - minimized-by-default `OutcomeShelf` whose diff pill opens Environment → Review focused on a file,
//! - inertia-aware wheel stepping + `↑`/`↓`/`PageUp`/`PageDown`/`Home`/`End` keyboard navigation,
//! - reduced-motion-safe compositor enter transition (`Motion::fast`).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{AgentStep, ChatMessage, ChatRole, GenerationTimeline};
use aiden_shared::provider_failure::parse_provider_failure_v1;
use aiden_theme::generated::RADII;
use aiden_transcript_core::presentation::is_questionnaire_step;
use aiden_transcript_core::steps::summarize_activity;
use aiden_transcript_core::timeline::{extraction, questionnaire, recording};
use aiden_transcript_core::turn_deck::{
    InnerScrollState, TurnCard, TurnDotKind, WheelGestureState, WheelTurnDecision, WheelTurnInput,
    compute_visible_dot_window, decide_wheel_turn_step, group_turn_cards,
};
use aiden_transcript_core::turn_outcomes::{
    TurnOutcome, WorkingBubblePhase, WorkingBubbleTone, derive_turn_outcomes, extract_final_answer,
    resolve_working_bubble_phase,
};
use aiden_transcript_core::work_details::WorkDetailsMode;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, ShapeExt, Type};
use rune::{
    El, Key, KeyEvent, LiveRegion, ScrollPos, ScrollSpec, Transition, Tx, WheelEvent, col, el, icon, row, text,
};

use crate::activity_feed::{self, FeedSlots};
use crate::attachments;
use crate::bubble;
use crate::callouts;
use crate::chat_find_bar;
use crate::host::TranscriptHost;
use crate::list::{RowPlan, TailSlot, background_subagent_cards, fork_offer, image_placements, tail_slot};
use crate::notice_card;
use crate::reasoning::{self, ReasoningProps};
use crate::recap;
use crate::subagent_chips::{self, SubagentChipsProps};
use crate::visuals;
use crate::web_extract_recap;

/// Root element key for the turn-card deck (`[data-turn-deck]`).
pub const TURN_DECK_KEY: &str = "turn-deck";
/// Scrollable stage element key inside `TurnDeck`.
pub const TURN_DECK_STAGE_KEY: &str = "turn-deck-stage";
/// Scrubber rail element key (`[data-turn-scrubber-rail]`).
pub const TURN_SCRUBBER_RAIL_KEY: &str = "turn-scrubber-rail";
/// Active card element key prefix (`turn-card-{id}`).
pub const TURN_CARD_PREFIX: &str = "turn-card-";
/// Previous turn peek button key.
pub const TURN_PEEK_PREV_KEY: &str = "turn-peek-previous";
/// Next turn peek button key.
pub const TURN_PEEK_NEXT_KEY: &str = "turn-peek-next";
/// Calm working bubble button key.
pub const WORKING_BUBBLE_KEY: &str = "turn-working-bubble";
/// Work Trace popover element key.
pub const WORK_TRACE_POPOVER_KEY: &str = "turn-work-trace";
/// Outcome shelf element key.
pub const OUTCOME_SHELF_KEY: &str = "turn-outcome-shelf";

const MAX_VISIBLE_DOTS: usize = 11;

/// Per-chat TurnDeck view state stored inside [`crate::ui::TranscriptUi`].
#[derive(Clone, Debug, Default)]
pub struct TurnDeckUi {
    /// Active card index (`None` follows the latest turn automatically).
    pub active_index: Option<usize>,
    /// Active card id (`None` follows the latest turn automatically) so list updates preserve focus.
    pub active_card_id: Option<String>,
    /// Last step direction (`-1` up, `+1` down, `0` none) for compositor enter animation.
    pub last_direction: i8,
    /// Whether the most recent transition should play the vertical card entrance animation
    /// (true for wheel/click steps, false for keyboard steps matching `origin/main` `#1128`).
    pub animate_step: bool,
    /// Whether the previous sync saw a live run (used to auto-jump to the live card on run start).
    pub was_live: bool,
    /// Latest scroll position of `TURN_DECK_STAGE_KEY` for inner-scroll deferral (wheel & keyboard).
    pub stage_scroll: Rc<Cell<Option<ScrollPos>>>,
    /// Latest scroll position of `WORK_TRACE_POPOVER_KEY` when open, so scrolling a long trace
    /// defers before stepping cards or closing the trace (N2).
    pub trace_scroll: Rc<Cell<Option<ScrollPos>>>,
    /// Inertia-aware wheel gesture state.
    pub wheel_gesture: WheelGestureState,
    /// Card id whose opt-in Work Trace popover is open (`None` = unmounted).
    pub work_trace_open: Option<String>,
    /// Card ids whose OutcomeShelf is expanded (minimized by default).
    pub outcome_shelf_expanded: BTreeSet<String>,
    /// Scrubber dot currently hovered or focused (displays peek tooltip).
    pub hovered_dot: Option<usize>,
}

const TRACE_FEED_SUFFIX: &str = "-trace-activity";

/// The activity feed in card `card_id`'s work trace.
pub(crate) fn trace_feed_key(card_id: &str) -> String {
    format!("{card_id}{TRACE_FEED_SUFFIX}")
}

/// Whether `key` belongs to a work trace's activity feed.
pub(crate) fn is_trace_key(key: &str) -> bool {
    key.contains(TRACE_FEED_SUFFIX)
}

impl TurnDeckUi {
    /// Resolves the active card index clamped to `0..total` (defaulting to the latest card).
    #[must_use]
    pub fn resolved_index(&self, total: usize) -> usize {
        if total == 0 {
            return 0;
        }
        self.active_index.map_or(total - 1, |i| i.min(total - 1))
    }

    /// Resolves the active card index anchored by `active_card_id` first, then `active_index`.
    #[must_use]
    pub fn resolved_index_for_cards(&self, cards: &[TurnCard]) -> usize {
        if cards.is_empty() {
            return 0;
        }
        if let Some(id) = &self.active_card_id
            && let Some(pos) = cards.iter().position(|c| c.id == *id)
        {
            return pos;
        }
        self.resolved_index(cards.len())
    }

    /// Opens or closes the opt-in Work Trace popover and resets its cached scroll position.
    pub fn set_work_trace_open(&mut self, open: Option<String>) {
        self.work_trace_open = open;
        self.trace_scroll.set(None);
    }

    /// Steps by `delta` (`-1` or `+1`), clamping within `0..cards.len()`.
    pub fn step_cards(&mut self, delta: i32, cards: &[TurnCard], animate: bool) -> bool {
        let total = cards.len();
        if total <= 1 {
            return false;
        }
        let current = self.resolved_index_for_cards(cards);
        let next = (current as isize + delta as isize).clamp(0, (total - 1) as isize) as usize;
        if next == current {
            return false;
        }
        self.last_direction = if next > current { 1 } else { -1 };
        self.animate_step = animate;
        if next + 1 == total {
            self.active_index = None;
            self.active_card_id = None;
        } else {
            self.active_index = Some(next);
            self.active_card_id = cards.get(next).map(|c| c.id.clone());
        }
        self.set_work_trace_open(None);
        self.stage_scroll.set(None);
        true
    }

    /// Jumps directly to `target` within `0..cards.len()`.
    pub fn jump_to_cards(&mut self, target: usize, cards: &[TurnCard], animate: bool) -> bool {
        let total = cards.len();
        if total == 0 {
            return false;
        }
        let current = self.resolved_index_for_cards(cards);
        let clamped = target.min(total - 1);
        if clamped == current && (self.active_index.is_some() || clamped + 1 == total) {
            return false;
        }
        self.last_direction = if clamped > current {
            1
        } else if clamped < current {
            -1
        } else {
            0
        };
        self.animate_step = animate;
        if clamped + 1 == total {
            self.active_index = None;
            self.active_card_id = None;
        } else {
            self.active_index = Some(clamped);
            self.active_card_id = cards.get(clamped).map(|c| c.id.clone());
        }
        self.set_work_trace_open(None);
        self.stage_scroll.set(None);
        true
    }

    /// Handles a wheel event via the inertia-aware magnetic state machine, deferring to inner
    /// stage or open Work Trace scrolling whenever either can scroll further in the wheel direction.
    pub fn handle_wheel(
        &mut self,
        ev: WheelEvent,
        viewport_h: f64,
        now_ms: f64,
        cards: &[TurnCard],
        tx: &mut Tx,
    ) -> bool {
        if cards.len() <= 1 {
            return false;
        }
        let stage_pos = self.stage_scroll.get();
        let trace_pos = self.work_trace_open.is_some().then(|| self.trace_scroll.get()).flatten();
        let can_up = |pos: ScrollPos| pos.offset[1] > 1.0;
        let can_down = |pos: ScrollPos| pos.max[1] > 1.0 && pos.offset[1] < pos.max[1] - 1.0;
        let inner_scroll = (stage_pos.is_some() || trace_pos.is_some()).then(|| InnerScrollState {
            can_scroll_up: stage_pos.is_some_and(can_up) || trace_pos.is_some_and(can_up),
            can_scroll_down: stage_pos.is_some_and(can_down) || trace_pos.is_some_and(can_down),
        });
        let (delta_mode, delta_y) = if ev.precise { (0, -f64::from(ev.dy)) } else { (1, -f64::from(ev.dy) / 32.0) };
        let decision = decide_wheel_turn_step(WheelTurnInput {
            delta_x: -f64::from(ev.dx),
            delta_y,
            delta_mode,
            viewport_height: viewport_h,
            now_ms,
            gesture: self.wheel_gesture,
            inner_scroll,
        });
        match decision {
            WheelTurnDecision::Step { delta, next_gesture } => {
                if self.step_cards(i32::from(delta), cards, true) {
                    self.wheel_gesture = next_gesture;
                    tx.scroll_to_y(TURN_DECK_STAGE_KEY, 0.0);
                    true
                } else {
                    // Already at first or last card edge: do not lock momentum so inner scrolling
                    // or rubber-band feedback is never swallowed.
                    self.wheel_gesture = WheelGestureState { locked: false, ..next_gesture };
                    false
                }
            }
            WheelTurnDecision::AbsorbMomentum { next_gesture } => {
                self.wheel_gesture = next_gesture;
                true
            }
            WheelTurnDecision::Ignore { next_gesture } | WheelTurnDecision::InnerScroll { next_gesture } => {
                self.wheel_gesture = next_gesture;
                false
            }
        }
    }
}

/// Maps a Find-in-chat row key (`card.id`, `message:{id}`, `reply:{user_id}`, `live`, or tail slot)
/// to the index of its owning [`TurnCard`].
#[must_use]
pub fn card_index_for_row_key(cards: &[TurnCard], messages: &[ChatMessage], row_key: &str) -> Option<usize> {
    if let Some(pos) = cards.iter().position(|c| c.id == row_key) {
        return Some(pos);
    }
    if let Some(msg_id) = row_key
        .strip_prefix("message:")
        .or_else(|| row_key.strip_prefix("reply:"))
        .or_else(|| row_key.strip_prefix("msg-"))
    {
        for card in cards {
            let matches_idx = |i: usize| messages.get(i).is_some_and(|m| m.id == msg_id);
            if card.user_message_index.is_some_and(matches_idx)
                || card.assistant_message_index.is_some_and(matches_idx)
                || card.system_message_index.is_some_and(matches_idx)
                || card.steered_user_indices.iter().copied().any(matches_idx)
                || card.notice_indices.iter().copied().any(matches_idx)
            {
                return Some(card.index);
            }
        }
    } else if row_key.starts_with("live") {
        return cards.iter().find(|c| c.is_live).map(|c| c.index);
    } else if matches!(row_key, "interrupted-reply" | "generation-error" | "agent-activity-slot") {
        return cards.len().checked_sub(1);
    }
    None
}

/// Computes the current [`TurnCard`] list for `host`.
#[must_use]
pub fn cards_for_host<H: TranscriptHost>(host: &H) -> Vec<TurnCard> {
    let snap = host.transcript();
    let live_tl = host.live_timeline().or(snap.timeline.as_ref());
    let live_active = snap.streaming_text.is_some()
        || snap.streaming_reasoning.is_some()
        || !snap.streaming_artifacts.is_empty()
        || !snap.streaming_ui_visuals.is_empty()
        || !snap.streaming_html_artifacts.is_empty()
        || live_tl.is_some()
        || snap.agent_activity.is_some();
    group_turn_cards(&snap.messages, live_active)
}

/// Element key for scrubber dot `index`.
#[must_use]
pub fn turn_dot_key(index: usize) -> String {
    format!("turn-dot-{index}")
}

/// Element key for the Work Trace trigger on card `card_id`.
#[must_use]
pub fn work_trace_trigger_key(card_id: &str) -> String {
    format!("turn-work-trace-trigger-{card_id}")
}

fn scroll_pos_by_key(target: &str, pos: Option<ScrollPos>, key: &Key, include_edges: bool, tx: &mut Tx) -> bool {
    let Some(pos) = pos.filter(|p| p.max[1] > 1.0) else {
        return false;
    };
    let page = (pos.viewport[1] * 0.85).max(120.0);
    let next = match key {
        Key::Up if pos.offset[1] > 1.0 => (pos.offset[1] - 64.0).max(0.0),
        Key::PageUp if pos.offset[1] > 1.0 => (pos.offset[1] - page).max(0.0),
        Key::Down if pos.offset[1] < pos.max[1] - 1.0 => (pos.offset[1] + 64.0).min(pos.max[1]),
        Key::PageDown if pos.offset[1] < pos.max[1] - 1.0 => (pos.offset[1] + page).min(pos.max[1]),
        Key::Home if include_edges && pos.offset[1] > 1.0 => 0.0,
        Key::End if include_edges && pos.offset[1] < pos.max[1] - 1.0 => pos.max[1],
        _ => return false,
    };
    tx.scroll_to_y(target, next);
    true
}

fn scroll_trace_by_key(ui: &TurnDeckUi, key: &Key, include_edges: bool, tx: &mut Tx) -> bool {
    ui.work_trace_open.is_some()
        && scroll_pos_by_key(WORK_TRACE_POPOVER_KEY, ui.trace_scroll.get(), key, include_edges, tx)
}

/// Handles `TurnDeck` keyboard navigation (`ArrowUp`/`PageUp`/`ArrowDown`/`PageDown`/`Home`/`End`),
/// scrolling an open Work Trace or overflowing card first before stepping to the adjacent card at its edge.
pub fn handle_deck_key<H: TranscriptHost + 'static>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift {
        return false;
    }
    let cards = cards_for_host(h);
    let total = cards.len();
    if total == 0 {
        return false;
    }
    match ev.key {
        Key::Escape if h.transcript_ui().turn_deck.work_trace_open.is_some() => {
            if let Some(cid) = h.transcript_ui_mut().turn_deck.work_trace_open.take() {
                h.transcript_ui_mut().turn_deck.trace_scroll.set(None);
                tx.focus(work_trace_trigger_key(&cid), true);
            }
            true
        }
        Key::Home | Key::End => {
            let target = if ev.key == Key::Home { 0 } else { total - 1 };
            let moved = h.transcript_ui_mut().turn_deck.jump_to_cards(target, &cards, false);
            tx.scroll_to_y(TURN_DECK_STAGE_KEY, 0.0);
            moved
        }
        Key::Up | Key::PageUp | Key::Down | Key::PageDown => {
            let deck = &h.transcript_ui().turn_deck;
            if scroll_trace_by_key(deck, &ev.key, false, tx)
                || scroll_pos_by_key(TURN_DECK_STAGE_KEY, deck.stage_scroll.get(), &ev.key, false, tx)
            {
                return true;
            }
            let delta = if matches!(ev.key, Key::Up | Key::PageUp) { -1 } else { 1 };
            let moved = h.transcript_ui_mut().turn_deck.step_cards(delta, &cards, false);
            if moved {
                tx.scroll_to_y(TURN_DECK_STAGE_KEY, 0.0);
            }
            moved
        }
        _ => false,
    }
}

fn dot_color(kind: TurnDotKind, active: bool, p: &Pal) -> rune::Color {
    match kind {
        TurnDotKind::Live => p.accent,
        TurnDotKind::Issue => p.status(Tone::Warning).ink,
        TurnDotKind::Diff => p.status(Tone::Green).ink,
        TurnDotKind::Media => p.status(Tone::Accent).ink,
        TurnDotKind::Plain => {
            if active {
                p.text
            } else {
                p.text3
            }
        }
    }
}

fn scrubber_rail<H: TranscriptHost + 'static>(
    host: &H,
    cards: &[TurnCard],
    active_index: usize,
    p: &Pal,
    t: &Type,
) -> El {
    let total = cards.len();
    let window = compute_visible_dot_window(total, active_index, MAX_VISIBLE_DOTS);
    let hovered = host.transcript_ui().turn_deck.hovered_dot;

    let mut dots = col()
        .key(TURN_SCRUBBER_RAIL_KEY)
        .role("navigation")
        .label("Conversation turns")
        .items_center()
        .gap(6.0)
        .px(6.0)
        .py(8.0)
        .radius(RADII.pill)
        .fill(p.popover);
    dots = p.apply_shadows(dots, p.elevation.control);

    if window.has_earlier {
        dots = dots.child(text("·").font(t.mini).color(p.text3).a11y_hidden());
    }
    for &idx in &window.indices {
        let card = &cards[idx];
        let active = idx == active_index;
        let size = if active { 10.0 } else { 7.0 };
        let fill = dot_color(card.dot_kind, active, p);
        let label = format!("Turn {} of {}: {}", idx + 1, total, card.preview_prompt);
        let dot_btn = el()
            .key(turn_dot_key(idx))
            .role("button")
            .label(label)
            .focusable(true)
            .focus_default(p)
            .w(20.0)
            .h(20.0)
            .items_center()
            .justify_center()
            .radius(RADII.pill)
            .hover_fill(p.list_hover)
            .on_press(move |h: &mut H, tx: &mut Tx| {
                let cards = cards_for_host(h);
                if h.transcript_ui_mut().turn_deck.jump_to_cards(idx, &cards, true) {
                    tx.scroll_to_y(TURN_DECK_STAGE_KEY, 0.0);
                }
            })
            .on_hover_change(move |h: &mut H, inside, _| {
                let ui = &mut h.transcript_ui_mut().turn_deck;
                if inside {
                    ui.hovered_dot = Some(idx);
                } else if ui.hovered_dot == Some(idx) {
                    ui.hovered_dot = None;
                }
            })
            .on_focus_change(move |h: &mut H, focused, _| {
                let ui = &mut h.transcript_ui_mut().turn_deck;
                if focused {
                    ui.hovered_dot = Some(idx);
                } else if ui.hovered_dot == Some(idx) {
                    ui.hovered_dot = None;
                }
            })
            .child(el().w(size).h(size).circle().fill(fill));
        dots = dots.child(dot_btn);
    }
    if window.has_later {
        dots = dots.child(text("·").font(t.mini).color(p.text3).a11y_hidden());
    }

    let mut rail_row = row().items_center().gap(8.0).child(dots);
    if let Some(hidx) = hovered.filter(|&i| i < total) {
        let peek = &cards[hidx];
        let mut tip = row()
            .key("turn-dot-tooltip")
            .items_center()
            .gap(6.0)
            .max_w(240.0)
            .px(10.0)
            .py(6.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .child(text(peek.preview_prompt.clone()).font(t.small).color(p.text).truncate().min_w(0.0));
        if let Some(badge) = &peek.preview_badge {
            tip = tip.child(
                el().px(6.0)
                    .py(1.0)
                    .radius(RADII.menu)
                    .fill(p.well)
                    .child(text(badge.clone()).font(t.mini).color(p.text2).nowrap()),
            );
        }
        rail_row = rail_row.child(p.apply_shadows(tip, p.elevation.popover));
    }
    rail_row
}

fn turn_peek_button<H: TranscriptHost + 'static>(
    key: &'static str,
    prev: bool,
    card: &TurnCard,
    p: &Pal,
    t: &Type,
) -> El {
    let glyph = if prev { &lucide::CHEVRON_UP } else { &lucide::CHEVRON_DOWN };
    let direction_label = if prev { "Previous turn" } else { "Next turn" };
    let target_index = card.index;
    let label = format!("{direction_label}: {}", card.preview_prompt);
    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .focus_default(p)
        .w_full()
        .max_w(520.0)
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .radius(RADII.dialog)
        .fill(p.popover)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            let cards = cards_for_host(h);
            if h.transcript_ui_mut().turn_deck.jump_to_cards(target_index, &cards, true) {
                tx.scroll_to_y(TURN_DECK_STAGE_KEY, 0.0);
            }
        })
        .child(icon(glyph, 14.0).color(p.text3).a11y_hidden())
        .child(text(card.preview_prompt.clone()).font(t.small).color(p.text2).truncate().min_w(0.0).grow(1.0));
    if let Some(badge) = &card.preview_badge {
        btn = btn.child(text(badge.clone()).font(t.mini).color(p.text3).nowrap());
    }
    p.apply_shadows(btn, p.elevation.control)
}

/// Calm single AI working bubble (`WorkingBubble`). Clicking toggles `TurnWorkTracePopover`.
fn working_bubble<H: TranscriptHost + 'static>(
    card_id: &str,
    phase: &WorkingBubblePhase,
    trace_open: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let is_warning = phase.tone == WorkingBubbleTone::Warning;
    let id = card_id.to_owned();
    let label_el = if is_warning {
        el().px(8.0)
            .py(2.0)
            .radius(RADII.menu)
            .fill(p.status(Tone::Warning).surface)
            .child(text(phase.label.clone()).font(t.small_strong).color(p.status(Tone::Warning).ink).truncate())
    } else {
        text(phase.label.clone()).font(t.small_strong).color(p.text2).truncate()
    };

    let mut btn = row()
        .key(WORKING_BUBBLE_KEY)
        .role("button")
        .label(format!("{}. Open work trace.", phase.label))
        .expanded(trace_open)
        .focusable(true)
        .focus_default(p)
        .items_center()
        .gap(10.0)
        .px(14.0)
        .py(10.0)
        .radius(RADII.dialog)
        .fill(p.popover)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            let ui = &mut h.transcript_ui_mut().turn_deck;
            if ui.work_trace_open.as_deref() == Some(id.as_str()) {
                ui.set_work_trace_open(None);
                tx.focus(WORKING_BUBBLE_KEY, true);
            } else {
                ui.set_work_trace_open(Some(id.clone()));
                tx.focus(WORK_TRACE_POPOVER_KEY, true);
            }
        })
        .child(
            icon(&lucide::SPARKLES, 16.0)
                .color(if is_warning { p.status(Tone::Warning).ink } else { p.text })
                .a11y_hidden(),
        )
        .child(label_el);

    if let Some(counter) = &phase.counter {
        btn = btn.child(text(counter.clone()).font(t.mini).color(p.text3).nowrap());
    }
    btn = btn.child(icon(&lucide::CHEVRON_RIGHT, 14.0).color(p.text3).a11y_hidden());
    p.apply_shadows(btn, p.elevation.popover)
}

/// Opt-in Work Trace popover (`TurnWorkTracePopover`): unmounted while closed.
fn work_trace_popover<H: TranscriptHost + 'static>(
    host: &H,
    card_id: &str,
    timeline: Option<&GenerationTimeline>,
    reasoning_text: &str,
    suppressed_narration: &[String],
    streaming: bool,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let return_key = work_trace_trigger_key(card_id);
    let return_key_btn = return_key.clone();
    let trace_scroll = host.transcript_ui().turn_deck.trace_scroll.clone();
    let mut body = col()
        .key(WORK_TRACE_POPOVER_KEY)
        .role("dialog")
        .label("Work trace")
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .max_w(448.0) // dialog-size: ok work trace popover
        .max_h(384.0) // dialog-size: ok work trace popover
        .scroll(ScrollSpec::default())
        .on_scroll_offset(move |pos| trace_scroll.set(Some(pos)))
        .gap(12.0)
        .padding(12.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .on_key(move |h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                h.transcript_ui_mut().turn_deck.set_work_trace_open(None);
                tx.focus(return_key.clone(), true);
                return true;
            }
            if !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && !ev.mods.shift
                && scroll_trace_by_key(&h.transcript_ui().turn_deck, &ev.key, true, tx)
            {
                return true;
            }
            false
        });

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(text("Work trace").font(t.small_strong).color(p.text))
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(text(if streaming { "Working…" } else { "Completed" }).font(t.mini).color(p.text3))
                .child(
                    Button::<H>::new("turn-work-trace-close", "Close work trace")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .reduced(theme.reduced_motion)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.transcript_ui_mut().turn_deck.set_work_trace_open(None);
                            tx.focus(return_key_btn.clone(), true);
                        })
                        .build(p, t),
                ),
        );
    body = body.child(header);

    let has_reasoning = !reasoning_text.trim().is_empty();
    let has_steps = timeline.is_some_and(|tl| !tl.steps.is_empty());
    let has_suppressed = !suppressed_narration.is_empty();

    if has_reasoning {
        let r_key = format!("{card_id}-trace-reasoning");
        let r_ui = host.transcript_ui().reasoning(&r_key);
        body = body.child(reasoning::view::<H>(
            &ReasoningProps {
                key: &r_key,
                content: reasoning_text,
                streaming,
                active: streaming && !has_steps,
                label: "Reasoning",
                paused: host.window_hidden(),
            },
            &r_ui,
            theme,
        ));
    }

    if let Some(tl) = timeline
        && has_steps
    {
        let feed_key = trace_feed_key(card_id);
        if let Some(model) = activity_feed::FeedModel::new(Some(tl), WorkDetailsMode::Verbose, true, Some(true)) {
            let slots =
                FeedSlots { command_outputs: Some(&host.transcript_ui().command_outputs), ..FeedSlots::default() };
            body =
                body.child(activity_feed::view_with_slots::<H>(&feed_key, &model, host.window_hidden(), theme, &slots));
        }
    }

    if has_suppressed {
        let mut notes = col().gap(6.0).pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], p.separator);
        notes = notes.child(text("Intermediate notes").font(t.mini).color(p.text3));
        for note in suppressed_narration {
            notes = notes.child(text(note.clone()).font(t.small).color(p.text2).wrap());
        }
        body = body.child(notes);
    }

    if !has_reasoning && !has_steps && !has_suppressed {
        body = body.child(
            text("No tool calls or thinking steps were recorded for this reply.").font(t.small).color(p.text3).wrap(),
        );
    }

    p.apply_shadows(body, p.elevation.popover)
}

/// Minimized-by-default outcome strip directly beneath an AI answer bubble (`OutcomeShelf`).
fn outcome_shelf<H: TranscriptHost + 'static>(
    host: &H,
    card_id: &str,
    outcomes: &[TurnOutcome],
    timeline: Option<&GenerationTimeline>,
    theme: &MarkdownTheme,
) -> Option<El> {
    if outcomes.is_empty() {
        return None;
    }
    let p = &theme.pal;
    let t = &theme.ty;
    let expanded = host.transcript_ui().turn_deck.outcome_shelf_expanded.contains(card_id);
    let mut pills = row().w_full().flex_wrap().items_center().gap(6.0);

    for (idx, outcome) in outcomes.iter().enumerate() {
        match outcome {
            TurnOutcome::Issue { label, .. } => {
                let cid = card_id.to_owned();
                pills = pills.child(
                    Button::<H>::new(format!("outcome-issue-{card_id}-{idx}"), label.clone())
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .icon(&lucide::TRIANGLE_ALERT)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            h.transcript_ui_mut().turn_deck.set_work_trace_open(Some(cid.clone()));
                            tx.focus(WORK_TRACE_POPOVER_KEY, true);
                        })
                        .build(p, t),
                );
            }
            TurnOutcome::Diff { files, total_additions, total_deletions } => {
                let count = files.len();
                let summary = if count == 1 {
                    format!("1 file +{total_additions}/-{total_deletions}")
                } else {
                    format!("{count} files +{total_additions}/-{total_deletions}")
                };
                let focus = files.first().map(|f| f.path.clone());
                let highlights: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
                pills = pills.child(
                    Button::<H>::new(format!("outcome-diff-{card_id}-{idx}"), summary)
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .icon(&lucide::FILE_DIFF)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h: &mut H, tx| {
                            h.open_review_focus(focus.as_deref(), &highlights, tx);
                        })
                        .build(p, t),
                );
            }
            TurnOutcome::Subagent { label, run_ids, .. } => {
                let first_run = run_ids.first().cloned();
                pills = pills.child(
                    Button::<H>::new(format!("outcome-subagent-{card_id}-{idx}"), label.clone())
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .icon(&lucide::USERS)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h: &mut H, tx| {
                            if let Some(run_id) = &first_run {
                                h.open_subagent(run_id, tx);
                            }
                        })
                        .build(p, t),
                );
            }
            TurnOutcome::Check { title, .. } => {
                pills = pills.child(
                    row()
                        .key(format!("outcome-check-{card_id}-{idx}"))
                        .items_center()
                        .gap(4.0)
                        .px(8.0)
                        .py(4.0)
                        .radius(RADII.menu)
                        .fill(p.status(Tone::Green).surface)
                        .child(icon(&lucide::CHECK, 12.0).color(p.status(Tone::Green).ink).a11y_hidden())
                        .child(
                            text(title.clone()).font(t.mini).color(p.status(Tone::Green).ink).truncate().max_w(220.0),
                        ),
                );
            }
            TurnOutcome::Artifact { title, .. } => {
                pills = pills.child(
                    row()
                        .key(format!("outcome-artifact-{card_id}-{idx}"))
                        .items_center()
                        .gap(4.0)
                        .px(8.0)
                        .py(4.0)
                        .radius(RADII.menu)
                        .fill(p.well)
                        .child(icon(&lucide::FILE_TEXT, 12.0).color(p.text2).a11y_hidden())
                        .child(text(title.clone()).font(t.mini).color(p.text2).truncate().max_w(200.0)),
                );
            }
            TurnOutcome::Recording { title, .. } => {
                pills = pills.child(
                    row()
                        .key(format!("outcome-recording-{card_id}-{idx}"))
                        .items_center()
                        .gap(4.0)
                        .px(8.0)
                        .py(4.0)
                        .radius(RADII.menu)
                        .fill(p.well)
                        .child(icon(&lucide::VIDEO, 12.0).color(p.text2).a11y_hidden())
                        .child(text(title.clone()).font(t.mini).color(p.text2).truncate().max_w(200.0)),
                );
            }
            TurnOutcome::Image { attachment, .. } | TurnOutcome::File { attachment } => {
                pills = pills.child(
                    row()
                        .key(format!("outcome-att-{card_id}-{idx}"))
                        .items_center()
                        .gap(4.0)
                        .px(8.0)
                        .py(4.0)
                        .radius(RADII.menu)
                        .fill(p.well)
                        .child(icon(&lucide::PAPERCLIP, 12.0).color(p.text2).a11y_hidden())
                        .child(
                            text(attachment.name.as_str().to_owned())
                                .font(t.mini)
                                .color(p.text2)
                                .truncate()
                                .max_w(180.0),
                        ),
                );
            }
        }
    }

    let toggle_id = card_id.to_owned();
    let toggle_label = if expanded { "Hide details" } else { "Details" };
    pills = pills.child(
        Button::<H>::new(format!("outcome-toggle-{card_id}"), toggle_label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .reduced(theme.reduced_motion)
            .on_press(move |h: &mut H, _| {
                let set = &mut h.transcript_ui_mut().turn_deck.outcome_shelf_expanded;
                if set.contains(&toggle_id) {
                    set.remove(&toggle_id);
                } else {
                    set.insert(toggle_id.clone());
                }
            })
            .build(p, t)
            .expanded(expanded),
    );

    let mut shelf = col().key(format!("{OUTCOME_SHELF_KEY}-{card_id}")).w_full().gap(6.0).child(pills);

    if expanded {
        let mut details = col().w_full().gap(6.0).padding(10.0).radius(RADII.card).fill(p.well);
        if let Some(tl) = timeline
            && !tl.steps.is_empty()
        {
            details = details.child(text(summarize_activity(tl)).font(t.mini).color(p.text3));
        }
        for outcome in outcomes {
            if let TurnOutcome::Diff { files, .. } = outcome {
                let all_paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
                for file in files {
                    let focus_path = file.path.clone();
                    let highlights = all_paths.clone();
                    details = details.child(
                        row()
                            .key(format!("outcome-file-{card_id}-{}", file.path))
                            .role("button")
                            .label(format!("Inspect {} in Review", file.path))
                            .focusable(true)
                            .focus_default(p)
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px(8.0)
                            .py(4.0)
                            .radius(RADII.menu)
                            .hover_fill(p.list_hover)
                            .on_press(move |h: &mut H, tx: &mut Tx| {
                                h.open_review_focus(Some(&focus_path), &highlights, tx);
                            })
                            .child(text(file.path.clone()).font(t.small).color(p.text).truncate().min_w(0.0).grow(1.0))
                            .child(
                                text(format!("+{} -{}", file.additions, file.deletions))
                                    .font(t.mini)
                                    .color(p.text3)
                                    .nowrap(),
                            ),
                    );
                }
            }
        }
        shelf = shelf.child(details);
    }

    Some(shelf)
}

#[allow(clippy::too_many_arguments, reason = "renders every card section with shared Find painter")]
fn active_turn_card<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    card: &TurnCard,
    total_cards: usize,
    theme: &MarkdownTheme,
    find: Option<&chat_find_bar::FindPaint<'_>>,
) -> El {
    let snap = host.transcript();
    let ui = host.transcript_ui();
    let p = &theme.pal;
    let t = &theme.ty;
    let live_tl = host.live_timeline().or(snap.timeline.as_ref());
    let summary_first_user =
        snap.can_fork_with_summary.then(|| snap.messages.iter().position(|m| m.role == ChatRole::User));

    let mut card_col = col().key(format!("{TURN_CARD_PREFIX}{}", card.id)).w_full().gap(16.0);

    // Compositor-only vertical entrance animation on wheel/click steps; disabled on keyboard steps
    // and under Reduce Motion (`origin/main` `#1128`).
    if !theme.reduced_motion && ui.turn_deck.animate_step && ui.turn_deck.last_direction != 0 {
        let dy = if ui.turn_deck.last_direction > 0 { 8.0 } else { -8.0 };
        let motion = Motion::new(false).fast();
        card_col = card_col
            .transition(Transition::offset(0.0, dy).combined(Transition::opacity()))
            .transition_motion(motion, motion);
    }

    // 0. Standalone system message card.
    if let Some(sys_idx) = card.system_message_index
        && let Some(sys_msg) = snap.messages.get(sys_idx)
    {
        let row_key = format!("message:{}", sys_msg.id);
        let scope = format!("{}:{row_key}", snap.chat_id);
        card_col = card_col.child(chat_find_bar::painted(
            find,
            bubble::assistant_text::<H>(
                host,
                &format!("{row_key}-text-0"),
                &scope,
                sys_msg.content.as_str(),
                false,
                theme,
            ),
        ));
        if let Some(summary) = host.fork_summary_slot(&sys_msg.id) {
            card_col = card_col.child(chat_find_bar::painted(find, summary));
        }
    }

    // 1. User prompt (+ hook-blocked callout, fork summary, and any mid-run steered follow-ups).
    if let Some(u_idx) = card.user_message_index
        && let Some(user_msg) = snap.messages.get(u_idx)
    {
        let row_key = format!("message:{}", user_msg.id);
        let offer = fork_offer(snap, u_idx, user_msg, summary_first_user);
        card_col =
            card_col.child(bubble::user_message_with_find(host, &row_key, user_msg, offer.as_ref(), true, theme, find));
        if let Some(blocked) = &user_msg.hook_blocked {
            card_col = card_col.child(chat_find_bar::painted(
                find,
                callouts::hook_blocked(&format!("{row_key}-hook-blocked"), blocked.reason.as_str(), theme),
            ));
        }
        if let Some(summary) = host.fork_summary_slot(&user_msg.id) {
            card_col = card_col.child(chat_find_bar::painted(find, summary));
        }
    }

    for &s_idx in &card.steered_user_indices {
        if let Some(steered) = snap.messages.get(s_idx) {
            let row_key = format!("message:{}", steered.id);
            let offer = fork_offer(snap, s_idx, steered, summary_first_user);
            card_col = card_col.child(bubble::user_message_with_find(
                host,
                &row_key,
                steered,
                offer.as_ref(),
                true,
                theme,
                find,
            ));
            if let Some(blocked) = &steered.hook_blocked {
                card_col = card_col.child(chat_find_bar::painted(
                    find,
                    callouts::hook_blocked(&format!("{row_key}-hook-blocked"), blocked.reason.as_str(), theme),
                ));
            }
            if let Some(summary) = host.fork_summary_slot(&steered.id) {
                card_col = card_col.child(chat_find_bar::painted(find, summary));
            }
        }
    }

    // 2. Notices attached to this card (`AgentNoticeCard`).
    for &n_idx in &card.notice_indices {
        if let Some(notice_msg) = snap.messages.get(n_idx) {
            let row_key = format!("message:{}", notice_msg.id);
            if let Some(parsed) = notice_card::parse_notice(notice_msg) {
                card_col = card_col.child(chat_find_bar::painted(
                    find,
                    notice_card::notice_card(host, &row_key, notice_msg, &parsed, theme),
                ));
            } else {
                let scope = format!("{}:{row_key}", snap.chat_id);
                card_col = card_col.child(chat_find_bar::painted(
                    find,
                    bubble::assistant_text::<H>(
                        host,
                        &format!("{row_key}-notice"),
                        &scope,
                        notice_msg.content.as_str(),
                        false,
                        theme,
                    ),
                ));
            }
        }
    }

    // 3. Assistant reply (settled or live), preserving every rich attachment, visual, recap,
    // subagent chip, provider-failure recovery callout, fork summary, footer, and action.
    let settled_assistant = card.assistant_message_index.and_then(|i| snap.messages.get(i).map(|m| (i, m)));
    let (raw_content, timeline, reasoning_str, shown_attachments, visual_attachments, msg_key, streaming, subagent_ref) =
        if card.is_live {
            (
                snap.streaming_text.as_deref().unwrap_or(""),
                live_tl,
                snap.streaming_reasoning.as_deref().unwrap_or(""),
                snap.streaming_artifacts.clone(),
                &snap.streaming_artifacts[..],
                plan.live_key.as_ref().map_or_else(|| "live".to_owned(), |(_, k)| k.clone()),
                true,
                None,
            )
        } else if let Some((_, assistant)) = settled_assistant {
            (
                assistant.content.as_str(),
                assistant.timeline.as_ref(),
                assistant.reasoning.as_deref().unwrap_or(""),
                attachments::attachments_shown_with_visuals(assistant),
                assistant.attachments.as_deref().unwrap_or(&[]),
                format!("message:{}", assistant.id),
                false,
                aiden_transcript_core::subagent_view::parse_message_subagent_reference(assistant),
            )
        } else {
            ("", None, "", Vec::new(), &[][..], card.id.clone(), false, None)
        };

    let extracted = extract_final_answer(raw_content, timeline, reasoning_str, streaming);
    let trace_open = ui.turn_deck.work_trace_open.as_deref() == Some(card.id.as_str());
    let has_trace_content = timeline.is_some_and(|tl| !tl.steps.is_empty())
        || !reasoning_str.trim().is_empty()
        || !extracted.suppressed_narration.is_empty();

    if streaming && (extracted.working_before_final_answer || snap.agent_activity.is_some()) {
        let phase = resolve_working_bubble_phase(snap.agent_activity.as_ref(), timeline);
        card_col = card_col.child(working_bubble::<H>(&card.id, &phase, trace_open, p, t));
    }

    let mut assistant_items: Vec<El> = Vec::new();
    let has_answer_text = !extracted.final_content.trim().is_empty();
    let scope = format!("{}:{msg_key}", snap.chat_id);
    if has_answer_text {
        let md = col().key(format!("{msg_key}-answer-wrap")).w_full().min_w(0.0).child(bubble::assistant_text::<H>(
            host,
            &format!("{msg_key}-answer"),
            &scope,
            &extracted.final_content,
            streaming,
            theme,
        ));
        assistant_items.push(chat_find_bar::painted(find, md));
    }

    // Live image generation placeholders (`generate_image`).
    let paused = host.window_hidden() || ui.far;
    if streaming {
        let generating = crate::image_generation::reconcile(
            &ui.image_slots,
            crate::image_generation::SlotsInput {
                timeline,
                attachments: &shown_attachments,
                placements: &snap.streaming_artifact_placements,
                now: host.now_ms(),
            },
        );
        for slot in &generating.slots {
            assistant_items.push(crate::image_generation::view(host, &msg_key, slot, paused, theme));
        }
    }

    // Attachments (rendered even for image-only replies with empty prose — M1).
    let image_chat = host.image_actions_offered().then_some(snap.chat_id.as_str());
    if !shown_attachments.is_empty()
        && let Some(atts_el) = attachments::view(host, &msg_key, &shown_attachments, false, image_chat, theme)
    {
        assistant_items.push(chat_find_bar::painted(find, atts_el));
    }

    // Native UI visuals, HTML artifacts, and live drafts (B2).
    if streaming {
        for (call_id, draft) in &snap.streaming_html_drafts {
            assistant_items.push(visuals::html_draft_view::<H>(host, call_id, draft, theme, host.now_ms() / 1000.0));
        }
        for item in &snap.streaming_html_artifacts {
            let is_wide = snap.streaming_wide_visuals.contains(&item.media_id);
            assistant_items.push(visuals::html_visual_view::<H>(host, item, is_wide, theme));
        }
        for visual in &snap.streaming_ui_visuals {
            assistant_items.push(visuals::native_visual_view::<H>(
                host,
                None,
                visual,
                false,
                visual_attachments,
                theme,
            ));
        }
        for draft in snap.streaming_ui_drafts.values() {
            assistant_items.push(visuals::native_visual_view::<H>(host, None, draft, true, &[], theme));
        }
    } else if let Some((_, assistant)) = settled_assistant {
        let _ = image_placements(assistant);
        let (html_visuals, _, html_wide) = visuals::parse_message_html_visuals(assistant);
        for item in &html_visuals {
            let is_wide = html_wide.contains(&item.media_id);
            assistant_items.push(visuals::html_visual_view::<H>(host, item, is_wide, theme));
        }
        for visual in &visuals::parse_message_ui_visuals(assistant) {
            assistant_items.push(visuals::native_visual_view::<H>(
                host,
                Some(assistant.id.as_str()),
                visual,
                false,
                visual_attachments,
                theme,
            ));
        }
    }

    // Timeline recaps: browser recordings, AskUserQuestion recaps, web extraction recaps (B2).
    if let Some(tl) = timeline {
        for step in &tl.steps {
            let AgentStep::Tool(tool) = step else { continue };
            if let Some(rec) = recording(tool)
                && let Some(rec_card) = host.browser_recording_view(&format!("{msg_key}-recording-{}", tool.id), rec)
            {
                assistant_items.push(chat_find_bar::painted(find, rec_card));
            }
            if is_questionnaire_step(step)
                && let Some(r) =
                    questionnaire(tool).and_then(aiden_composer_core::ask_user_question::parse_ask_user_question_recap)
            {
                assistant_items.push(chat_find_bar::painted(
                    find,
                    recap::view(&format!("{msg_key}-questionnaire-{}", tool.id), &r, theme),
                ));
            }
            if let Some(ext) = extraction(tool).and_then(web_extract_recap::parse_recap_value) {
                assistant_items.push(chat_find_bar::painted(
                    find,
                    web_extract_recap::view(&format!("{msg_key}-extraction-{}", tool.id), &ext, theme),
                ));
            }
        }
    }

    // The apps this turn's finished connector calls showed (`McpAppSlot`).
    if let Some(tl) = timeline {
        assistant_items.extend(crate::mcp_app_view::row_slot::<H>(host, &tl.generation_id, &tl.steps, theme));
    }

    // Subagent chips attached to this reply (B2).
    if snap.subagents_enabled {
        if streaming && !snap.live_subagents.is_empty() {
            if let Some(sub_el) = subagent_chips::view::<H>(
                host,
                SubagentChipsProps { reference: None, runs: &snap.live_subagents, post_turn: false, slot_id: "live" },
                theme,
            ) {
                assistant_items.push(sub_el);
            }
        } else if let Some(reference) = subagent_ref.as_ref()
            && let Some(sub_el) = subagent_chips::view::<H>(
                host,
                SubagentChipsProps {
                    reference: Some(reference),
                    runs: &snap.background_subagents,
                    post_turn: false,
                    slot_id: &card.id,
                },
                theme,
            )
        {
            assistant_items.push(sub_el);
        }
    }

    // Provider-failure callout + Retry now / Switch model actions (B2).
    if let Some((_, assistant)) = settled_assistant {
        if let Some(failure) = parse_provider_failure_v1(assistant.provider_failure.as_ref()) {
            assistant_items.push(chat_find_bar::painted(
                find,
                callouts::provider_failure::<H>(
                    &format!("{msg_key}-failure"),
                    &assistant.id,
                    &failure,
                    snap.failure_actions.as_ref(),
                    theme,
                ),
            ));
        }
        if let Some(summary) = host.fork_summary_slot(&assistant.id) {
            assistant_items.push(chat_find_bar::painted(find, summary));
        }
    }

    // Quiet action strip: Copy / Fork / Read Aloud / TurnFooter + Inspect work trigger (M1 + B2).
    let actions_key = format!("{msg_key}-actions");
    let copied = ui.copied.as_ref().is_some_and(|(k, _)| *k == format!("{actions_key}-copy"));
    let reply_fork = settled_assistant.and_then(|(idx, m)| fork_offer(snap, idx, m, summary_first_user));
    let footer_arg = settled_assistant.map(|(_, m)| (format!("{msg_key}-footer"), m));
    let read_aloud = settled_assistant
        .and_then(|(_, m)| snap.read_aloud.as_ref().filter(|ra| ra.message_id == m.id))
        .filter(|_| !streaming);
    let mut action_strip = row().w_full().items_center().gap(6.0);
    let mut has_action_strip = false;
    if has_trace_content {
        let trace_cid = card.id.clone();
        let trig_key = work_trace_trigger_key(&card.id);
        let trig_return = trig_key.clone();
        action_strip = action_strip.child(
            Button::<H>::new(trig_key, "Inspect work")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::LIST_TREE)
                .reduced(theme.reduced_motion)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    let deck = &mut h.transcript_ui_mut().turn_deck;
                    if deck.work_trace_open.as_deref() == Some(trace_cid.as_str()) {
                        deck.set_work_trace_open(None);
                        tx.focus(trig_return.clone(), true);
                    } else {
                        deck.set_work_trace_open(Some(trace_cid.clone()));
                        tx.focus(WORK_TRACE_POPOVER_KEY, true);
                    }
                })
                .build(p, t)
                .expanded(trace_open),
        );
        has_action_strip = true;
    }
    if has_answer_text || reply_fork.is_some() {
        let running = streaming && !snap.stream_complete;
        action_strip =
            action_strip.child(el().grow(1.0).min_w(0.0).child(bubble::message_actions_with_read_aloud::<H>(
                host,
                &actions_key,
                if has_answer_text { &extracted.final_content } else { "" },
                running,
                footer_arg.as_ref().map(|(k, m)| (k.as_str(), *m)),
                if streaming { None } else { reply_fork.as_ref() },
                copied,
                read_aloud,
                theme,
                find,
            )));
        has_action_strip = true;
    } else if let Some((fk, m)) = &footer_arg
        && let Some(footer_el) = bubble::turn_footer_with_find(fk, m, theme, find)
    {
        action_strip = action_strip.child(footer_el);
        has_action_strip = true;
    }
    if has_action_strip {
        assistant_items.push(action_strip);
    }

    if !assistant_items.is_empty() {
        card_col = card_col.child(
            col()
                .key(format!("turn-assistant-bubble-{}", card.id))
                .w_full()
                .gap(8.0)
                .hover_group()
                .children(assistant_items),
        );
    }

    if trace_open {
        card_col = card_col.child(work_trace_popover(
            host,
            &card.id,
            timeline,
            reasoning_str,
            &extracted.suppressed_narration,
            streaming,
            theme,
        ));
    }

    let outcomes = derive_turn_outcomes(timeline, &shown_attachments, subagent_ref.as_ref());
    if let Some(shelf) = outcome_shelf(host, &card.id, &outcomes, timeline, theme) {
        card_col = card_col.child(shelf);
    }

    // 4. Latest-card tail slots: background subagent cards, interrupted reply callout, generation
    // error callout, and inline approval slot (B2).
    if card.index + 1 == total_cards {
        for bg in background_subagent_cards(host, plan, theme) {
            card_col = card_col.child(bg);
        }
        for slot in TailSlot::ALL {
            if let Some(el) = tail_slot(host, plan, live_tl, theme, slot, find) {
                card_col = card_col.child(el);
            }
        }
        if let Some(approval) = host.approval_slot() {
            card_col = card_col.child(approval);
        }
    }

    card_col
}

/// Runs Find-in-chat match painting over a single `TurnCard` so Find counts and numbers matches
/// identically to what `active_turn_card` renders (M4).
pub(crate) fn scan_card_for_find<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    card: &TurnCard,
    total_cards: usize,
    theme: &MarkdownTheme,
    find: Option<&chat_find_bar::FindPaint<'_>>,
) {
    let _ = active_turn_card(host, plan, card, total_cards, theme, find);
}

fn card_find_paint<'a, H: TranscriptHost>(
    host: &'a H,
    card_id: &str,
    pal: &'a Pal,
) -> Option<chat_find_bar::FindPaint<'a>> {
    let find = &host.transcript_ui().find;
    if !find.open {
        return None;
    }
    let start = find.row_start(card_id)?;
    chat_find_bar::FindPaint::row(&find.query.text, pal, start, find.current)
}

/// Renders the magnetic turn-card deck inside the transcript region.
#[allow(clippy::too_many_arguments, reason = "matches transcript chrome layout parameters")]
pub fn view<H: TranscriptHost + 'static>(
    host: &H,
    plan: &RowPlan,
    theme: &MarkdownTheme,
    toolbar_h: f32,
    footer_h: f32,
    gutter: f32,
    max_width: Option<f32>,
    viewport_h: f32,
) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let cards = cards_for_host(host);
    let total = cards.len();
    let active_index = host.transcript_ui().turn_deck.resolved_index_for_cards(&cards);
    let has_rail = total > 1;
    let stage_scroll = host.transcript_ui().turn_deck.stage_scroll.clone();

    let mut stage = col()
        .key(TURN_DECK_STAGE_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_scroll_offset(move |pos| stage_scroll.set(Some(pos)))
        .items_center()
        .pt(toolbar_h + 16.0)
        .pb(footer_h + 24.0)
        .pl(if has_rail { 44.0 } else { 16.0 })
        .pr(gutter + 16.0);

    let mut column = col().w_full().gap(12.0).items_center();
    if let Some(max_w) = max_width {
        column = column.max_w(max_w);
    }

    if active_index > 0
        && let Some(prev_card) = cards.get(active_index - 1)
    {
        column = column.child(turn_peek_button::<H>(TURN_PEEK_PREV_KEY, true, prev_card, p, t));
    }
    if let Some(active_card) = cards.get(active_index) {
        let find = card_find_paint(host, &active_card.id, p);
        column = column.child(active_turn_card(host, plan, active_card, total, theme, find.as_ref()));
    }
    if active_index + 1 < total
        && let Some(next_card) = cards.get(active_index + 1)
    {
        column = column.child(turn_peek_button::<H>(TURN_PEEK_NEXT_KEY, false, next_card, p, t));
    }
    stage = stage.child(column);

    let mut deck = col()
        .key(TURN_DECK_KEY)
        .role("region")
        .label("Chat bubbles")
        .focusable(true)
        .tab_index(-1)
        .no_focus_ring()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_key(|h: &mut H, ev, tx| handle_deck_key(h, ev, tx))
        .on_wheel(move |h: &mut H, ev: WheelEvent, tx: &mut Tx| {
            let now = h.now_ms();
            let cards = cards_for_host(h);
            h.transcript_ui_mut().turn_deck.handle_wheel(ev, f64::from(viewport_h.max(400.0)), now, &cards, tx)
        })
        .child(stage);

    if has_rail {
        deck = deck.child(el().pin(Some(12.0), Some(toolbar_h + 48.0), None, None).child(scrubber_rail(
            host,
            &cards,
            active_index,
            p,
            t,
        )));
    }

    // Polite live status announcing active turn position when stepping.
    if total > 0 {
        deck = deck.child(
            text(format!("Turn {} of {total}", active_index + 1))
                .key("turn-deck-status")
                .role("status")
                .live_region(LiveRegion::Polite)
                .w(0.0)
                .h(0.0)
                .clip_x(),
        );
    }

    deck
}

#[cfg(test)]
mod tests;

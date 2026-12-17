//! The Bot bubble heads layer and mini chat: real state machine + Rune UI.
//! Mirrors `renderer/bot-bubbles/bot-bubble-heads.tsx` and
//! `renderer/bot-bubbles/bot-bubble-mini-chat.tsx`.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{self, Button};
use aiden_ui::components::overlay::{MenuHandlers, MenuItem, menu};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Motion, Pal, ShapeExt, Type};
use rune::{
    Anim, Curve, Drag, Easing, El, HasPopup, Key, LineCap, LoopSpec, Phase, ScrollSpec, Shadow, Shape, TextEdit, Tx,
    auto_grow, canvas, col, el, icon, row, text, text_input,
};

use crate::head_layout::{
    BubbleArea, CLOSE_TARGET_SIZE, HEAD_SIZE, HeadPosition, HeadSpot, MiniChatPlacement, PeekPlacement, StackInput,
    Velocity, close_target_centre, is_over_close_target, mini_chat_placement, move_stacked_head_with_key,
    parse_head_move_key, peek_placement, place_head_in_stack, release_head, share_to_y, stack_heads, y_to_share,
};
use crate::head_status::{
    BOT_UNAVAILABLE_LABEL, BOT_WAITING_LINE, BOT_WORKING_LINE, BotHeadStatus, BotLiveSnapshotData, BotLiveSummaryData,
    BotSessionKind, BotTranscriptEntry, bot_head_label, bot_last_reply_at, bot_unread_badge, compute_bot_head_status,
};
use crate::shared::{BotBubble, BotBubbleHost, BotBubblePlacement, BotBubbleSide};

/// A press that moves less than this is a click, not a drag.
pub const DRAG_THRESHOLD: f64 = 4.0;
/// Pointer samples this recent set a flick's speed.
pub const FLICK_WINDOW_MS: f64 = 90.0;
/// Hovering this long shows the peek.
pub const PEEK_DELAY_MS: u64 = 450;
/// The mini chat's exit is over by now even if no animation end was heard.
pub const MINI_CHAT_EXIT_FALLBACK_MS: u64 = 400;
/// A head waits this long for its Bot's photo before it shows the drawn face instead.
pub const HEAD_PHOTO_WAIT_MS: u64 = 600;

/// Generate a fresh RFC 4122 UUID v4 string for `bots:send` request deduplication.
pub fn new_request_uuid_v4() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(seq);
    let a = h1.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(seq.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let b = h2.finish();
    let bytes_a = a.to_le_bytes();
    let bytes_b = b.to_le_bytes();
    let mut u = [0u8; 16];
    u[..8].copy_from_slice(&bytes_a);
    u[8..].copy_from_slice(&bytes_b);
    // Version 4 and RFC 4122 variant bits.
    u[6] = (u[6] & 0x0f) | 0x40;
    u[8] = (u[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15],
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPhotoData {
    pub asset_revision: String,
    pub data_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotApprovalPromptData {
    pub bot_id: String,
    pub wait_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
}

impl BotApprovalPromptData {
    /// Human-readable tool label matching `bot-approvals.tsx` (e.g. `"send_email"` -> `"Send email"`).
    pub fn tool_label(&self) -> String {
        let mut out = String::with_capacity(self.tool_name.len());
        let mut first = true;
        for ch in self.tool_name.chars() {
            if ch == '_' || ch == '-' {
                out.push(' ');
            } else if first {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                first = false;
            } else {
                out.push(ch);
            }
        }
        out
    }

    pub fn accessible_region_name(&self, bot_name: &str) -> String {
        format!("Request from {bot_name}: Review before {}", self.tool_label())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BotHeadData {
    pub name: Option<String>,
    pub loading: bool,
    pub snapshot: Option<BotLiveSnapshotData>,
    pub summary: Option<BotLiveSummaryData>,
    pub pending_approvals: Vec<BotApprovalPromptData>,
    /// Latest resolved photo (`Some(None)` = Bot has no photo; `None` = still loading).
    pub latest_photo: Option<Option<BotPhotoData>>,
    /// Photo retained across cache invalidations so heads don't flash to their drawn face.
    pub held_photo: Option<BotPhotoData>,
    pub photo_waited_out: bool,
    /// How long this head has waited for its photo's first answer.
    pub photo_waited_ms: u64,
    /// The live subscription failed before its first snapshot.
    pub failed: bool,
}

impl BotHeadData {
    pub fn set_photo(&mut self, photo: Option<BotPhotoData>) {
        self.latest_photo = Some(photo.clone());
        self.held_photo = photo;
    }

    /// Cache invalidation starts a fresh read while keeping `held_photo` on screen.
    pub fn invalidate_photo(&mut self) {
        self.latest_photo = None;
    }

    pub fn displayed_photo(&self) -> Option<&BotPhotoData> {
        self.held_photo.as_ref()
    }

    pub fn photo_settled(&self) -> bool {
        self.latest_photo.is_some() || self.held_photo.is_some() || self.photo_waited_out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitSurface {
    /// Empty overlay / document background (click-through, tucks open chat).
    Empty,
    /// A bubble head, mini chat, close target, or peek.
    BubbleHit,
    /// A context menu (`[role="menu"]`) or popover.
    Menu,
    /// A dialog (`[role="dialog"]` / `[role="alertdialog"]`) opened from the chat.
    Dialog,
}

impl HitSurface {
    pub fn is_bubble_hit(self) -> bool {
        !matches!(self, Self::Empty)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DragState {
    pub bot_id: String,
    pub x: f64,
    pub y: f64,
    pub hot: bool,
}

#[derive(Clone, Debug)]
struct PointerSample {
    t: f64,
    x: f64,
    y: f64,
}

#[derive(Clone, Debug)]
struct Gesture {
    bot_id: String,
    pointer_id: i64,
    start_x: f64,
    start_y: f64,
    origin: HeadPosition,
    moved: bool,
    samples: Vec<PointerSample>,
}

fn velocity_of(samples: &[PointerSample]) -> Velocity {
    let Some(last) = samples.last() else {
        return Velocity { x: 0.0, y: 0.0 };
    };
    let first = samples.iter().find(|s| last.t - s.t <= FLICK_WINDOW_MS);
    let Some(first) = first else {
        return Velocity { x: 0.0, y: 0.0 };
    };
    let dt = last.t - first.t;
    if dt < 8.0 {
        return Velocity { x: 0.0, y: 0.0 };
    }
    Velocity { x: (last.x - first.x) / dt, y: (last.y - first.y) / dt }
}

/// Persistent mini-chat session (keeps half-written draft while head is dragged or chat is leaving).
#[derive(Clone, Debug, PartialEq)]
pub struct MiniChatSession {
    pub instance_id: u64,
    pub bot_id: String,
    pub draft: TextEdit,
    pub sending: bool,
    pub send_error: Option<String>,
    /// The words and request id in flight, or kept after a failure: the same words sent again
    /// replay under the first request id.
    unsettled: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LeavingChat {
    pub bot_id: String,
    pub placement: MiniChatPlacement,
    pub elapsed_ms: u64,
}

/// What currently holds keyboard focus in the bubble layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BubbleFocusTarget {
    None,
    Head(String),
    Composer(String),
}

/// Working-ring offscreen & document visibility pause tracker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OffscreenPauseTracker {
    pub observed_rings: HashSet<String>,
    pub offscreen_rings: HashSet<String>,
    pub document_hidden: bool,
}

impl OffscreenPauseTracker {
    pub fn observe_ring(&mut self, bot_id: &str) {
        self.observed_rings.insert(bot_id.to_owned());
    }

    pub fn unobserve_ring(&mut self, bot_id: &str) {
        self.observed_rings.remove(bot_id);
        self.offscreen_rings.remove(bot_id);
    }

    pub fn set_ring_intersecting(&mut self, bot_id: &str, is_intersecting: bool) {
        if is_intersecting {
            self.offscreen_rings.remove(bot_id);
        } else {
            self.offscreen_rings.insert(bot_id.to_owned());
        }
    }

    pub fn set_document_hidden(&mut self, hidden: bool) {
        self.document_hidden = hidden;
    }

    pub fn is_ring_offscreen(&self, bot_id: &str) -> bool {
        self.offscreen_rings.contains(bot_id)
    }

    pub fn is_ring_paused(&self, bot_id: &str) -> bool {
        self.document_hidden || self.offscreen_rings.contains(bot_id)
    }
}

/// Side-effect commands emitted by [`BotBubbleHeadsState`] to the host / IPC layer.
#[derive(Clone, Debug, PartialEq)]
pub enum BotBubbleHeadCommand {
    InteractiveChanged(bool),
    DraggingChanged(bool),
    Open {
        bot_id: Option<String>,
        if_open: Option<String>,
    },
    Close {
        bot_id: String,
    },
    Move {
        bot_id: String,
        placement: BotBubblePlacement,
    },
    BringBack {
        bot_id: String,
    },
    /// `follow_up`: the Bot is working, so the words wait for its turn (`whenBusy: "followUp"`).
    Send {
        bot_id: String,
        text: String,
        request_id: String,
        follow_up: bool,
    },
    Stop {
        bot_id: String,
    },
    /// Subscribe again after the live chat failed to load.
    ReloadLive {
        bot_id: String,
    },
    Approve {
        wait_id: String,
        decision: String,
    },
    SubscribeLive {
        bot_id: String,
    },
    UnsubscribeLive {
        bot_id: String,
    },
    MarkViewed {
        bot_id: String,
        reply_at: Option<i64>,
    },
}

/// Complete state machine for the Bot bubble heads layer & mini chat.
#[derive(Clone, Debug)]
pub struct BotBubbleHeadsState {
    pub bubbles: Vec<BotBubble>,
    pub open_bot_id: Option<String>,
    pub area: BubbleArea,
    pub host: BotBubbleHost,
    pub bots: HashMap<String, BotHeadData>,
    pub seen_reply_at: HashMap<String, i64>,
    pub seen_since: i64,
    pub drag: Option<DragState>,
    gesture: Option<Gesture>,
    suppress_click: bool,
    pub pending: HashMap<String, HeadSpot>,
    pub peek_bot_id: Option<String>,
    /// The head under the pointer and how long it has been there, until its peek shows.
    hovering: Option<(String, u64)>,
    pub interactive: bool,
    pub menu_open: bool,
    pub context_menu_bot_id: Option<String>,
    pub menu_highlight: Option<usize>,
    pub focus: BubbleFocusTarget,
    focus_requested: bool,
    /// What the open chat last reported seen, so each finished reply is reported once.
    last_viewed: Option<(String, Option<i64>)>,
    /// Takes the composer's edits when no chat is open.
    spare_edit: TextEdit,
    next_chat_instance: u64,
    pub chat_sessions: HashMap<String, MiniChatSession>,
    last_chat_placement: Option<(String, MiniChatPlacement)>,
    pub leaving_chat: Option<LeavingChat>,
    pub subscribed_bots: HashSet<String>,
    pub offscreen_pause: OffscreenPauseTracker,
    commands: Vec<BotBubbleHeadCommand>,
}

impl BotBubbleHeadsState {
    pub fn new(bubbles: Vec<BotBubble>, open_bot_id: Option<String>, area: BubbleArea, host: BotBubbleHost) -> Self {
        let mut state = Self {
            bubbles,
            open_bot_id: None,
            area,
            host,
            bots: HashMap::new(),
            seen_reply_at: HashMap::new(),
            seen_since: 0,
            drag: None,
            gesture: None,
            suppress_click: false,
            pending: HashMap::new(),
            peek_bot_id: None,
            hovering: None,
            interactive: false,
            menu_open: false,
            context_menu_bot_id: None,
            menu_highlight: None,
            focus: BubbleFocusTarget::None,
            focus_requested: false,
            last_viewed: None,
            spare_edit: TextEdit::new(""),
            next_chat_instance: 0,
            chat_sessions: HashMap::new(),
            last_chat_placement: None,
            leaving_chat: None,
            subscribed_bots: HashSet::new(),
            offscreen_pause: OffscreenPauseTracker::default(),
            commands: Vec::new(),
        };
        // Announce initial non-interactive state on mount.
        state.commands.push(BotBubbleHeadCommand::InteractiveChanged(false));
        state.set_open_bot_id(open_bot_id);
        state.sync_subscriptions_and_rings();
        state
    }

    pub fn take_commands(&mut self) -> Vec<BotBubbleHeadCommand> {
        std::mem::take(&mut self.commands)
    }

    /// Replace what is known about a Bot. While its photo is being read again (`latest_photo`
    /// is `None`) the photo already on the head stays.
    pub fn set_bot_data(&mut self, bot_id: &str, mut data: BotHeadData) {
        if data.latest_photo.is_none()
            && data.held_photo.is_none()
            && let Some(previous) = self.bots.get(bot_id)
        {
            data.held_photo.clone_from(&previous.held_photo);
            data.photo_waited_out |= previous.photo_waited_out || previous.latest_photo.is_some();
            data.photo_waited_ms = previous.photo_waited_ms;
        }
        self.bots.insert(bot_id.to_owned(), data);
        self.sync_subscriptions_and_rings();
        self.maybe_mark_open_viewed();
    }

    pub fn bot_data_mut(&mut self, bot_id: &str) -> &mut BotHeadData {
        self.bots.entry(bot_id.to_owned()).or_default()
    }

    pub fn set_seen_up_to(&mut self, bot_id: &str, at: i64) {
        self.seen_reply_at.insert(bot_id.to_owned(), at);
    }

    /// The overlay was resized, or the window's content area changed.
    pub fn set_area(&mut self, area: BubbleArea) {
        self.area = area;
        self.refresh_chat_placement();
    }

    pub fn invalidate_canonical_photos(&mut self) {
        for data in self.bots.values_mut() {
            data.invalidate_photo();
        }
    }

    pub fn unmount(&mut self) {
        self.interactive = false;
        self.drag = None;
        self.gesture = None;
        self.commands.push(BotBubbleHeadCommand::InteractiveChanged(false));
        self.commands.push(BotBubbleHeadCommand::DraggingChanged(false));
        for bot_id in self.subscribed_bots.drain() {
            self.commands.push(BotBubbleHeadCommand::UnsubscribeLive { bot_id });
        }
    }

    fn set_interactive(&mut self, next: bool) {
        if self.interactive == next {
            return;
        }
        self.interactive = next;
        self.commands.push(BotBubbleHeadCommand::InteractiveChanged(next));
    }

    fn end_drag(&mut self) {
        self.drag = None;
        self.commands.push(BotBubbleHeadCommand::DraggingChanged(false));
    }

    fn spots(&self) -> Vec<(&BotBubble, HeadSpot)> {
        self.bubbles
            .iter()
            .map(|bubble| {
                let spot = self
                    .pending
                    .get(&bubble.bot_id)
                    .copied()
                    .unwrap_or(HeadSpot { side: bubble.placement.side, y: share_to_y(bubble.placement.y, self.area) });
                (bubble, spot)
            })
            .collect()
    }

    fn wanted_spots(&self) -> Vec<StackInput> {
        self.spots()
            .into_iter()
            .map(|(bubble, spot)| StackInput { id: bubble.bot_id.clone(), side: spot.side, y: spot.y })
            .collect()
    }

    pub fn stacked_positions(&self) -> HashMap<String, HeadPosition> {
        let dragged_id = self.drag.as_ref().map(|d| d.bot_id.as_str());
        let inputs: Vec<StackInput> = self
            .spots()
            .into_iter()
            .filter(|(b, _)| Some(b.bot_id.as_str()) != dragged_id)
            .map(|(b, spot)| StackInput { id: b.bot_id.clone(), side: spot.side, y: spot.y })
            .collect();
        stack_heads(&inputs, self.area)
    }

    pub fn side_of(&self, bot_id: &str) -> BotBubbleSide {
        self.spots().into_iter().find(|(b, _)| b.bot_id == bot_id).map(|(_, s)| s.side).unwrap_or(BotBubbleSide::Right)
    }

    pub fn position_of(&self, bot_id: &str) -> Option<HeadPosition> {
        if let Some(drag) = &self.drag
            && drag.bot_id == bot_id
        {
            return Some(HeadPosition { x: drag.x, y: drag.y });
        }
        self.stacked_positions().get(bot_id).copied()
    }

    pub fn head_status(&self, bot_id: &str) -> BotHeadStatus {
        let viewing = self.open_bot_id.as_deref() == Some(bot_id);
        let data = self.bots.get(bot_id);
        let seen_at = self.seen_reply_at.get(bot_id).copied().unwrap_or(self.seen_since);
        // Inside the Aiden window a head reads its summary only, even beside its open chat.
        let live_snapshot =
            if self.host == BotBubbleHost::Overlay { data.and_then(|d| d.snapshot.as_ref()) } else { None };
        compute_bot_head_status(
            data.and_then(|d| d.name.as_deref()),
            data.is_some_and(|d| d.loading),
            live_snapshot,
            data.and_then(|d| d.summary.as_ref()),
            seen_at,
            viewing,
        )
    }

    fn sync_subscriptions_and_rings(&mut self) {
        let mut wanted = HashSet::new();
        for bubble in &self.bubbles {
            if self.host == BotBubbleHost::Overlay || self.open_bot_id.as_deref() == Some(bubble.bot_id.as_str()) {
                wanted.insert(bubble.bot_id.clone());
            }
        }
        for id in &wanted {
            if self.subscribed_bots.insert(id.clone()) {
                self.commands.push(BotBubbleHeadCommand::SubscribeLive { bot_id: id.clone() });
            }
        }
        let to_remove: Vec<String> = self.subscribed_bots.iter().filter(|id| !wanted.contains(*id)).cloned().collect();
        for id in to_remove {
            self.subscribed_bots.remove(&id);
            self.commands.push(BotBubbleHeadCommand::UnsubscribeLive { bot_id: id });
        }

        // Sync working ring offscreen observations.
        let mut working_ids = HashSet::new();
        for bubble in &self.bubbles {
            if self.head_status(&bubble.bot_id).working {
                working_ids.insert(bubble.bot_id.clone());
                self.offscreen_pause.observe_ring(&bubble.bot_id);
            }
        }
        let stale_rings: Vec<String> =
            self.offscreen_pause.observed_rings.iter().filter(|id| !working_ids.contains(*id)).cloned().collect();
        for id in stale_rings {
            self.offscreen_pause.unobserve_ring(&id);
        }
    }

    fn maybe_mark_open_viewed(&mut self) {
        let Some(open_id) = self.open_bot_id.clone() else {
            return;
        };
        let Some(data) = self.bots.get(&open_id) else {
            return;
        };
        if data.name.is_none() {
            return;
        }
        let reply_at = data.snapshot.as_ref().and_then(|s| bot_last_reply_at(&s.entries));
        if let Some(at) = reply_at {
            let seen = self.seen_reply_at.entry(open_id.clone()).or_insert(at);
            *seen = (*seen).max(at);
        }
        // Opening counts as a view even before any reply is known: `/bots` opens where it did.
        let viewed = (open_id.clone(), reply_at);
        if self.last_viewed.as_ref() != Some(&viewed) {
            self.last_viewed = Some(viewed);
            self.commands.push(BotBubbleHeadCommand::MarkViewed { bot_id: open_id, reply_at });
        }
    }

    pub fn update_bubbles(&mut self, bubbles: Vec<BotBubble>) {
        self.bubbles = bubbles;
        // Drop confirmed pending spots.
        let area = self.area;
        let current_bubbles = &self.bubbles;
        self.pending.retain(|bot_id, spot| {
            let Some(bubble) = current_bubbles.iter().find(|b| b.bot_id == *bot_id) else {
                return false;
            };
            !(bubble.placement.side == spot.side && (bubble.placement.y - y_to_share(spot.y, area)).abs() < 1e-6)
        });

        // A head closed elsewhere mid-drag ends the drag.
        let dragged_id =
            self.gesture.as_ref().map(|g| g.bot_id.clone()).or_else(|| self.drag.as_ref().map(|d| d.bot_id.clone()));
        if let Some(bot_id) = dragged_id
            && !self.bubbles.iter().any(|b| b.bot_id == bot_id)
        {
            let moved = self.gesture.as_ref().map(|g| g.moved).unwrap_or(true);
            self.gesture = None;
            if moved {
                self.end_drag();
                self.set_interactive(false);
            }
        }

        // A leaving chat whose head is gone goes with it at once.
        if let Some(leaving) = &self.leaving_chat
            && !self.bubbles.iter().any(|b| b.bot_id == leaving.bot_id)
        {
            let gone_id = leaving.bot_id.clone();
            self.leaving_chat = None;
            self.chat_sessions.remove(&gone_id);
        }
        for shown in [&mut self.peek_bot_id, &mut self.context_menu_bot_id] {
            if shown.as_ref().is_some_and(|id| !self.bubbles.iter().any(|b| b.bot_id == *id)) {
                *shown = None;
            }
        }
        self.menu_open = self.context_menu_bot_id.is_some();
        self.keep_shown_sessions();
        self.refresh_chat_placement();
        self.sync_subscriptions_and_rings();
    }

    /// Only the open chat and the one on its way out are on the page; any other is gone, and a
    /// later chat with the same Bot starts empty. An open chat without a session gets one.
    fn keep_shown_sessions(&mut self) {
        let leaving = self.leaving_chat.as_ref().map(|l| l.bot_id.clone());
        let bubbled = |id: &str| self.bubbles.iter().any(|b| b.bot_id == id);
        let open = self.open_bot_id.clone().filter(|id| bubbled(id));
        self.chat_sessions.retain(|id, _| open.as_ref() == Some(id) || leaving.as_ref() == Some(id));
        if let Some(open_id) = open
            && !self.chat_sessions.contains_key(&open_id)
        {
            self.next_chat_instance += 1;
            self.chat_sessions.insert(
                open_id.clone(),
                MiniChatSession {
                    instance_id: self.next_chat_instance,
                    bot_id: open_id,
                    draft: TextEdit::new(""),
                    sending: false,
                    send_error: None,
                    unsettled: None,
                },
            );
        }
    }

    /// Remember where the open chat stands, for when its head is dragged or it is tucked away.
    fn refresh_chat_placement(&mut self) {
        let Some(open_id) = self.open_bot_id.clone() else { return };
        if self.drag.as_ref().is_some_and(|d| d.bot_id == open_id) {
            return;
        }
        if let Some(pos) = self.stacked_positions().get(&open_id).copied() {
            let placement = mini_chat_placement(pos, self.side_of(&open_id), self.area);
            self.last_chat_placement = Some((open_id, placement));
        }
    }

    fn set_focus(&mut self, target: BubbleFocusTarget) {
        self.focus = target;
        self.focus_requested = true;
    }

    /// The element key keyboard focus should move to now, once per request. The host hands it to
    /// `Tx::focus_when_shown`.
    pub fn take_focus_request(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.focus_requested) {
            return None;
        }
        match &self.focus {
            BubbleFocusTarget::None => None,
            BubbleFocusTarget::Head(id) => Some(format!("bot-bubble-head-{id}")),
            BubbleFocusTarget::Composer(id) => Some(format!("bot-bubble-composer-{id}")),
        }
    }

    pub fn set_open_bot_id(&mut self, next_open: Option<String>) {
        let prev_open = self.open_bot_id.clone();
        if prev_open == next_open {
            return;
        }
        self.refresh_chat_placement();
        self.last_viewed = None;

        // If a chat was open and shown (not hidden by drag), transition it to `leaving_chat`.
        if let Some(prev) = &prev_open {
            let was_shown = self.last_chat_placement.as_ref().is_some_and(|(id, _)| id == prev)
                && self.drag.as_ref().map(|d| d.bot_id.as_str()) != Some(prev.as_str());
            if was_shown
                && self.bubbles.iter().any(|b| b.bot_id == *prev)
                && let Some((_, placement)) = self.last_chat_placement.clone()
            {
                self.leaving_chat = Some(LeavingChat { bot_id: prev.clone(), placement, elapsed_ms: 0 });
            }
            // Return focus to the head when closing while composer held focus.
            if self.focus == BubbleFocusTarget::Composer(prev.clone()) {
                self.set_focus(BubbleFocusTarget::Head(prev.clone()));
            }
        }

        self.open_bot_id = next_open.clone();

        if let Some(open_id) = &next_open {
            // Reopening a leaving chat cancels its exit and keeps the same session + draft.
            if self.leaving_chat.as_ref().map(|l| l.bot_id.as_str()) == Some(open_id.as_str()) {
                self.leaving_chat = None;
            }
            self.set_focus(BubbleFocusTarget::Composer(open_id.clone()));
            self.maybe_mark_open_viewed();
        } else {
            // If head is gone too, clear leaving chat immediately.
            if let Some(leaving) = &self.leaving_chat
                && !self.bubbles.iter().any(|b| b.bot_id == leaving.bot_id)
            {
                let gone = leaving.bot_id.clone();
                self.leaving_chat = None;
                self.chat_sessions.remove(&gone);
            }
        }

        self.keep_shown_sessions();
        self.refresh_chat_placement();
        self.sync_subscriptions_and_rings();
    }

    pub fn active_chat_placement(&self) -> Option<(String, MiniChatPlacement, bool)> {
        let open_id = self.open_bot_id.as_ref()?;
        let hidden = self.drag.as_ref().map(|d| d.bot_id.as_str()) == Some(open_id.as_str());
        if !hidden && let Some(pos) = self.stacked_positions().get(open_id).copied() {
            let placement = mini_chat_placement(pos, self.side_of(open_id), self.area);
            return Some((open_id.clone(), placement, false));
        }
        if hidden
            && let Some((id, placement)) = &self.last_chat_placement
            && id == open_id
        {
            return Some((open_id.clone(), *placement, true));
        }
        None
    }

    /// End a leaving chat when its own exit animation finishes (`is_self_target = true`).
    pub fn on_chat_animation_end(&mut self, bot_id: &str, is_self_target: bool) {
        if !is_self_target {
            return;
        }
        if self.leaving_chat.as_ref().map(|l| l.bot_id.as_str()) == Some(bot_id) {
            self.leaving_chat = None;
            if self.open_bot_id.as_deref() != Some(bot_id) {
                self.chat_sessions.remove(bot_id);
            }
        }
    }

    /// Whether [`Self::tick`] has anything to wait for.
    pub fn has_timers(&self) -> bool {
        self.leaving_chat.is_some()
            || self.hovering.is_some()
            || self.bubbles.iter().any(|b| self.bots.get(&b.bot_id).is_some_and(|d| !d.photo_settled()))
    }

    /// Advance the timers: the peek's delay, the wait for a head's photo, and a tucked chat's
    /// exit (`MINI_CHAT_EXIT_FALLBACK_MS`).
    pub fn tick(&mut self, dt_ms: u64) {
        if let Some((bot_id, waited)) = &mut self.hovering {
            *waited = waited.saturating_add(dt_ms);
            if *waited >= PEEK_DELAY_MS {
                self.peek_bot_id = Some(std::mem::take(bot_id));
                self.hovering = None;
            }
        }
        for data in self.bots.values_mut().filter(|d| !d.photo_settled()) {
            data.photo_waited_ms = data.photo_waited_ms.saturating_add(dt_ms);
            data.photo_waited_out = data.photo_waited_ms >= HEAD_PHOTO_WAIT_MS;
        }
        if let Some(leaving) = &mut self.leaving_chat {
            leaving.elapsed_ms = leaving.elapsed_ms.saturating_add(dt_ms);
            if leaving.elapsed_ms >= MINI_CHAT_EXIT_FALLBACK_MS {
                let bot_id = leaving.bot_id.clone();
                self.leaving_chat = None;
                if self.open_bot_id.as_deref() != Some(bot_id.as_str()) {
                    self.chat_sessions.remove(&bot_id);
                }
            }
        }
    }

    /// Pointer move over the document (click-through tracking).
    pub fn on_document_pointer_move(&mut self, surface: HitSurface) {
        if self.gesture.as_ref().is_some_and(|g| g.moved) || self.menu_open {
            self.set_interactive(true);
            return;
        }
        self.set_interactive(surface.is_bubble_hit());
    }

    /// Pointer down anywhere in the document: tucks open chat if outside bubble surfaces & dialogs.
    pub fn on_document_pointer_down(&mut self, surface: HitSurface) {
        if self.open_bot_id.is_none() || surface.is_bubble_hit() {
            return;
        }
        let open_id = self.open_bot_id.clone();
        self.commands.push(BotBubbleHeadCommand::Open { bot_id: None, if_open: open_id });
    }

    /// The pointer left the page (the overlay's display, or the window).
    pub fn on_document_pointer_leave(&mut self) {
        if self.gesture.is_none() {
            self.set_interactive(false);
        }
    }

    /// The host window lost focus. In the overlay, clicks elsewhere reach other apps, so this is
    /// how a click outside tucks the chat away there.
    pub fn on_window_blur(&mut self) {
        if self.host == BotBubbleHost::Overlay && self.open_bot_id.is_some() {
            self.commands.push(BotBubbleHeadCommand::Open { bot_id: None, if_open: self.open_bot_id.clone() });
        }
    }

    /// What of the layer's own lies at a point, for hosts that see the pointer before the layer
    /// does (a click-through overlay, or a press on the app behind the heads).
    pub fn surface_at(&self, x: f64, y: f64) -> HitSurface {
        if self.menu_open {
            return HitSurface::Menu;
        }
        let within = |cx: f64, cy: f64, r: f64| (x - cx).hypot(y - cy) <= r;
        let over_head = self
            .bubbles
            .iter()
            .filter_map(|b| self.position_of(&b.bot_id))
            .any(|pos| within(pos.x + HEAD_SIZE / 2.0, pos.y + HEAD_SIZE / 2.0, HEAD_SIZE / 2.0));
        let target = close_target_centre(self.area);
        let over_target = self.drag.is_some() && within(target.x, target.y, CLOSE_TARGET_SIZE / 2.0);
        let over_chat = self.active_chat_placement().is_some_and(|(_, at, hidden)| {
            !hidden && x >= at.x && x <= at.x + at.width && y >= at.y && y <= at.y + at.height
        });
        if over_head || over_target || over_chat { HitSurface::BubbleHit } else { HitSurface::Empty }
    }

    /// The pointer came onto a head, or left it.
    pub fn on_head_hover(&mut self, bot_id: &str, inside: bool) {
        self.peek_bot_id = None;
        self.hovering = inside.then(|| (bot_id.to_owned(), 0));
    }

    fn hide_peek(&mut self) {
        self.hovering = None;
        self.peek_bot_id = None;
    }

    pub fn open_context_menu(&mut self, bot_id: &str) {
        self.hide_peek();
        self.context_menu_bot_id = Some(bot_id.to_owned());
        self.menu_highlight = None;
        self.menu_open = true;
        self.set_interactive(true);
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu_bot_id = None;
        self.menu_open = false;
    }

    pub fn on_head_pointer_down(
        &mut self,
        bot_id: &str,
        button: u8,
        pointer_id: i64,
        client_x: f64,
        client_y: f64,
        timestamp_ms: f64,
    ) {
        if button != 0 {
            return;
        }
        // A new press starts clean: only the click that ends a drag is swallowed.
        self.suppress_click = false;
        let Some(origin) = self.position_of(bot_id) else {
            return;
        };
        self.gesture = Some(Gesture {
            bot_id: bot_id.to_owned(),
            pointer_id,
            start_x: client_x,
            start_y: client_y,
            origin,
            moved: false,
            samples: vec![PointerSample { t: timestamp_ms, x: client_x, y: client_y }],
        });
    }

    pub fn on_head_pointer_move(&mut self, pointer_id: i64, client_x: f64, client_y: f64, timestamp_ms: f64) {
        self.refresh_chat_placement();
        let Some(current) = self.gesture.as_mut() else {
            return;
        };
        if current.pointer_id != pointer_id {
            return;
        }
        let dx = client_x - current.start_x;
        let dy = client_y - current.start_y;
        let started_now = if !current.moved {
            if dx.hypot(dy) < DRAG_THRESHOLD {
                return;
            }
            current.moved = true;
            true
        } else {
            false
        };
        current.samples.push(PointerSample { t: timestamp_ms, x: client_x, y: client_y });
        if current.samples.len() > 12 {
            current.samples.remove(0);
        }
        let pos = HeadPosition { x: current.origin.x + dx, y: current.origin.y + dy };
        let bot_id = current.bot_id.clone();
        let hot = is_over_close_target(pos, self.area);
        if started_now {
            self.hide_peek();
            self.set_interactive(true);
            self.commands.push(BotBubbleHeadCommand::DraggingChanged(true));
        }
        self.drag = Some(DragState { bot_id, x: pos.x, y: pos.y, hot });
    }

    pub fn on_head_pointer_up(
        &mut self,
        bot_id: &str,
        pointer_id: i64,
        client_x: f64,
        client_y: f64,
        timestamp_ms: f64,
    ) {
        let Some(mut current) = self.gesture.take() else {
            return;
        };
        if current.pointer_id != pointer_id {
            self.gesture = Some(current);
            return;
        }
        if !current.moved {
            return;
        }
        self.suppress_click = true;
        current.samples.push(PointerSample { t: timestamp_ms, x: client_x, y: client_y });
        let pos = HeadPosition {
            x: current.origin.x + client_x - current.start_x,
            y: current.origin.y + client_y - current.start_y,
        };
        if is_over_close_target(pos, self.area) {
            // The head stays on the × until main drops it (or close fails).
            self.commands.push(BotBubbleHeadCommand::DraggingChanged(false));
            self.commands.push(BotBubbleHeadCommand::Close { bot_id: bot_id.to_owned() });
            return;
        }
        self.end_drag();
        let Some(bubble) = self.bubbles.iter().find(|b| b.bot_id == bot_id).cloned() else {
            return;
        };
        let wanted = self.wanted_spots();
        let spot = place_head_in_stack(
            &wanted,
            bot_id,
            release_head(pos, velocity_of(&current.samples), self.area),
            self.area,
        );
        self.persist_move(&bubble, spot);
    }

    /// Called when a close triggered by dropping on the × fails: snaps head back to its side.
    pub fn on_close_failed(&mut self, bot_id: &str) {
        if self.drag.as_ref().map(|d| d.bot_id.as_str()) == Some(bot_id) {
            self.drag = None;
        }
    }

    pub fn on_head_pointer_cancel(&mut self) {
        let Some(current) = self.gesture.take() else {
            return;
        };
        if current.moved {
            self.end_drag();
        }
    }

    pub fn on_head_click(&mut self, bot_id: &str) {
        if self.suppress_click {
            self.suppress_click = false;
            return;
        }
        self.hide_peek();
        let next = if self.open_bot_id.as_deref() == Some(bot_id) { None } else { Some(bot_id.to_owned()) };
        self.commands.push(BotBubbleHeadCommand::Open { bot_id: next, if_open: None });
    }

    pub fn on_head_key_down(&mut self, bot_id: &str, key: &str) {
        if key == "Delete" || key == "Backspace" {
            self.focus_neighbour(bot_id);
            self.commands.push(BotBubbleHeadCommand::Close { bot_id: bot_id.to_owned() });
            return;
        }
        if key == "Escape" && self.open_bot_id.is_some() {
            self.commands.push(BotBubbleHeadCommand::Open { bot_id: None, if_open: None });
            return;
        }
        if let Some(move_key) = parse_head_move_key(key) {
            let wanted = self.wanted_spots();
            if let Some(spot) = move_stacked_head_with_key(&wanted, bot_id, move_key, self.area)
                && let Some(bubble) = self.bubbles.iter().find(|b| b.bot_id == bot_id).cloned()
            {
                self.persist_move(&bubble, spot);
            }
        }
    }

    fn focus_neighbour(&mut self, bot_id: &str) {
        let Some(idx) = self.bubbles.iter().position(|b| b.bot_id == bot_id) else {
            return;
        };
        let neighbour = self.bubbles.get(idx + 1).or_else(|| idx.checked_sub(1).and_then(|i| self.bubbles.get(i)));
        if let Some(n) = neighbour {
            let id = n.bot_id.clone();
            self.set_focus(BubbleFocusTarget::Head(id));
        }
    }

    fn persist_move(&mut self, bubble: &BotBubble, spot: HeadSpot) {
        self.pending.insert(bubble.bot_id.clone(), spot);
        self.commands.push(BotBubbleHeadCommand::Move {
            bot_id: bubble.bot_id.clone(),
            placement: BotBubblePlacement {
                side: spot.side,
                y: y_to_share(spot.y, self.area),
                display_id: bubble.placement.display_id,
            },
        });
    }

    /// A move main refused: the head goes back to where main has it, unless it moved again since.
    pub fn on_move_failed(&mut self, bot_id: &str, placement: &BotBubblePlacement) {
        let area = self.area;
        if self
            .pending
            .get(bot_id)
            .is_some_and(|spot| spot.side == placement.side && (y_to_share(spot.y, area) - placement.y).abs() < 1e-9)
        {
            self.pending.remove(bot_id);
        }
    }

    pub fn set_draft(&mut self, bot_id: &str, text: String) {
        if let Some(session) = self.chat_sessions.get_mut(bot_id) {
            session.draft.replace_text(text);
            session.send_error = None;
        }
    }

    pub fn draft(&self, bot_id: &str) -> &str {
        self.chat_sessions.get(bot_id).map(|s| s.draft.text.as_str()).unwrap_or("")
    }

    /// The open chat's message box, for the composer's `on_edit` lens.
    pub fn composer_edit_mut(&mut self) -> &mut TextEdit {
        match self.open_bot_id.as_ref().and_then(|id| self.chat_sessions.get_mut(id)) {
            Some(session) => &mut session.draft,
            None => &mut self.spare_edit,
        }
    }

    pub fn submit_mini_chat(&mut self, bot_id: &str) {
        let data = self.bots.get(bot_id);
        if data.is_none_or(|d| d.name.is_none()) || mini_chat_notice(data, "").blocked {
            return;
        }
        let follow_up = data.and_then(|d| d.snapshot.as_ref()).is_some_and(|s| s.state == BotSessionKind::Running);
        let Some(session) = self.chat_sessions.get_mut(bot_id) else {
            return;
        };
        let text = session.draft.text.trim().to_owned();
        if text.is_empty() || session.sending {
            return;
        }
        let request_id = match session.unsettled.take() {
            Some((unsettled, request_id)) if unsettled == text => request_id,
            _ => new_request_uuid_v4(),
        };
        session.draft.replace_text("");
        session.sending = true;
        session.send_error = None;
        session.unsettled = Some((text.clone(), request_id.clone()));
        self.commands.push(BotBubbleHeadCommand::Send { bot_id: bot_id.to_owned(), text, request_id, follow_up });
    }

    /// `Send` was accepted.
    pub fn on_send_settled(&mut self, bot_id: &str) {
        if let Some(session) = self.chat_sessions.get_mut(bot_id) {
            session.sending = false;
            session.unsettled = None;
        }
    }

    /// `Send` failed: the words come back unless the person already typed others.
    pub fn on_send_failed(&mut self, bot_id: &str, message: &str) {
        if let Some(session) = self.chat_sessions.get_mut(bot_id) {
            session.sending = false;
            if session.draft.text.is_empty()
                && let Some((text, _)) = &session.unsettled
            {
                session.draft.replace_text(text.clone());
            }
            session.send_error = Some(message.to_owned());
        }
    }

    /// `Approve` decided this wait (here or elsewhere): its card goes.
    pub fn on_approval_decided(&mut self, wait_id: &str) {
        for data in self.bots.values_mut() {
            data.pending_approvals.retain(|prompt| prompt.wait_id != wait_id);
        }
    }

    /// Run what the person did in [`bot_bubble_heads_view`].
    pub fn apply(&mut self, action: BotBubbleUiAction) {
        match action {
            BotBubbleUiAction::ClickHead(id) => self.on_head_click(&id),
            BotBubbleUiAction::ShrinkChat => self.click_shrink(),
            BotBubbleUiAction::OpenInAiden(id) => {
                self.close_context_menu();
                self.click_open_in_aiden(&id);
            }
            BotBubbleUiAction::CloseBubble(id) => {
                self.close_context_menu();
                self.click_close_bubble(&id);
            }
            BotBubbleUiAction::AllowApproval(wait_id) => self.answer_approval(&wait_id, "allow"),
            BotBubbleUiAction::DenyApproval(wait_id) => self.answer_approval(&wait_id, "deny"),
            BotBubbleUiAction::SendMiniChat(id) => self.submit_mini_chat(&id),
            BotBubbleUiAction::StopBot(bot_id) => self.commands.push(BotBubbleHeadCommand::Stop { bot_id }),
            BotBubbleUiAction::ReloadChat(bot_id) => {
                self.commands.push(BotBubbleHeadCommand::ReloadLive { bot_id });
            }
            BotBubbleUiAction::HeadKey(id, key) => self.on_head_key_down(&id, key),
            BotBubbleUiAction::HoverHead(id, inside) => self.on_head_hover(&id, inside),
            BotBubbleUiAction::DragHead { bot_id, phase, x, y, t_ms } => match phase {
                HeadDragPhase::Down => self.on_head_pointer_down(&bot_id, 0, UI_POINTER, x, y, t_ms),
                HeadDragPhase::Move => self.on_head_pointer_move(UI_POINTER, x, y, t_ms),
                HeadDragPhase::Up => self.on_head_pointer_up(&bot_id, UI_POINTER, x, y, t_ms),
                HeadDragPhase::Cancel => self.on_head_pointer_cancel(),
            },
            BotBubbleUiAction::OpenMenu(id) => self.open_context_menu(&id),
            BotBubbleUiAction::DismissMenu => self.close_context_menu(),
            BotBubbleUiAction::MenuHighlight(row) => self.menu_highlight = row,
            BotBubbleUiAction::MenuOpenChat(id) => {
                self.close_context_menu();
                if self.open_bot_id.as_deref() != Some(id.as_str()) {
                    self.commands.push(BotBubbleHeadCommand::Open { bot_id: Some(id), if_open: None });
                }
            }
        }
    }

    pub fn click_shrink(&mut self) {
        self.commands.push(BotBubbleHeadCommand::Open { bot_id: None, if_open: None });
    }

    pub fn click_open_in_aiden(&mut self, bot_id: &str) {
        self.commands.push(BotBubbleHeadCommand::BringBack { bot_id: bot_id.to_owned() });
    }

    pub fn click_close_bubble(&mut self, bot_id: &str) {
        self.commands.push(BotBubbleHeadCommand::Close { bot_id: bot_id.to_owned() });
    }

    pub fn answer_approval(&mut self, wait_id: &str, decision: &str) {
        self.commands
            .push(BotBubbleHeadCommand::Approve { wait_id: wait_id.to_owned(), decision: decision.to_owned() });
    }

    pub fn peek_for(&self, bot_id: &str) -> Option<PeekPlacement> {
        if self.drag.is_some()
            || self.peek_bot_id.as_deref() != Some(bot_id)
            || self.open_bot_id.as_deref() == Some(bot_id)
        {
            return None;
        }
        let pos = self.stacked_positions().get(bot_id).copied()?;
        Some(peek_placement(pos, self.side_of(bot_id), self.area))
    }
}

/// Where a head's drag gesture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadDragPhase {
    Down,
    Move,
    Up,
    Cancel,
}

/// The one pointer Rune reports for a drag.
const UI_POINTER: i64 = 1;

/// UI actions dispatched from the Rune [`bot_bubble_heads_view`] back to the app, which hands
/// them to [`BotBubbleHeadsState::apply`].
#[derive(Clone, Debug, PartialEq)]
pub enum BotBubbleUiAction {
    ClickHead(String),
    ShrinkChat,
    OpenInAiden(String),
    CloseBubble(String),
    AllowApproval(String),
    DenyApproval(String),
    SendMiniChat(String),
    StopBot(String),
    ReloadChat(String),
    /// A key on a focused head, by its DOM name.
    HeadKey(String, &'static str),
    HoverHead(String, bool),
    DragHead {
        bot_id: String,
        phase: HeadDragPhase,
        x: f64,
        y: f64,
        t_ms: f64,
    },
    OpenMenu(String),
    DismissMenu,
    MenuHighlight(Option<usize>),
    /// The menu's Open: unlike a click on the head, it never tucks an open chat away.
    MenuOpenChat(String),
}

/// A head's or header's face, for [`BubbleHeadsHost::face`].
#[derive(Clone, Copy, Debug)]
pub struct BubbleFace<'a> {
    pub bot_id: &'a str,
    /// The side of the square the face fills.
    pub size: f32,
    /// The thinking pose.
    pub working: bool,
    pub photo: Option<&'a BotPhotoData>,
}

/// Draws one Bot's face (or `None` while it isn't known).
pub type FaceSlot<'a> = &'a dyn Fn(BubbleFace<'_>) -> Option<El>;
/// Draws part of one Bot's chat.
pub type ChatSlot<'a> = &'a dyn Fn(&str) -> Option<El>;

/// What the app lends the bubble layer. A feature never depends on another, so the Bot faces and
/// the full transcript and question cards (the Bots feature's) arrive as elements; without them
/// the layer draws its own plain version.
pub struct BubbleHeadsHost<'a, S> {
    pub on_action: fn(&mut S, BotBubbleUiAction),
    /// [`BotBubbleHeadsState::composer_edit_mut`] through the app's state. Without it the message
    /// box can be read but not typed in.
    pub composer: Option<fn(&mut S) -> &mut TextEdit>,
    pub face: Option<FaceSlot<'a>>,
    pub transcript: Option<ChatSlot<'a>>,
    pub approval: Option<ChatSlot<'a>>,
    pub question: Option<ChatSlot<'a>>,
}

impl<S> BubbleHeadsHost<'_, S> {
    pub fn new(on_action: fn(&mut S, BotBubbleUiAction)) -> Self {
        Self { on_action, composer: None, face: None, transcript: None, approval: None, question: None }
    }
}

/// What the mini chat says instead of, or above, its composer.
struct MiniChatNotice {
    text: Option<String>,
    /// The message box takes nothing until this is dealt with in Aiden.
    blocked: bool,
    /// A wait the mini chat can't answer.
    elsewhere: bool,
}

fn mini_chat_notice(data: Option<&BotHeadData>, name: &str) -> MiniChatNotice {
    let Some(snapshot) = data.and_then(|d| d.snapshot.as_ref()) else {
        return MiniChatNotice { text: None, blocked: false, elsewhere: false };
    };
    let text = match snapshot.state {
        BotSessionKind::Paused => Some(format!("{name} is paused.")),
        BotSessionKind::Unavailable => Some(BOT_UNAVAILABLE_LABEL.to_owned()),
        BotSessionKind::NeedsModel => Some(format!("{name} needs an AI model.")),
        BotSessionKind::ModelError => Some(format!("{name} can’t reach its AI model.")),
        BotSessionKind::Interrupted => Some("I got interrupted while working on this.".to_owned()),
        BotSessionKind::Idle | BotSessionKind::Running => None,
    };
    let blocked = snapshot.has_handoff
        || matches!(snapshot.state, BotSessionKind::Paused | BotSessionKind::Unavailable | BotSessionKind::NeedsModel);
    let open_issue = snapshot.entries.iter().any(|e| matches!(e, BotTranscriptEntry::Issue { open: true, .. }));
    let elsewhere = snapshot.has_handoff || snapshot.has_access_request || snapshot.pending_plan || open_issue;
    MiniChatNotice { text, blocked, elsewhere }
}

fn popover_shadows(mut e: El, pal: &Pal) -> El {
    for s in pal.elevation.popover {
        e = e.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    e
}

/// `--ease-bot-bubble-spring` over `--motion-bot-bubble-duration`: a released head settles.
const HEAD_SPRING: Easing = Easing::cubic(0.3, 1.35, 0.5, 1.0);
const HEAD_SPRING_S: f32 = 0.48;
/// `bot-bubble-ring-turn`.
const RING_TURN_S: f64 = 1.1;
const RING_WIDTH: f32 = 2.5;
const RING_INSET: f32 = 4.0;
const MAGNET_SCALE: f32 = 0.86;
const HOT_TARGET_SCALE: f32 = 1.36;
const CARET_SIZE: f32 = 14.0;

/// Milliseconds on one steady clock, for a flick's speed.
fn gesture_ms() -> f64 {
    crate::window_core::steady_now().as_secs_f64() * 1000.0
}

/// The working arc: nothing for the first 30% of the turn, then rising to the accent.
fn ring_shape(size: f32, accent: rune::Color) -> Shape {
    const STEPS: usize = 48;
    let half = size / 2.0;
    let radius = half - RING_WIDTH / 2.0;
    let at = |turn: f32| {
        let angle = turn * std::f32::consts::TAU;
        [half + angle.sin() * radius, half - angle.cos() * radius]
    };
    (0..STEPS).fold(Shape::new(), |shape, step| {
        let turn = |n: usize| 0.3 + 0.7 * n as f32 / STEPS as f32;
        let ink = accent.alpha(accent.a * (step as f32 + 0.5) / STEPS as f32);
        shape.line(at(turn(step)), at(turn(step + 1)), RING_WIDTH, LineCap::Butt, ink)
    })
}

/// [`bot_bubble_heads_view_with`] with nothing lent by the app but its action handler.
pub fn bot_bubble_heads_view<S: 'static>(
    state: &BotBubbleHeadsState,
    on_action: fn(&mut S, BotBubbleUiAction),
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    bot_bubble_heads_view_with(state, &BubbleHeadsHost::new(on_action), pal, typo, motion)
}

/// The Bot bubble heads layer: heads, × target, hover peek, head menu, and the open or leaving
/// mini chat. Mount it at the window's origin: drags are read in window points.
///
/// The layer itself takes no pointer, so what lies under it keeps working: in a native overlay
/// only the heads, the menu and the chat are hit regions. The host routes presses beside the heads
/// with [`BotBubbleHeadsState::surface_at`].
pub fn bot_bubble_heads_view_with<S: 'static>(
    state: &BotBubbleHeadsState,
    host: &BubbleHeadsHost<'_, S>,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let mut layer =
        el().key("bot-bubble-layer").w(state.area.width as f32).h(state.area.height as f32).clip_rounded(0.0);
    if let Some(drag) = &state.drag {
        layer = layer.child(close_target(state.area, drag.hot, pal, motion));
    }
    let active_chat = state.active_chat_placement();
    for bubble in &state.bubbles {
        let bot_id = bubble.bot_id.as_str();
        let Some(pos) = state.position_of(bot_id) else {
            continue;
        };
        let status = state.head_status(bot_id);
        layer = layer.child(head_button(state, bot_id, pos, &status, host, pal, typo, motion));
        if let Some(peek) = state.peek_for(bot_id) {
            layer = layer.child(head_peek(bot_id, peek, &status, state.area, pal, typo, motion));
        }
        // The chat follows its own head, so Tab goes from the head into its chat.
        let shown = match &active_chat {
            Some((open_id, placement, hidden)) if open_id == bot_id && !hidden => Some((*placement, false)),
            _ => state.leaving_chat.as_ref().filter(|l| l.bot_id == bot_id).map(|l| (l.placement, true)),
        };
        if let Some((placement, closing)) = shown {
            layer = layer.child(mini_chat(state, bot_id, &status, placement, closing, host, pal, typo, motion));
        }
    }
    if let Some(bot_id) = &state.context_menu_bot_id {
        layer = layer.child(head_menu(bot_id, state.menu_highlight, host.on_action, pal, typo, motion));
    }
    layer
}

fn close_target(area: BubbleArea, hot: bool, pal: &Pal, motion: &Motion) -> El {
    let target = close_target_centre(area);
    let red = pal.status(Tone::Red);
    let size = CLOSE_TARGET_SIZE as f32;
    let mut close = popover_shadows(
        el().key("bot-bubble-close-target")
            .a11y_hidden()
            .absolute(target.x as f32 - size / 2.0, target.y as f32 - size / 2.0)
            .size(size, size)
            .circle()
            .fill(if hot { red.surface } else { pal.popover })
            .items_center()
            .justify_center()
            .scale(if hot { HOT_TARGET_SCALE } else { 1.0 })
            .transition_motion(motion.small(), motion.exit()),
        pal,
    );
    if let Some(x_icon) = aiden_icons::by_component("X") {
        close = close.child(icon(x_icon, 24.0).color(if hot { red.ink } else { pal.text2 }));
    }
    close
}

#[allow(clippy::too_many_arguments, reason = "the look and the host travel with every part of the layer")]
fn head_button<S: 'static>(
    state: &BotBubbleHeadsState,
    bot_id: &str,
    pos: HeadPosition,
    status: &BotHeadStatus,
    host: &BubbleHeadsHost<'_, S>,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let size = HEAD_SIZE as f32;
    let data = state.bots.get(bot_id);
    let photo = data.and_then(|d| d.displayed_photo());
    let pose = if status.working { "thinking" } else { "idle" };
    let dragging = state.drag.as_ref().filter(|d| d.bot_id == bot_id);
    // Drawn only once its Bot and photo are known, so a new head fades in with its real face.
    let arriving = status.loading || !data.is_some_and(BotHeadData::photo_settled);
    let on_action = host.on_action;
    let act = |action: fn(String) -> BotBubbleUiAction| {
        let id = bot_id.to_owned();
        move |s: &mut S| on_action(s, action(id.clone()))
    };

    let mut face = el()
        .key(format!("bot-bubble-face-{bot_id}-{pose}"))
        .absolute(0.0, 0.0)
        .size(size, size)
        .circle()
        .fill(pal.control)
        .items_center()
        .justify_center()
        .clip_rounded(size / 2.0);
    let drawn = host.face.and_then(|f| f(BubbleFace { bot_id, size, working: status.working, photo }));
    face = match (drawn, photo) {
        (Some(drawn), Some(_)) => face.child(el().key(format!("bot-bubble-photo-{bot_id}")).child(drawn)),
        (Some(drawn), None) => face.child(drawn),
        (None, Some(_)) => face.child(el().key(format!("bot-bubble-photo-{bot_id}")).size(size, size)),
        (None, None) => face,
    };

    let click = act(BotBubbleUiAction::ClickHead);
    let open_menu = act(BotBubbleUiAction::OpenMenu);
    let (drag_id, hover_id, key_id) = (bot_id.to_owned(), bot_id.to_owned(), bot_id.to_owned());
    let chat_open = state.open_bot_id.is_some();
    let mut head = popover_shadows(
        el().key(format!("bot-bubble-head-{bot_id}"))
            .role("button")
            .label(bot_head_label(status))
            .expanded(state.open_bot_id.as_deref() == Some(bot_id))
            .has_popup(HasPopup::Menu)
            .focusable(true)
            .focus_offset(pal, 3.0)
            .absolute(pos.x as f32, pos.y as f32)
            .size(size, size)
            .circle()
            .hit()
            .fill(pal.popover)
            .opacity(if arriving { 0.0 } else { 1.0 })
            .opacity_motion(motion.small())
            .scale(if dragging.is_some_and(|d| d.hot) { MAGNET_SCALE } else { 1.0 })
            .on_press_tx(move |s: &mut S, _: &mut Tx| click(s))
            .on_secondary_press(move |s: &mut S, _, _: &mut Tx| open_menu(s))
            .on_hover_change(move |s: &mut S, inside: bool, _: &mut Tx| {
                on_action(s, BotBubbleUiAction::HoverHead(hover_id.clone(), inside));
            })
            .on_drag(move |s: &mut S, d: &mut Drag, _: &mut Tx| {
                let phase = match d.phase {
                    Phase::Down => HeadDragPhase::Down,
                    Phase::Move => HeadDragPhase::Move,
                    Phase::Up if d.cancelled() => HeadDragPhase::Cancel,
                    Phase::Up => HeadDragPhase::Up,
                };
                let [x, y] = d.window_point();
                let bot_id = drag_id.clone();
                let (x, y) = (f64::from(x), f64::from(y));
                on_action(s, BotBubbleUiAction::DragHead { bot_id, phase, x, y, t_ms: gesture_ms() });
            })
            .on_key(move |s: &mut S, event: &rune::KeyEvent, _: &mut Tx| {
                let key = match event.key {
                    Key::Delete => "Delete",
                    Key::Backspace => "Backspace",
                    Key::Escape if chat_open => "Escape",
                    Key::Left => "ArrowLeft",
                    Key::Right => "ArrowRight",
                    Key::Up => "ArrowUp",
                    Key::Down => "ArrowDown",
                    _ => return false,
                };
                on_action(s, BotBubbleUiAction::HeadKey(key_id.clone(), key));
                true
            })
            .child(face),
        pal,
    );
    // A dragged head follows the pointer; a released one springs to its side.
    head = if dragging.is_some() || motion.reduced {
        head.frame_motion(Anim::INSTANT)
    } else {
        head.frame_motion(Anim::new(Curve::tween(HEAD_SPRING_S, HEAD_SPRING)))
    };

    if status.working {
        let paused = state.offscreen_pause.is_ring_paused(bot_id);
        let ring_size = size + RING_INSET * 2.0;
        let mut ring = canvas(ring_shape(ring_size, pal.accent))
            .key(format!("bot-bubble-ring-{bot_id}-{}", if paused { "paused" } else { "running" }))
            .a11y_hidden()
            .absolute(-RING_INSET, -RING_INSET)
            .size(ring_size, ring_size);
        if !paused && !motion.reduced {
            ring = ring.looping(LoopSpec::rotation(RING_TURN_S));
        }
        head = head.child(ring);
    }
    if status.unread {
        let count = status.unread_count.map(bot_unread_badge).unwrap_or_default();
        head = head.child(
            row()
                .key(format!("bot-bubble-badge-{bot_id}"))
                .a11y_hidden()
                .pin(None, Some(-3.0), Some(-3.0), None)
                .min_w(19.0)
                .h(19.0)
                .px(5.0)
                .radius(RADII.pill)
                .fill(pal.fill_accent.rest)
                .box_shadow(Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 2.0, color: pal.popover, inset: false })
                .items_center()
                .justify_center()
                .child(text(count).font(typo.mini).color(pal.fill_accent.foreground)),
        );
    }
    if status.needs_you {
        let warning = pal.status(Tone::Warning);
        let mut inner = el().size(18.0, 18.0).circle().fill(warning.surface).items_center().justify_center();
        if let Some(alert) = aiden_icons::by_component("AlertTriangle") {
            inner = inner.child(icon(alert, 12.0).color(warning.ink));
        }
        head = head.child(
            el().key(format!("bot-bubble-needs-{bot_id}"))
                .a11y_hidden()
                .pin(None, None, Some(-3.0), Some(-3.0))
                .size(22.0, 22.0)
                .circle()
                .fill(pal.popover)
                .items_center()
                .justify_center()
                .child(inner),
        );
    }
    head
}

/// The peek's `x` is its edge nearest the head and its `y` its middle, so it sits in a row as
/// tall as twice its centre's distance from the top, against that edge.
fn head_peek(
    bot_id: &str,
    peek: PeekPlacement,
    status: &BotHeadStatus,
    area: BubbleArea,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let mut card = popover_shadows(
        col()
            .key(format!("bot-bubble-peek-{bot_id}"))
            .role("tooltip")
            .max_w(peek.max_width as f32)
            .px(10.0)
            .py(6.0)
            .squircle(RADII.menu)
            .fill(pal.popover)
            .transition_motion(motion.small(), motion.popover_exit()),
        pal,
    )
    .child(styled(&status.name, Step::SmallStrong, Ink::Primary, pal, typo).truncate());
    if let Some(line) = &status.line {
        card = card.child(styled(line, Step::Small, Ink::Secondary, pal, typo).truncate());
    }
    let (left, right) = match peek.side {
        BotBubbleSide::Left => (Some(peek.x as f32), None),
        BotBubbleSide::Right => (None, Some((area.width - peek.x) as f32)),
    };
    const ROOM: f32 = 100.0;
    row()
        .key(format!("bot-bubble-peek-at-{bot_id}"))
        .pin(left, Some(peek.y as f32 - ROOM), right, None)
        .h(ROOM * 2.0)
        .items_center()
        .child(card)
}

fn head_menu<S: 'static>(
    bot_id: &str,
    highlighted: Option<usize>,
    on_action: fn(&mut S, BotBubbleUiAction),
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let entries = [
        MenuItem::new("open", "Open").into(),
        MenuItem::new("open-in-aiden", "Open in Aiden").into(),
        MenuItem::new("close", "Close bubble").into(),
    ];
    let chosen = |bot_id: &str, item: &str| match item {
        "open" => BotBubbleUiAction::MenuOpenChat(bot_id.to_owned()),
        "open-in-aiden" => BotBubbleUiAction::OpenInAiden(bot_id.to_owned()),
        _ => BotBubbleUiAction::CloseBubble(bot_id.to_owned()),
    };
    let (select_id, key_id) = (bot_id.to_owned(), bot_id.to_owned());
    let handlers = MenuHandlers {
        select: Rc::new(move |s: &mut S, item: &str, _: &mut Tx| on_action(s, chosen(&select_id, item))),
        highlight: Rc::new(move |s: &mut S, row| on_action(s, BotBubbleUiAction::MenuHighlight(row))),
        dismiss: Box::new(move |s: &mut S, _: &mut Tx| on_action(s, BotBubbleUiAction::DismissMenu)),
    };
    let anchor = format!("bot-bubble-head-{bot_id}");
    menu(&format!("bot-bubble-menu-{bot_id}"), &anchor, &entries, highlighted, handlers, motion, pal, typo)
        .hit()
        .on_key_preview(move |s: &mut S, event: &rune::KeyEvent, _: &mut Tx| {
            let last = 2;
            let action = match event.key {
                Key::Down => BotBubbleUiAction::MenuHighlight(Some(highlighted.map_or(0, |at| (at + 1).min(last)))),
                Key::Up => BotBubbleUiAction::MenuHighlight(Some(highlighted.map_or(last, |at| at.saturating_sub(1)))),
                Key::Home => BotBubbleUiAction::MenuHighlight(Some(0)),
                Key::End => BotBubbleUiAction::MenuHighlight(Some(last)),
                Key::Enter => match highlighted {
                    Some(at) => chosen(&key_id, ["open", "open-in-aiden", "close"][at.min(last)]),
                    None => return false,
                },
                _ => return false,
            };
            on_action(s, action);
            true
        })
}

#[allow(clippy::too_many_arguments, reason = "the look and the host travel with every part of the layer")]
fn mini_chat<S: 'static>(
    state: &BotBubbleHeadsState,
    bot_id: &str,
    status: &BotHeadStatus,
    placement: MiniChatPlacement,
    closing: bool,
    host: &BubbleHeadsHost<'_, S>,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let on_action = host.on_action;
    let data = state.bots.get(bot_id);
    let notice = mini_chat_notice(data, &status.name);
    // The caret: a square turned 45°, half hidden behind the chat's body.
    let caret_left = match placement.caret_side {
        BotBubbleSide::Left => -6.0,
        BotBubbleSide::Right => placement.width as f32 + 6.0 - CARET_SIZE,
    };
    let body = col()
        .size(placement.width as f32, placement.height as f32)
        .squircle(RADII.card)
        .fill(pal.popover)
        .clip_rounded(RADII.card)
        .child(chat_header(bot_id, status, data, &notice, host, pal, typo, motion))
        .child(chat_transcript(bot_id, status, data, &notice, host, pal, typo, motion))
        .child(chat_footer(state, bot_id, status, data, &notice, closing, host, pal, typo, motion));
    let chat = popover_shadows(
        el().key(format!("bot-bubble-chat-{bot_id}"))
            .absolute(placement.x as f32, placement.y as f32)
            .size(placement.width as f32, placement.height as f32)
            .squircle(RADII.card)
            .fill(pal.popover),
        pal,
    )
    .child(
        el().a11y_hidden()
            .absolute(caret_left, placement.caret_y as f32 - CARET_SIZE / 2.0)
            .size(CARET_SIZE, CARET_SIZE)
            .fill(pal.popover)
            .rotate(std::f32::consts::FRAC_PI_4),
    )
    .child(body)
    .transition_motion(motion.small(), motion.popup_exit());
    if closing {
        // The same element, fading back toward its head: no clicks, keys or focus, and not
        // offered as a chat.
        return chat.opacity(0.0).opacity_motion(motion.popup_exit()).scale(motion.popup_scale()).inert().a11y_hidden();
    }
    chat.hit().role("region").label(format!("{} chat", status.name)).on_key(
        move |s: &mut S, event: &rune::KeyEvent, _: &mut Tx| {
            let escape = event.key == Key::Escape;
            if escape {
                on_action(s, BotBubbleUiAction::ShrinkChat);
            }
            escape
        },
    )
}

#[allow(clippy::too_many_arguments, reason = "the look and the host travel with every part of the layer")]
fn chat_header<S: 'static>(
    bot_id: &str,
    status: &BotHeadStatus,
    data: Option<&BotHeadData>,
    notice: &MiniChatNotice,
    host: &BubbleHeadsHost<'_, S>,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    const FACE: f32 = 28.0;
    let on_action = host.on_action;
    let snapshot = data.and_then(|d| d.snapshot.as_ref());
    let waiting = status.needs_you
        || notice.elsewhere
        || snapshot.is_some_and(|s| s.has_question)
        || data.is_some_and(|d| !d.pending_approvals.is_empty());
    // Inside the Aiden window the head reads its summary; the chat knows the live state.
    let running = snapshot.map_or(status.working, |s| s.state == BotSessionKind::Running);
    let photo = data.and_then(|d| d.displayed_photo());
    let face = host
        .face
        .and_then(|f| f(BubbleFace { bot_id, size: FACE, working: running, photo }))
        .unwrap_or_else(|| el().size(FACE, FACE).radius(RADII.card).fill(pal.control));
    let mut title =
        col().grow(1.0).min_w(0.0).child(styled(&status.name, Step::Strong, Ink::Primary, pal, typo).truncate());
    if waiting {
        title = title.child(styled(BOT_WAITING_LINE, Step::Small, Ink::Warning, pal, typo).truncate());
    } else if running {
        title = title.child(styled(BOT_WORKING_LINE, Step::Small, Ink::Accent, pal, typo).truncate());
    }
    let actions = [
        ("bot-bubble-open-in-aiden", "Open in Aiden", "Maximize2", BotBubbleUiAction::OpenInAiden(bot_id.to_owned())),
        ("bot-bubble-shrink", "Shrink", "Minus", BotBubbleUiAction::ShrinkChat),
        ("bot-bubble-close", "Close bubble", "X", BotBubbleUiAction::CloseBubble(bot_id.to_owned())),
    ];
    let mut header = row()
        .key(format!("bot-bubble-chat-header-{bot_id}"))
        .items_center()
        .gap(8.0)
        .px(12.0)
        .pt(12.0)
        .pb(8.0)
        .child(el().a11y_hidden().child(face))
        .child(title);
    for (key, label, glyph, action) in actions {
        let mut button = Button::new(key, label)
            .variant(button::Variant::Bar)
            .size(button::Size::Small)
            .reduced(motion.reduced)
            .on_press(move |s: &mut S, _| on_action(s, action.clone()));
        if let Some(glyph) = aiden_icons::by_component(glyph) {
            button = button.icon(glyph).icon_only();
        }
        header = header.child(button.build(pal, typo));
    }
    header
}

fn small_button<S: 'static>(
    key: &str,
    label: &str,
    variant: button::Variant,
    motion: &Motion,
    on_press: impl Fn(&mut S) + 'static,
) -> Button<S> {
    Button::new(key, label)
        .variant(variant)
        .size(button::Size::Small)
        .reduced(motion.reduced)
        .on_press(move |s: &mut S, _| on_press(s))
}

/// A one-line callout with its one action beside it.
fn callout_row(message: &str, tone: Tone, action: El, pal: &Pal, typo: &Type) -> El {
    let look = pal.status(tone);
    row()
        .items_center()
        .gap(8.0)
        .padding(12.0)
        .radius(RADII.card)
        .fill(look.surface)
        .child(text(message.to_owned()).font(typo.small).color(look.ink).wrap().grow(1.0).min_w(0.0))
        .child(action)
}

#[allow(clippy::too_many_arguments, reason = "the look and the host travel with every part of the layer")]
fn chat_transcript<S: 'static>(
    bot_id: &str,
    status: &BotHeadStatus,
    data: Option<&BotHeadData>,
    notice: &MiniChatNotice,
    host: &BubbleHeadsHost<'_, S>,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let on_action = host.on_action;
    let name = &status.name;
    let mut lines = col().w_full().gap(12.0).px(12.0).py(8.0);
    match data.and_then(|d| d.snapshot.as_ref()) {
        None if data.is_some_and(|d| d.failed) => {
            let id = bot_id.to_owned();
            let retry = small_button("bot-bubble-reload", "Try again", button::Variant::Filled, motion, move |s| {
                on_action(s, BotBubbleUiAction::ReloadChat(id.clone()));
            });
            let message = format!("Aiden couldn’t load {name}’s chat.");
            lines = lines.child(callout_row(&message, Tone::Red, retry.build(pal, typo), pal, typo).role("alert"));
        }
        None => {
            let bar = |w: f32, h: f32| el().size(w, h).radius(RADII.card).fill(pal.well);
            lines = lines.child(
                col()
                    .key("bot-bubble-chat-loading")
                    .role("status")
                    .label("Loading chat")
                    .gap(12.0)
                    .child(row().justify_end().child(bar(128.0, 32.0)))
                    .child(bar(192.0, 48.0)),
            );
        }
        Some(snapshot) => {
            if let Some(transcript) = host.transcript.and_then(|f| f(bot_id)) {
                lines = lines.child(transcript);
            } else {
                for entry in &snapshot.entries {
                    let (id, body, theirs) = match entry {
                        BotTranscriptEntry::Assistant { id, text, .. } => (id, text.as_str(), false),
                        BotTranscriptEntry::User { id, text, .. }
                        | BotTranscriptEntry::QuestionAnswer { id, text, .. }
                        | BotTranscriptEntry::HandoffResult { id, line: text, .. } => (id, text.as_str(), true),
                        BotTranscriptEntry::Peer { .. }
                        | BotTranscriptEntry::Routine { .. }
                        | BotTranscriptEntry::Issue { .. } => continue,
                    };
                    if body.trim().is_empty() {
                        continue;
                    }
                    let mut line = styled(body, Step::Regular, Ink::Primary, pal, typo).wrap().max_w(260.0);
                    if theirs {
                        line = el().px(12.0).py(8.0).radius(RADII.card).fill(pal.control).child(line);
                    }
                    let entry = row().key(format!("bot-bubble-entry-{id}")).child(line);
                    lines = lines.child(if theirs { entry.justify_end() } else { entry });
                }
            }
        }
    }
    // A question with no card to answer it on is one more thing to finish in Aiden.
    let question = data.and_then(|d| d.snapshot.as_ref()).is_some_and(|s| s.has_question) && host.question.is_none();
    if notice.text.is_some() || notice.elsewhere || question {
        let id = bot_id.to_owned();
        let open = small_button("bot-bubble-notice-open", "Open in Aiden", button::Variant::Filled, motion, move |s| {
            on_action(s, BotBubbleUiAction::OpenInAiden(id.clone()));
        });
        let message = notice.text.clone().unwrap_or_else(|| format!("{name} needs you in Aiden."));
        lines = lines.child(callout_row(&message, Tone::Warning, open.build(pal, typo), pal, typo));
    }
    col()
        .key(format!("bot-bubble-transcript-{bot_id}"))
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .child(lines)
}

#[allow(clippy::too_many_arguments, reason = "the look and the host travel with every part of the layer")]
fn chat_footer<S: 'static>(
    state: &BotBubbleHeadsState,
    bot_id: &str,
    status: &BotHeadStatus,
    data: Option<&BotHeadData>,
    notice: &MiniChatNotice,
    closing: bool,
    host: &BubbleHeadsHost<'_, S>,
    pal: &Pal,
    typo: &Type,
    motion: &Motion,
) -> El {
    let on_action = host.on_action;
    let name = &status.name;
    let mut footer = col().gap(8.0).px(12.0).pb(12.0).pt(4.0);
    if let Some(card) = host.approval.and_then(|f| f(bot_id)) {
        footer = footer.child(card);
    } else if let Some(approval) = data.and_then(|d| d.pending_approvals.first()) {
        let (allow_id, deny_id) = (approval.wait_id.clone(), approval.wait_id.clone());
        let deny = small_button(
            &format!("bot-bubble-deny-{deny_id}"),
            "Deny",
            button::Variant::Filled,
            motion,
            move |s: &mut S| on_action(s, BotBubbleUiAction::DenyApproval(deny_id.clone())),
        );
        let allow = small_button(
            &format!("bot-bubble-allow-{allow_id}"),
            "Allow once",
            button::Variant::Accent,
            motion,
            move |s: &mut S| on_action(s, BotBubbleUiAction::AllowApproval(allow_id.clone())),
        );
        footer = footer.child(
            col()
                .key(format!("bot-bubble-approval-{}", approval.wait_id))
                .role("region")
                .label(approval.accessible_region_name(name))
                .padding(10.0)
                .gap(8.0)
                .squircle(RADII.card)
                .fill(pal.control)
                .child(styled(
                    format!("Review before {}", approval.tool_label()),
                    Step::SmallStrong,
                    Ink::Primary,
                    pal,
                    typo,
                ))
                .child(styled(&approval.summary, Step::Small, Ink::Primary, pal, typo).wrap())
                .child(row().gap(8.0).justify_end().child(deny.build(pal, typo)).child(allow.build(pal, typo))),
        );
    }
    let snapshot = data.and_then(|d| d.snapshot.as_ref());
    let question = snapshot.filter(|s| s.has_question).and(host.question).and_then(|f| f(bot_id));
    if let Some(question) = question {
        return footer.child(question);
    }

    let session = state.chat_sessions.get(bot_id);
    let blocked = notice.blocked || data.is_none_or(|d| d.name.is_none());
    let empty = state.draft(bot_id).trim().is_empty();
    let placeholder = match (&notice.text, notice.blocked) {
        (Some(text), true) => text.clone(),
        (None, true) => format!("Answer {name} in Aiden first."),
        (_, false) => format!("Ask {name}"),
    };
    let key = format!("bot-bubble-composer-{bot_id}");
    let label = format!("Message {name}");
    let field = match (session, host.composer) {
        (Some(session), Some(access)) if !closing => {
            let id = bot_id.to_owned();
            let field = text_input(&session.draft, typo.regular)
                .key(key)
                .label(label)
                .placeholder(placeholder, pal.text2)
                .caret(pal.text, pal.list_selection)
                .color(pal.text)
                .spellcheck(true)
                .grow(1.0)
                .on_edit(access)
                .on_submit(move |s: &mut S, _: &mut Tx| on_action(s, BotBubbleUiAction::SendMiniChat(id.clone())));
            auto_grow(field, 1, 5).max_h(112.0)
        }
        _ => {
            let (shown, ink) =
                if empty { (placeholder, pal.text2) } else { (state.draft(bot_id).to_owned(), pal.text) };
            el().key(key)
                .role("textbox")
                .label(label)
                .focusable(!blocked)
                .focus_text_entry(pal.control)
                .grow(1.0)
                .child(text(shown).font(typo.regular).color(ink))
        }
    };
    let mut composer = row()
        .key(format!("bot-bubble-composer-shell-{bot_id}"))
        .items_center()
        .gap(6.0)
        .pl(14.0)
        .pr(4.0)
        .py(4.0)
        .radius(RADII.pill)
        .fill(pal.input)
        .focus_within_flat()
        .child(el().grow(1.0).min_w(0.0).child(field).disabled(blocked));
    let id = bot_id.to_owned();
    let running = snapshot.is_some_and(|s| s.state == BotSessionKind::Running);
    let (button, glyph) = if running && empty {
        let stop = small_button(
            "bot-bubble-stop",
            &format!("Stop {name}"),
            button::Variant::Filled,
            motion,
            move |s: &mut S| on_action(s, BotBubbleUiAction::StopBot(id.clone())),
        );
        (stop, "Square")
    } else {
        let send = small_button("bot-bubble-send", "Send", button::Variant::Accent, motion, move |s: &mut S| {
            on_action(s, BotBubbleUiAction::SendMiniChat(id.clone()));
        })
        .disabled(empty || blocked || session.is_some_and(|s| s.sending));
        (send, "ArrowUp")
    };
    let button = match aiden_icons::by_component(glyph) {
        Some(glyph) => button.icon(glyph).icon_only(),
        None => button,
    };
    composer = composer.child(button.build(pal, typo));
    footer = footer.child(composer);
    if let Some(error) = session.and_then(|s| s.send_error.as_ref()) {
        footer = footer.child(styled(error, Step::Small, Ink::Red, pal, typo).role("alert").wrap());
    }
    footer
}

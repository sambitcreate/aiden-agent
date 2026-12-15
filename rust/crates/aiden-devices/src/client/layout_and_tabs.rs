//! Renderer device layout, tabs, clipboard shortcut, controls queue, multitouch, fold, and Duo control/stream.
//! Port of `renderer/lib/device-{display-rotation,mini-player-layout,multitouch,tabs,clipboard,controls,fold,duo-control,duo-stream}.ts`.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{DeviceKind, DevicePlatform, DeviceSession, DeviceSettings};

// ---------------------------------------------------------------------------
// Display Rotation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FittedBox {
    pub width: f64,
    pub height: f64,
    pub rotation_deg: i32,
}

/// Computes whether a raw portrait iOS frame needs upright rotation and fits the displayed aspect into parent.
pub fn fit_rotated_screen(
    raw_width: f64,
    raw_height: f64,
    orientation_deg: i32,
    platform: DevicePlatform,
    parent_width: f64,
    parent_height: f64,
) -> FittedBox {
    let deg = orientation_deg.rem_euclid(360);
    let raw_is_portrait = raw_height > raw_width;
    let should_rotate = platform == DevicePlatform::Ios && raw_is_portrait && deg != 0;
    let sideways = should_rotate && (deg == 90 || deg == 270);
    let (disp_w, disp_h) = if sideways { (raw_height, raw_width) } else { (raw_width, raw_height) };
    let aspect = if disp_h > 0.0 { disp_w / disp_h } else { 0.5 };
    let (width, height) = if parent_width / parent_height > aspect {
        (parent_height * aspect, parent_height)
    } else {
        (parent_width, parent_width / aspect)
    };
    FittedBox { width, height, rotation_deg: if should_rotate { deg } else { 0 } }
}

// ---------------------------------------------------------------------------
// Mini-Player Layout
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MiniPlayerRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub const MINI_PLAYER_MARGIN: f64 = 16.0;
pub const MINI_PLAYER_SNAP_THRESHOLD: f64 = 24.0;
pub const MINI_PLAYER_MIN_WIDTH: f64 = 180.0;

pub fn default_mini_player_aspect(kind: DeviceKind) -> f64 {
    match kind {
        DeviceKind::Ipad => 3.0 / 4.0,
        DeviceKind::Iphone | DeviceKind::Other => 9.0 / 19.5,
    }
}

pub fn initial_mini_player_rect(container_w: f64, container_h: f64, aspect: f64) -> MiniPlayerRect {
    let height = (container_h * 0.45).clamp(240.0, (container_h - 2.0 * MINI_PLAYER_MARGIN).max(200.0));
    let width = (height * aspect).max(MINI_PLAYER_MIN_WIDTH);
    MiniPlayerRect {
        x: (container_w - width - MINI_PLAYER_MARGIN).max(MINI_PLAYER_MARGIN),
        y: MINI_PLAYER_MARGIN,
        width,
        height,
    }
}

pub fn clamp_and_snap_mini_player(
    rect: MiniPlayerRect,
    container_w: f64,
    container_h: f64,
    snap: bool,
) -> MiniPlayerRect {
    let max_x = (container_w - rect.width - MINI_PLAYER_MARGIN).max(MINI_PLAYER_MARGIN);
    let max_y = (container_h - rect.height - MINI_PLAYER_MARGIN).max(MINI_PLAYER_MARGIN);
    let mut x = rect.x.clamp(MINI_PLAYER_MARGIN, max_x);
    let mut y = rect.y.clamp(MINI_PLAYER_MARGIN, max_y);
    if snap {
        if (x - MINI_PLAYER_MARGIN).abs() <= MINI_PLAYER_SNAP_THRESHOLD {
            x = MINI_PLAYER_MARGIN;
        } else if (max_x - x).abs() <= MINI_PLAYER_SNAP_THRESHOLD {
            x = max_x;
        }
        if (y - MINI_PLAYER_MARGIN).abs() <= MINI_PLAYER_SNAP_THRESHOLD {
            y = MINI_PLAYER_MARGIN;
        } else if (max_y - y).abs() <= MINI_PLAYER_SNAP_THRESHOLD {
            y = max_y;
        }
    }
    MiniPlayerRect { x, y, ..rect }
}

pub fn resize_mini_player_aspect(
    rect: MiniPlayerRect,
    delta_w: f64,
    aspect: f64,
    container_w: f64,
    container_h: f64,
) -> MiniPlayerRect {
    let max_w = (container_w - 2.0 * MINI_PLAYER_MARGIN).max(MINI_PLAYER_MIN_WIDTH);
    let max_h = (container_h - 2.0 * MINI_PLAYER_MARGIN).max(200.0);
    let mut width = (rect.width + delta_w).clamp(MINI_PLAYER_MIN_WIDTH, max_w);
    let mut height = width / aspect;
    if height > max_h {
        height = max_h;
        width = height * aspect;
    }
    // Anchor opposite (top-right) corner
    let right = rect.x + rect.width;
    let x =
        (right - width).clamp(MINI_PLAYER_MARGIN, (container_w - width - MINI_PLAYER_MARGIN).max(MINI_PLAYER_MARGIN));
    let y = rect.y.clamp(MINI_PLAYER_MARGIN, (container_h - height - MINI_PLAYER_MARGIN).max(MINI_PLAYER_MARGIN));
    MiniPlayerRect { x, y, width, height }
}

pub fn mini_player_keyboard_step(
    rect: MiniPlayerRect,
    key: &str,
    shift: bool,
    aspect: f64,
    container_w: f64,
    container_h: f64,
) -> Option<MiniPlayerRect> {
    let step = if shift { 48.0 } else { 12.0 };
    match key {
        "ArrowLeft" => Some(clamp_and_snap_mini_player(
            MiniPlayerRect { x: rect.x - step, ..rect },
            container_w,
            container_h,
            false,
        )),
        "ArrowRight" => Some(clamp_and_snap_mini_player(
            MiniPlayerRect { x: rect.x + step, ..rect },
            container_w,
            container_h,
            false,
        )),
        "ArrowUp" => Some(clamp_and_snap_mini_player(
            MiniPlayerRect { y: rect.y - step, ..rect },
            container_w,
            container_h,
            false,
        )),
        "ArrowDown" => Some(clamp_and_snap_mini_player(
            MiniPlayerRect { y: rect.y + step, ..rect },
            container_w,
            container_h,
            false,
        )),
        "+" | "=" => Some(resize_mini_player_aspect(rect, step, aspect, container_w, container_h)),
        "-" => Some(resize_mini_player_aspect(rect, -step, aspect, container_w, container_h)),
        _ => None,
    }
}

pub fn parse_stored_mini_player_rect(json_str: &str) -> Option<MiniPlayerRect> {
    let r: MiniPlayerRect = serde_json::from_str(json_str).ok()?;
    if r.x.is_finite()
        && r.y.is_finite()
        && r.width.is_finite()
        && r.height.is_finite()
        && r.width >= MINI_PLAYER_MIN_WIDTH
        && r.height > 0.0
    {
        Some(r)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Multitouch Gesture Math
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultitouchMode {
    Single,
    PinchRotate,
    TwoFingerPan,
}

pub fn multitouch_mode_from_modifiers(alt: bool, shift: bool, ctrl: bool, meta: bool) -> MultitouchMode {
    if alt && !ctrl && !meta {
        if shift { MultitouchMode::TwoFingerPan } else { MultitouchMode::PinchRotate }
    } else {
        MultitouchMode::Single
    }
}

/// Mirrors `(x, y)` through `(0.5, 0.5)` to form a symmetric two-finger pair.
pub fn mirror_touch_pair(x: f64, y: f64) -> [(f64, f64); 2] {
    let p1 = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
    let p2 = ((1.0 - p1.0).clamp(0.0, 1.0), (1.0 - p1.1).clamp(0.0, 1.0));
    [p1, p2]
}

/// Moves both fingers together by `(dx, dy)` while clamping both to `[0, 1]` and keeping spacing.
pub fn pan_touch_pair(p1: (f64, f64), p2: (f64, f64), dx: f64, dy: f64) -> [(f64, f64); 2] {
    let min_x = p1.0.min(p2.0);
    let max_x = p1.0.max(p2.0);
    let min_y = p1.1.min(p2.1);
    let max_y = p1.1.max(p2.1);
    let clamped_dx = dx.clamp(-min_x, 1.0 - max_x);
    let clamped_dy = dy.clamp(-min_y, 1.0 - max_y);
    [(p1.0 + clamped_dx, p1.1 + clamped_dy), (p2.0 + clamped_dx, p2.1 + clamped_dy)]
}

// ---------------------------------------------------------------------------
// Device Tabs Store
// ---------------------------------------------------------------------------

pub const MAX_TAB_NAME_LENGTH: usize = 48;
pub const MAX_STORED_TAB_CHATS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceTab {
    pub host_id: String,
    pub device_id: String,
    pub custom_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeviceTabsStore {
    pub auto_show_agent_device: bool,
    tabs_by_chat: BTreeMap<String, Vec<DeviceTab>>,
    active_by_chat: HashMap<String, usize>,
    closed_keys: HashMap<String, Vec<(String, String)>>,
    saved_names: HashMap<(String, String), String>,
}

impl Default for DeviceTabsStore {
    fn default() -> Self {
        Self {
            auto_show_agent_device: true,
            tabs_by_chat: BTreeMap::new(),
            active_by_chat: HashMap::new(),
            closed_keys: HashMap::new(),
            saved_names: HashMap::new(),
        }
    }
}

impl DeviceTabsStore {
    pub fn sync_sessions(&mut self, chat_id: &str, sessions: &[DeviceSession]) {
        let closed = self.closed_keys.entry(chat_id.to_string()).or_default();
        // Drop closed markers once session disappears
        closed.retain(|(h, d)| sessions.iter().any(|s| s.chat_id == chat_id && s.host_id == *h && s.device_id == *d));

        let tabs = self.tabs_by_chat.entry(chat_id.to_string()).or_default();
        // Remove ended sessions
        tabs.retain(|t| {
            sessions.iter().any(|s| s.chat_id == chat_id && s.host_id == t.host_id && s.device_id == t.device_id)
        });
        for s in sessions.iter().filter(|s| s.chat_id == chat_id) {
            let key = (s.host_id.clone(), s.device_id.clone());
            if closed.contains(&key) {
                continue;
            }
            if !tabs.iter().any(|t| t.host_id == s.host_id && t.device_id == s.device_id) {
                let custom_name = self.saved_names.get(&key).cloned();
                tabs.push(DeviceTab { host_id: s.host_id.clone(), device_id: s.device_id.clone(), custom_name });
                self.active_by_chat.insert(chat_id.to_string(), tabs.len() - 1);
            }
        }
    }

    pub fn tabs(&self, chat_id: &str) -> &[DeviceTab] {
        self.tabs_by_chat.get(chat_id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn active_index(&self, chat_id: &str) -> Option<usize> {
        let len = self.tabs(chat_id).len();
        if len == 0 { None } else { Some(self.active_by_chat.get(chat_id).copied().unwrap_or(0).min(len - 1)) }
    }

    pub fn rename_tab(&mut self, chat_id: &str, host_id: &str, device_id: &str, name: &str) {
        let trimmed: String = name.trim().chars().take(MAX_TAB_NAME_LENGTH).collect();
        let val = if trimmed.is_empty() { None } else { Some(trimmed) };
        let key = (host_id.to_string(), device_id.to_string());
        if let Some(ref v) = val {
            self.saved_names.insert(key, v.clone());
        } else {
            self.saved_names.remove(&key);
        }
        if let Some(tabs) = self.tabs_by_chat.get_mut(chat_id)
            && let Some(t) = tabs.iter_mut().find(|t| t.host_id == host_id && t.device_id == device_id)
        {
            t.custom_name = val;
        }
    }

    pub fn close_tab(&mut self, chat_id: &str, host_id: &str, device_id: &str) {
        self.closed_keys.entry(chat_id.to_string()).or_default().push((host_id.to_string(), device_id.to_string()));
        if let Some(tabs) = self.tabs_by_chat.get_mut(chat_id)
            && let Some(pos) = tabs.iter().position(|t| t.host_id == host_id && t.device_id == device_id)
        {
            tabs.remove(pos);
            let next_idx = pos.saturating_sub(1);
            if tabs.is_empty() {
                self.active_by_chat.remove(chat_id);
            } else {
                self.active_by_chat.insert(chat_id.to_string(), next_idx);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Clipboard Shortcut
// ---------------------------------------------------------------------------

pub fn is_plain_cmd_v(key: &str, meta: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    meta && !ctrl && !alt && !shift && key.eq_ignore_ascii_case("v")
}

// ---------------------------------------------------------------------------
// Controls Action Queue
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct DeviceControlsState {
    pub settings: Option<DeviceSettings>,
    pub last_error: Option<String>,
    pub generation: u64,
    pub busy: bool,
}

impl DeviceControlsState {
    pub fn apply_read(&mut self, gen_id: u64, result: Result<DeviceSettings, String>) {
        if gen_id != self.generation {
            return;
        }
        match result {
            Ok(s) => {
                self.settings = Some(s);
                self.last_error = None;
            }
            Err(e) => {
                self.settings = None;
                self.last_error = Some(e);
            }
        }
    }

    pub fn apply_action_result(&mut self, gen_id: u64, result: Result<DeviceSettings, String>) {
        self.busy = false;
        if gen_id != self.generation {
            return;
        }
        match result {
            Ok(s) => {
                self.settings = Some(s);
                self.last_error = None;
            }
            Err(e) => {
                // Keep last confirmed settings on failure
                self.last_error = Some(e);
            }
        }
    }

    pub fn hide(&mut self) {
        self.generation += 1;
        self.busy = false;
    }
}

// ---------------------------------------------------------------------------
// Fold & Duo Control / Stream
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FoldPosture {
    Closed,
    HalfOpened,
    Flat,
}

impl FoldPosture {
    pub fn default_angle_deg(self) -> f64 {
        match self {
            Self::Closed => 0.0,
            Self::HalfOpened => 90.0,
            Self::Flat => 180.0,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "closed" => Some(Self::Closed),
            "half-opened" => Some(Self::HalfOpened),
            "flat" => Some(Self::Flat),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoldState {
    pub posture: FoldPosture,
    pub angle_deg: f64,
}

pub fn parse_fold_response(value: &Value) -> Option<FoldState> {
    let obj = value.as_object()?;
    let posture = FoldPosture::parse(obj.get("posture")?.as_str()?)?;
    let angle_deg = obj
        .get("angle")
        .and_then(Value::as_f64)
        .filter(|a| a.is_finite() && (0.0..=180.0).contains(a))
        .unwrap_or_else(|| posture.default_angle_deg());
    Some(FoldState { posture, angle_deg })
}

#[derive(Debug, Default)]
pub struct DuoControlQueue {
    pub inflight: Option<f64>,
    pub queued: VecDeque<f64>,
    pub last_error: Option<String>,
    pub seq: u64,
}

impl DuoControlQueue {
    pub fn enqueue_hinge_edit(&mut self, angle: f64) -> Option<(u64, f64)> {
        let clamped = angle.clamp(0.0, 180.0);
        if self.inflight.is_some() {
            // Coalesce queued edits to the latest value
            self.queued.clear();
            self.queued.push_back(clamped);
            None
        } else {
            self.seq += 1;
            self.inflight = Some(clamped);
            Some((self.seq, clamped))
        }
    }

    pub fn enqueue_preset(&mut self, angle: f64) -> Option<(u64, f64)> {
        self.queued.clear();
        self.enqueue_hinge_edit(angle)
    }

    pub fn acknowledge(&mut self, seq: u64) -> Option<(u64, f64)> {
        if seq != self.seq {
            return None;
        }
        self.inflight = None;
        if let Some(next) = self.queued.pop_front() {
            self.seq += 1;
            self.inflight = Some(next);
            Some((self.seq, next))
        } else {
            None
        }
    }

    pub fn fail(&mut self, reason: String) {
        self.inflight = None;
        self.queued.clear();
        self.last_error = Some(reason);
        self.seq += 1;
    }
}

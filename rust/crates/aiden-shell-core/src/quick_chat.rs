//! Pure geometry, mode state machine, security checks, and shared contract parsers for the
//! Floating Chat Starter (Quick Chat) window.
//!
//! Port of `main/windows/quick-chat-window-core.ts`, `main/windows/quick-chat-window-security.ts`,
//! `main/windows/pill-window-platform.ts`, `main/windows/auxiliary-windows.ts`, and
//! `renderer/shared/quick-chat.ts`.

use aiden_core::{EnvSnapshot, Platform};
use aiden_json::Value;
use aiden_shared::window_chrome::is_tiling_window_manager;
use serde::{Deserialize, Serialize};

/// Transparent outer shadow padding around the visible floating card (`px-14 pt-10 pb-[68px]`).
pub const QUICK_CHAT_SHADOW_MARGIN: i32 = 56;

/// Maximum draft text length accepted by Quick Chat handoff requests.
pub const MAX_DRAFT_TEXT_CHARS: usize = 200_000;
/// Maximum number of attachments accepted by Quick Chat handoff requests.
pub const MAX_ATTACHMENTS: usize = 32;
/// Maximum number of queued messages accepted by Quick Chat handoff requests.
pub const MAX_QUEUED_MESSAGES: usize = 32;

/// Stage mode of the floating Quick Chat window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QuickChatWindowMode {
    /// 512x132 visible starter bar + 56px L/R, 40px top, 68px bottom shadow gutter.
    #[serde(rename = "starter")]
    Starter,
    /// Expands upward when ModelPicker / WorkspacePicker popover is open so nothing clips.
    #[serde(rename = "starter-popover")]
    StarterPopover,
    /// 460x592 visible mini-modal + 56px L/R, 40px top, 68px bottom shadow gutter.
    #[serde(rename = "modal")]
    Modal,
}

impl QuickChatWindowMode {
    /// Canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starter => "starter",
            Self::StarterPopover => "starter-popover",
            Self::Modal => "modal",
        }
    }

    /// Stage dimensions `(width, height)` in logical pixels (`QUICK_CHAT_STAGE_SIZES`).
    #[must_use]
    pub const fn stage_size(self) -> StageSize {
        match self {
            Self::Starter => QUICK_CHAT_STAGE_SIZES_STARTER,
            Self::StarterPopover => QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER,
            Self::Modal => QUICK_CHAT_STAGE_SIZES_MODAL,
        }
    }
}

/// Stage dimensions in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageSize {
    pub width: i32,
    pub height: i32,
}

/// `QUICK_CHAT_STAGE_SIZES.starter`.
pub const QUICK_CHAT_STAGE_SIZES_STARTER: StageSize = StageSize { width: 624, height: 240 };
/// `QUICK_CHAT_STAGE_SIZES["starter-popover"]`.
pub const QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER: StageSize = StageSize { width: 624, height: 600 };
/// `QUICK_CHAT_STAGE_SIZES.modal`.
pub const QUICK_CHAT_STAGE_SIZES_MODAL: StageSize = StageSize { width: 572, height: 700 };

/// CLI flag passed to the renderer when Quick Chat uses a gutter-free compact stage on Wayland tiling compositors.
pub const QUICK_CHAT_COMPACT_STAGE_ARGUMENT: &str = "--aiden-quick-chat-compact-stage";
/// `QUICK_CHAT_COMPACT_STARTER_SIZE` / `QUICK_CHAT_COMPACT_STAGE_SIZES.starter`.
pub const QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER: StageSize = StageSize { width: 512, height: 132 };
/// `QUICK_CHAT_COMPACT_STAGE_SIZES["starter-popover"]`.
pub const QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER_POPOVER: StageSize = StageSize { width: 512, height: 492 };
/// `QUICK_CHAT_COMPACT_STAGE_SIZES.modal`.
pub const QUICK_CHAT_COMPACT_STAGE_SIZES_MODAL: StageSize = StageSize { width: 460, height: 592 };

/// Whether `argv` carries [`QUICK_CHAT_COMPACT_STAGE_ARGUMENT`].
#[must_use]
pub fn is_quick_chat_compact_stage_from_argv(argv: &[String]) -> bool {
    argv.iter().any(|arg| arg == QUICK_CHAT_COMPACT_STAGE_ARGUMENT)
}

/// Whether Quick Chat runs as a Wayland window (`isWaylandQuickChat`, `#1079`).
#[must_use]
pub fn is_wayland_quick_chat(platform: Platform, env: &EnvSnapshot, ozone_platform: Option<&str>) -> bool {
    if platform != Platform::Linux {
        return false;
    }
    if let Some(explicit) = ozone_platform.map(str::trim).filter(|v| !v.is_empty()) {
        return explicit.eq_ignore_ascii_case("wayland");
    }
    env.get("XDG_SESSION_TYPE").is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"))
        || env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty())
}

/// Whether Quick Chat should use the tight gutter-free compact stage (`shouldUseCompactQuickChatStage`, `#1079`).
#[must_use]
pub fn should_use_compact_quick_chat_stage(
    platform: Platform,
    env: &EnvSnapshot,
    ozone_platform: Option<&str>,
) -> bool {
    is_wayland_quick_chat(platform, env, ozone_platform) && is_tiling_window_manager(env)
}

/// Stage dimensions for `mode`, choosing compact gutter-free sizes on Wayland tiling compositors (`quickChatStageSize`).
#[must_use]
pub const fn quick_chat_stage_size(mode: QuickChatWindowMode, compact_stage: bool) -> StageSize {
    if !compact_stage {
        return mode.stage_size();
    }
    match mode {
        QuickChatWindowMode::Starter => QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER,
        QuickChatWindowMode::StarterPopover => QUICK_CHAT_COMPACT_STAGE_SIZES_STARTER_POPOVER,
        QuickChatWindowMode::Modal => QUICK_CHAT_COMPACT_STAGE_SIZES_MODAL,
    }
}

/// Compute initial centered placement with optional compact Wayland-tiling stage sizing.
#[must_use]
pub fn compute_quick_chat_initial_bounds_with_stage(
    work_area: RectBounds,
    mode: QuickChatWindowMode,
    compact_stage: bool,
) -> RectBounds {
    let target = quick_chat_stage_size(mode, compact_stage);
    let popover_height = quick_chat_stage_size(QuickChatWindowMode::StarterPopover, compact_stage).height;
    let width = target.width.min(work_area.width) as f64;
    let height = target.height.min(work_area.height) as f64;
    let x = work_area.x as f64 + (work_area.width as f64 - width) / 2.0;
    let starter_anchor_bottom_y =
        work_area.y as f64 + (work_area.height as f64 * 0.72).max((work_area.height.min(popover_height)) as f64);
    let anchor_bottom_y = match mode {
        QuickChatWindowMode::Modal => work_area.y as f64 + (work_area.height as f64 + height) / 2.0,
        QuickChatWindowMode::Starter | QuickChatWindowMode::StarterPopover => starter_anchor_bottom_y,
    };
    let y = anchor_bottom_y - height;
    clamp_bounds_f64(x, y, width, height, work_area)
}

/// Compute transition bounds with optional compact Wayland-tiling stage sizing.
#[must_use]
pub fn compute_quick_chat_transition_bounds_with_stage(
    current: RectBounds,
    work_area: RectBounds,
    next_mode: QuickChatWindowMode,
    compact_stage: bool,
) -> RectBounds {
    let target = quick_chat_stage_size(next_mode, compact_stage);
    let width = target.width.min(work_area.width) as f64;
    let height = target.height.min(work_area.height) as f64;
    let center_x = current.x as f64 + current.width as f64 / 2.0;
    let bottom_y = current.y as f64 + current.height as f64;
    let x = center_x - width / 2.0;
    let y = bottom_y - height;
    clamp_bounds_f64(x, y, width, height, work_area)
}

/// Screen-space rectangle in logical pixels (`RectBounds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// JavaScript-compatible `Math.round` (`floor(v + 0.5)`).
fn js_round(v: f64) -> i32 {
    (v + 0.5).floor() as i32
}

/// Clamp a floating stage to fit inside the display's usable `work_area`, shrinking
/// the stage gracefully on small displays while preserving integer coordinates.
#[must_use]
pub fn clamp_bounds_to_work_area(desired: RectBounds, work_area: RectBounds) -> RectBounds {
    clamp_bounds_f64(desired.x as f64, desired.y as f64, desired.width as f64, desired.height as f64, work_area)
}

fn clamp_bounds_f64(
    desired_x: f64,
    desired_y: f64,
    desired_w: f64,
    desired_h: f64,
    work_area: RectBounds,
) -> RectBounds {
    let width = js_round(desired_w).min(work_area.width).max(1);
    let height = js_round(desired_h).min(work_area.height).max(1);
    let min_x = work_area.x;
    let max_x = work_area.x + work_area.width - width;
    let min_y = work_area.y;
    let max_y = work_area.y + work_area.height - height;
    let x = js_round(desired_x).max(min_x).min(min_x.max(max_x));
    let y = js_round(desired_y).max(min_y).min(min_y.max(max_y));
    RectBounds { x, y, width, height }
}

/// Compute initial centered placement on the cursor display. Places the starter bar
/// horizontally centered and in the lower-middle zone (~72% down) so upward expansion
/// to `starter-popover` or `modal` feels anchored and stays on-screen.
#[must_use]
pub fn compute_quick_chat_initial_bounds(work_area: RectBounds, mode: QuickChatWindowMode) -> RectBounds {
    let target = mode.stage_size();
    let width = target.width.min(work_area.width) as f64;
    let height = target.height.min(work_area.height) as f64;
    let x = work_area.x as f64 + (work_area.width as f64 - width) / 2.0;
    let starter_anchor_bottom_y = work_area.y as f64
        + (work_area.height as f64 * 0.72)
            .max((work_area.height.min(QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height)) as f64);
    let anchor_bottom_y = match mode {
        QuickChatWindowMode::Modal => work_area.y as f64 + (work_area.height as f64 + height) / 2.0,
        QuickChatWindowMode::Starter | QuickChatWindowMode::StarterPopover => starter_anchor_bottom_y,
    };
    let y = anchor_bottom_y - height;
    clamp_bounds_f64(x, y, width, height, work_area)
}

/// Compute target bounds when transitioning between `starter`, `starter-popover`, and `modal`.
/// Anchors the bottom edge and horizontal center of the current window so the composer bar
/// stays visually anchored as the card grows upward.
#[must_use]
pub fn compute_quick_chat_transition_bounds(
    current: RectBounds,
    work_area: RectBounds,
    next_mode: QuickChatWindowMode,
) -> RectBounds {
    let target = next_mode.stage_size();
    let width = target.width.min(work_area.width) as f64;
    let height = target.height.min(work_area.height) as f64;
    let center_x = current.x as f64 + current.width as f64 / 2.0;
    let bottom_y = current.y as f64 + current.height as f64;
    clamp_bounds_f64(center_x - width / 2.0, bottom_y - height, width, height, work_area)
}

/// Input to [`should_hide_quick_chat_on_blur`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurHideInput {
    pub mode: QuickChatWindowMode,
    pub keep_open_on_blur: bool,
    pub now: i64,
    pub suppress_blur_until: i64,
}

/// Whether the Quick Chat window should hide on blur (`shouldHideQuickChatOnBlur`).
#[must_use]
pub const fn should_hide_quick_chat_on_blur(input: BlurHideInput) -> bool {
    if input.now < input.suppress_blur_until {
        return false;
    }
    match input.mode {
        QuickChatWindowMode::Modal => !input.keep_open_on_blur,
        QuickChatWindowMode::Starter | QuickChatWindowMode::StarterPopover => true,
    }
}

/// External hides (blur, global toggle, window close) dismiss transient starter popovers so
/// the next invocation restores the compact starter bar instead of an oversized 600px stage,
/// while preserving an active State 2 mini-modal (`resolveQuickChatModeOnHide`).
#[must_use]
pub const fn resolve_quick_chat_mode_on_hide(mode: QuickChatWindowMode) -> QuickChatWindowMode {
    match mode {
        QuickChatWindowMode::StarterPopover => QuickChatWindowMode::Starter,
        QuickChatWindowMode::Starter | QuickChatWindowMode::Modal => mode,
    }
}

/// Input to [`resolve_next_quick_chat_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextModeInput {
    pub current_mode: QuickChatWindowMode,
    pub requested_mode: QuickChatWindowMode,
    pub is_visible: bool,
}

/// Output of [`resolve_next_quick_chat_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextModeDecision {
    pub mode: QuickChatWindowMode,
    pub apply_resize: bool,
}

/// Guard mode transitions so a stale in-flight `starter-popover` request cannot expand a
/// hidden window after blur or the global shortcut already hid it (`resolveNextQuickChatMode`).
#[must_use]
pub const fn resolve_next_quick_chat_mode(input: NextModeInput) -> NextModeDecision {
    if matches!(input.requested_mode, QuickChatWindowMode::StarterPopover) && !input.is_visible {
        return NextModeDecision { mode: resolve_quick_chat_mode_on_hide(input.current_mode), apply_resize: false };
    }
    NextModeDecision { mode: input.requested_mode, apply_resize: true }
}

/// Tracks an in-flight `lastWorkspaceId` settings write so concurrent `settings:get` reads
/// from Quick Chat observe the latest active project workspace immediately before durable
/// persistence settles on disk (`createPendingLastWorkspaceTracker`).
#[derive(Debug, Default, Clone)]
pub struct PendingLastWorkspaceTracker {
    seq: u64,
    pending: Option<String>,
}

impl PendingLastWorkspaceTracker {
    /// Create a fresh tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an in-flight write and return its monotonic token.
    pub fn begin_write(&mut self, workspace_id: impl Into<String>) -> u64 {
        self.seq += 1;
        self.pending = Some(workspace_id.into());
        self.seq
    }

    /// Settle the write for `token`. Older tokens do not clear a newer pending write.
    pub fn settle_write(&mut self, token: u64) {
        if token == self.seq {
            self.pending = None;
        }
    }

    /// Overlay any in-flight `lastWorkspaceId` onto a persisted settings value.
    #[must_use]
    pub fn overlay(&self, persisted: Option<&str>) -> Option<String> {
        self.pending.clone().or_else(|| persisted.map(str::to_owned))
    }
}

/// Sender identity checked by [`is_trusted_quick_chat_sender`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatSenderIdentity<'a> {
    pub web_contents_id: u64,
    pub frame_url: &'a str,
    pub is_main_frame: bool,
}

/// `isTrustedQuickChatSender`: enforces `webContentsId`, main frame, and exact URL.
#[must_use]
pub fn is_trusted_quick_chat_sender(
    expected_web_contents_id: Option<u64>,
    expected_url: &str,
    actual: &QuickChatSenderIdentity<'_>,
) -> bool {
    expected_web_contents_id.is_some_and(|id| id == actual.web_contents_id)
        && !expected_url.is_empty()
        && actual.is_main_frame
        && actual.frame_url == expected_url
}

/// `canPositionFloatingWindow`: skips `setBounds` positioning on Linux Wayland only.
#[must_use]
pub fn can_position_floating_window(platform: &str, session_type: Option<&str>) -> bool {
    !(platform == "linux" && session_type.is_some_and(|s| s.eq_ignore_ascii_case("wayland")))
}

/// Minimal window surface for [`set_auxiliary_background_throttling`].
pub trait AuxiliaryThrottlingWindow {
    fn is_destroyed(&self) -> bool;
    fn web_contents_destroyed(&self) -> bool;
    fn set_background_throttling(&mut self, allowed: bool);
}

/// `setAuxiliaryBackgroundThrottling`: toggles throttling only on live windows and webContents.
pub fn set_auxiliary_background_throttling<W: AuxiliaryThrottlingWindow>(
    window: Option<&mut W>,
    allowed: bool,
) -> bool {
    let Some(win) = window else {
        return false;
    };
    if win.is_destroyed() || win.web_contents_destroyed() {
        return false;
    }
    win.set_background_throttling(allowed);
    true
}

/// Default persistence mode for new Quick Chats (`QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum QuickChatDefaultPersistence {
    #[default]
    #[serde(rename = "ephemeral")]
    Ephemeral,
    #[serde(rename = "noWorkspace")]
    NoWorkspace,
    #[serde(rename = "lastWorkspace")]
    LastWorkspace,
}

impl QuickChatDefaultPersistence {
    /// All valid values in display order.
    pub const ALL: [Self; 3] = [Self::Ephemeral, Self::NoWorkspace, Self::LastWorkspace];

    /// Canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ephemeral => "ephemeral",
            Self::NoWorkspace => "noWorkspace",
            Self::LastWorkspace => "lastWorkspace",
        }
    }

    /// Display label matching `DEFAULT_PERSISTENCE_LABELS`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ephemeral => "Temporary",
            Self::NoWorkspace => "No workspace",
            Self::LastWorkspace => "Last used workspace",
        }
    }
}

/// `parseQuickChatDefaultPersistence`.
#[must_use]
pub fn parse_quick_chat_default_persistence(value: &str) -> Option<QuickChatDefaultPersistence> {
    match value {
        "ephemeral" => Some(QuickChatDefaultPersistence::Ephemeral),
        "noWorkspace" => Some(QuickChatDefaultPersistence::NoWorkspace),
        "lastWorkspace" => Some(QuickChatDefaultPersistence::LastWorkspace),
        _ => None,
    }
}

/// `parseQuickChatWindowMode`.
pub fn parse_quick_chat_window_mode(value: &str) -> Result<QuickChatWindowMode, String> {
    match value {
        "starter" => Ok(QuickChatWindowMode::Starter),
        "starter-popover" => Ok(QuickChatWindowMode::StarterPopover),
        "modal" => Ok(QuickChatWindowMode::Modal),
        _ => Err("Invalid quick chat window mode.".to_owned()),
    }
}

/// Trigger source for opening Quick Chat (`QuickChatOpenSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickChatOpenSource {
    Hotkey,
    Command,
}

impl QuickChatOpenSource {
    /// Canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hotkey => "hotkey",
            Self::Command => "command",
        }
    }
}

/// Notification sent to Quick Chat once the main window claims a handoff (`QuickChatHandoffCompletePayload`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickChatHandoffCompletePayload {
    Draft,
    Chat { chat_id: String },
}

impl QuickChatHandoffCompletePayload {
    /// Kind string (`"draft"` or `"chat"`).
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Chat { .. } => "chat",
        }
    }
}

/// A queued follow-up message carried across a Quick Chat → main window handoff (`HandoffQueuedMessage`).
#[derive(Debug, Clone, PartialEq)]
pub struct HandoffQueuedMessage {
    pub content: String,
    pub attachments: Vec<Value>,
}

/// Parsed `quickChat:expandToMain` request (`QuickChatExpandRequest`).
#[derive(Debug, Clone, PartialEq)]
pub enum QuickChatExpandRequest {
    Draft {
        workspace_id: String,
        text: String,
        attachments: Vec<Value>,
        provider_id: Option<String>,
        model: Option<String>,
        ephemeral: bool,
    },
    Chat {
        chat_id: String,
        draft_text: Option<String>,
        draft_attachments: Option<Vec<Value>>,
        queued_messages: Option<Vec<HandoffQueuedMessage>>,
    },
}

/// Result of `quickChat:expandToMain` (`QuickChatExpandResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickChatExpandResult {
    pub ok: bool,
}

fn parse_attachments(value: Option<&Value>, field_name: &str) -> Result<Vec<Value>, String> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    let Some(arr) = val.as_array() else {
        return Err(format!("Invalid quick chat {field_name}."));
    };
    if arr.len() > MAX_ATTACHMENTS {
        return Err(format!("Invalid quick chat {field_name}."));
    }
    Ok(arr.clone())
}

fn parse_queued_messages(value: Option<&Value>) -> Result<Option<Vec<HandoffQueuedMessage>>, String> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(arr) = val.as_array() else {
        return Err("Invalid quick chat queuedMessages.".to_owned());
    };
    if arr.len() > MAX_QUEUED_MESSAGES {
        return Err("Invalid quick chat queuedMessages.".to_owned());
    }
    let mut parsed = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err("Invalid quick chat queued message item.".to_owned());
        };
        let Some(content) = obj.get("content").and_then(Value::as_str) else {
            return Err("Invalid quick chat queued message item.".to_owned());
        };
        if content.chars().count() > MAX_DRAFT_TEXT_CHARS {
            return Err("Queued message exceeds maximum length.".to_owned());
        }
        let attachments = match obj.get("attachments") {
            Some(att) => parse_attachments(Some(att), "queued message attachments")?,
            None => Vec::new(),
        };
        parsed.push(HandoffQueuedMessage { content: content.to_owned(), attachments });
    }
    Ok(Some(parsed))
}

/// `parseQuickChatExpandRequest`: strictly validates draft and chat expand payloads.
pub fn parse_quick_chat_expand_request(value: &Value) -> Result<QuickChatExpandRequest, String> {
    let Some(obj) = value.as_object() else {
        return Err("Quick chat expand request must be an object.".to_owned());
    };
    match obj.get("kind").and_then(Value::as_str) {
        Some("draft") => {
            let workspace_id = obj.get("workspaceId").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if workspace_id.is_empty() || workspace_id.len() > 256 || workspace_id.contains('\0') {
                return Err("Invalid quick chat draft workspaceId.".to_owned());
            }
            let text = obj.get("text").and_then(Value::as_str).unwrap_or("");
            if text.chars().count() > MAX_DRAFT_TEXT_CHARS {
                return Err("Quick chat draft text exceeds maximum length.".to_owned());
            }
            let attachments = parse_attachments(obj.get("attachments"), "attachments")?;
            let provider_id = obj
                .get("providerId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty() && s.len() <= 128)
                .map(|s| s.trim().to_owned());
            let model = obj
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty() && s.len() <= 256)
                .map(|s| s.trim().to_owned());
            let ephemeral = match obj.get("ephemeral") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("Invalid quick chat draft ephemeral flag.".to_owned()),
            };
            Ok(QuickChatExpandRequest::Draft {
                workspace_id: workspace_id.to_owned(),
                text: text.to_owned(),
                attachments,
                provider_id,
                model,
                ephemeral,
            })
        }
        Some("chat") => {
            let chat_id = obj.get("chatId").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if chat_id.is_empty() || chat_id.len() > 256 || chat_id.contains('\0') {
                return Err("Invalid quick chat chatId.".to_owned());
            }
            let draft_text = match obj.get("draftText").and_then(Value::as_str) {
                Some(t) if t.chars().count() > MAX_DRAFT_TEXT_CHARS => {
                    return Err("Quick chat draftText exceeds maximum length.".to_owned());
                }
                Some(t) => Some(t.to_owned()),
                None => None,
            };
            let draft_attachments = match obj.get("draftAttachments") {
                Some(val) => {
                    let parsed = parse_attachments(Some(val), "draftAttachments")?;
                    if parsed.is_empty() { None } else { Some(parsed) }
                }
                None => None,
            };
            let queued_messages = parse_queued_messages(obj.get("queuedMessages"))?.filter(|items| !items.is_empty());
            Ok(QuickChatExpandRequest::Chat {
                chat_id: chat_id.to_owned(),
                draft_text,
                draft_attachments,
                queued_messages,
            })
        }
        _ => Err("Quick chat expand request kind must be 'draft' or 'chat'.".to_owned()),
    }
}

/// Valid settings sections (`SETTINGS_SECTIONS` in `renderer/shared/settings-section.ts`).
pub const SETTINGS_SECTIONS: &[&str] = &[
    "providers",
    "agentSlider",
    "limits",
    "subagentModels",
    "subagents",
    "subagentWatchdog",
    "skills",
    "mcp",
    "hooks",
    "websearch",
    "imageGeneration",
    "remoteAccess",
    "peerHosts",
    "otherApps",
    "approvals",
    "appControls",
    "computerUse",
    "bots",
    "botComputers",
    "botBubbles",
    "simulator",
    "memory",
    "scheduledTasks",
    "geminiLive",
    "voice",
    "tts",
    "links",
    "shortcut",
    "appearance",
    "storage",
    "about",
];

/// `parseSettingsSection`.
#[must_use]
pub fn parse_settings_section(value: &str) -> Option<&'static str> {
    SETTINGS_SECTIONS.iter().copied().find(|section| *section == value)
}

#[cfg(test)]
mod compact_stage_tests {
    use super::*;

    #[test]
    fn wayland_tiling_compositors_select_compact_gutter_free_stage_sizes() {
        let hyprland =
            EnvSnapshot::from_pairs([("XDG_SESSION_TYPE", "wayland"), ("HYPRLAND_INSTANCE_SIGNATURE", "sig")]);
        assert!(should_use_compact_quick_chat_stage(Platform::Linux, &hyprland, None));
        assert!(!should_use_compact_quick_chat_stage(Platform::Linux, &hyprland, Some("x11")));
        assert!(!should_use_compact_quick_chat_stage(Platform::MacOs, &hyprland, None));

        let gnome = EnvSnapshot::from_pairs([("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "GNOME")]);
        assert!(!should_use_compact_quick_chat_stage(Platform::Linux, &gnome, None));

        assert_eq!(quick_chat_stage_size(QuickChatWindowMode::Starter, true), StageSize { width: 512, height: 132 });
        assert_eq!(
            quick_chat_stage_size(QuickChatWindowMode::StarterPopover, true),
            StageSize { width: 512, height: 492 }
        );
        assert_eq!(quick_chat_stage_size(QuickChatWindowMode::Modal, true), StageSize { width: 460, height: 592 });
        assert!(is_quick_chat_compact_stage_from_argv(&[QUICK_CHAT_COMPACT_STAGE_ARGUMENT.to_owned()]));
        assert!(!is_quick_chat_compact_stage_from_argv(&[]));

        let wa = RectBounds { x: 0, y: 0, width: 1920, height: 1080 };
        let initial = compute_quick_chat_initial_bounds_with_stage(wa, QuickChatWindowMode::Starter, true);
        assert_eq!((initial.width, initial.height), (512, 132));
        let pop =
            compute_quick_chat_transition_bounds_with_stage(initial, wa, QuickChatWindowMode::StarterPopover, true);
        assert_eq!((pop.width, pop.height), (512, 492));
        assert_eq!(pop.y + pop.height, initial.y + initial.height);
    }
}

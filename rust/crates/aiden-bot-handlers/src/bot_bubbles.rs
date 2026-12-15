//! Bot bubbles IPC handlers (`bots:bubbles:*`).
//! Port of `main/handlers/bot-bubbles.ts`.
//!
//! Who may call what:
//! - state, close, open, move, bringBack, forgetRecent: the main window or a bubble overlay;
//! - bubble: the main window only (a Bot is bubbled from its chat there);
//! - setInteractive, setDragging, overlayInfo, transitionShown: a current bubble overlay only.

use std::sync::Arc;

use aiden_json::{Object, Value};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::bot_params::parse_bot_id;
use crate::ipc::{BoxFuture, IpcResult};

/// Bubble IPC channels (`BOT_BUBBLE_CHANNELS`).
pub const BOT_BUBBLE_STATE_CHANNEL: &str = "bots:bubbles:state";
pub const BOT_BUBBLE_BUBBLE_CHANNEL: &str = "bots:bubbles:bubble";
pub const BOT_BUBBLE_CLOSE_CHANNEL: &str = "bots:bubbles:close";
pub const BOT_BUBBLE_OPEN_CHANNEL: &str = "bots:bubbles:open";
pub const BOT_BUBBLE_MOVE_CHANNEL: &str = "bots:bubbles:move";
pub const BOT_BUBBLE_BRING_BACK_CHANNEL: &str = "bots:bubbles:bringBack";
pub const BOT_BUBBLE_FORGET_RECENT_CHANNEL: &str = "bots:bubbles:forgetRecent";
pub const BOT_BUBBLE_SET_INTERACTIVE_CHANNEL: &str = "bots:bubbles:setInteractive";
pub const BOT_BUBBLE_SET_DRAGGING_CHANNEL: &str = "bots:bubbles:setDragging";
pub const BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL: &str = "bots:bubbles:transitionShown";
pub const BOT_BUBBLE_OVERLAY_INFO_CHANNEL: &str = "bots:bubbles:overlayInfo";

const INVALID: &str = "Invalid Bot bubble request.";
const UNTRUSTED: &str = "Untrusted Bot bubble sender.";

/// Side of the screen a bubble sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BotBubbleSide {
    Left,
    Right,
}

/// Screen rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Bubble head placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubblePlacement {
    pub side: BotBubbleSide,
    pub y: f64,
    pub display_id: Option<i64>,
}

/// Overlay window geometry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotBubbleOverlayInfo {
    pub display_id: i64,
    pub width: i64,
    pub height: i64,
    /// Whether this overlay is on the primary display, where heads with no display id sit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<bool>,
}

/// Options for `BotBubbleServicePort::bubble`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotBubbleCreateOptions {
    pub side: Option<BotBubbleSide>,
    pub display_id: Option<i64>,
}

/// Who made a bubble IPC call. Each display has its own overlay, so an overlay names its display:
/// the window port must act on the overlay that asked, not on any overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotBubbleSender {
    MainWindow,
    Overlay { display_id: i64 },
    Untrusted,
}

/// `parseBotBubbleRect`.
pub fn parse_bot_bubble_rect(value: &Value) -> Option<BotBubbleRect> {
    const MAX_SIDE: f64 = 20_000.0;
    let obj = value.as_object()?;
    let finite = |key: &str| obj.get(key)?.as_f64().filter(|v| v.is_finite());
    let side = |key: &str| finite(key).filter(|v| *v > 0.0 && *v <= MAX_SIDE);
    Some(BotBubbleRect { x: finite("x")?, y: finite("y")?, width: side("width")?, height: side("height")? })
}

/// `parseBotBubblePlacement`: the share is clamped to 0..=1, not refused.
pub fn parse_bot_bubble_placement(value: &Value) -> Option<BotBubblePlacement> {
    let obj = value.as_object()?;
    let side = match obj.get("side")?.as_str()? {
        "left" => BotBubbleSide::Left,
        "right" => BotBubbleSide::Right,
        _ => return None,
    };
    let y = obj.get("y")?.as_f64().filter(|v| v.is_finite())?.clamp(0.0, 1.0);
    let display_id = match obj.get("displayId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_i64()?),
    };
    Some(BotBubblePlacement { side, y, display_id })
}

/// Host port over `BotBubbleService` (wired in `aiden-desktop` to `aiden_feature_bot_bubbles::BotBubbleService`).
#[async_trait]
pub trait BotBubbleServicePort: Send + Sync {
    async fn state(&self) -> IpcResult<Value>;
    async fn bubble(&self, bot_id: &str, options: BotBubbleCreateOptions) -> IpcResult<Value>;
    async fn close(&self, bot_id: &str) -> IpcResult<Value>;
    async fn open(&self, bot_id: Option<&str>, if_open: Option<&str>) -> IpcResult<Value>;
    async fn move_bubble(&self, bot_id: &str, placement: BotBubblePlacement) -> IpcResult<Value>;
    async fn forget_recent(&self, bot_id: &str) -> IpcResult<Value>;
}

/// Callback that closes a bubble during `bring_back`.
pub type CloseBubbleFn = Box<dyn FnOnce() -> BoxFuture<'static, IpcResult<Value>> + Send>;

/// Host port over the desktop main window and bubble overlay windows.
#[async_trait]
pub trait BotBubbleWindowPort: Send + Sync {
    async fn capture(&self, sender: BotBubbleSender, rect: BotBubbleRect) -> IpcResult<Option<String>>;
    async fn cover_chat(
        &self,
        sender: BotBubbleSender,
        bot_id: &str,
        rect: BotBubbleRect,
        image: &str,
    ) -> IpcResult<bool>;
    fn transition_shown(&self, sender: BotBubbleSender, cover: i64);
    fn play_shrink(&self, sender: BotBubbleSender, bot_id: &str, rect: BotBubbleRect, image: Option<&str>);
    async fn bring_back(&self, bot_id: &str, close: CloseBubbleFn) -> IpcResult<Value>;
    fn display_id_for(&self, sender: BotBubbleSender) -> Option<i64>;
    fn set_interactive(&self, sender: BotBubbleSender, interactive: bool);
    fn set_dragging(&self, sender: BotBubbleSender, dragging: bool);
    fn overlay_info(&self, sender: BotBubbleSender) -> BotBubbleOverlayInfo;
}

fn fields<'a>(raw: &'a Value, allowed: &[&str]) -> IpcResult<&'a Object> {
    let Some(obj) = raw.as_object() else {
        return Err(INVALID.to_owned());
    };
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(INVALID.to_owned());
    }
    Ok(obj)
}

fn optional_rect(value: Option<&Value>) -> IpcResult<Option<BotBubbleRect>> {
    match value {
        None => Ok(None),
        Some(v) => parse_bot_bubble_rect(v).map(Some).ok_or_else(|| INVALID.to_owned()),
    }
}

fn optional_side(value: Option<&Value>) -> IpcResult<Option<BotBubbleSide>> {
    match value {
        None => Ok(None),
        Some(v) => match v.as_str() {
            Some("left") => Ok(Some(BotBubbleSide::Left)),
            Some("right") => Ok(Some(BotBubbleSide::Right)),
            _ => Err(INVALID.to_owned()),
        },
    }
}

fn flag(raw: &Value, key: &str) -> IpcResult<bool> {
    let obj = fields(raw, &[key])?;
    obj.get(key).and_then(Value::as_bool).ok_or_else(|| INVALID.to_owned())
}

/// Dispatcher for all 11 Bot bubble IPC channels, enforcing sender trust levels.
#[derive(Clone)]
pub struct BotBubbleHandlers {
    service: Arc<dyn BotBubbleServicePort>,
    windows: Arc<dyn BotBubbleWindowPort>,
}

impl BotBubbleHandlers {
    pub fn new(service: Arc<dyn BotBubbleServicePort>, windows: Arc<dyn BotBubbleWindowPort>) -> Self {
        Self { service, windows }
    }

    /// Invoke any `bots:bubbles:*` channel from a classified sender.
    pub async fn invoke(&self, channel: &str, sender: BotBubbleSender, raw: Value) -> IpcResult<Value> {
        let require_aiden_window = || -> IpcResult<()> {
            if matches!(sender, BotBubbleSender::MainWindow | BotBubbleSender::Overlay { .. }) {
                Ok(())
            } else {
                Err(UNTRUSTED.to_owned())
            }
        };
        let require_main_window = || -> IpcResult<()> {
            if sender == BotBubbleSender::MainWindow { Ok(()) } else { Err(UNTRUSTED.to_owned()) }
        };
        let require_overlay = || -> IpcResult<()> {
            if matches!(sender, BotBubbleSender::Overlay { .. }) { Ok(()) } else { Err(UNTRUSTED.to_owned()) }
        };

        match channel {
            BOT_BUBBLE_STATE_CHANNEL => {
                require_aiden_window()?;
                if !raw.is_null() {
                    return Err(INVALID.to_owned());
                }
                self.service.state().await
            }
            BOT_BUBBLE_BUBBLE_CHANNEL => {
                require_main_window()?;
                let obj = fields(&raw, &["botId", "sourceRect", "side"])?;
                let bot_id = parse_bot_id(obj.get("botId").unwrap_or(&Value::Null))?;
                let source_rect = optional_rect(obj.get("sourceRect"))?;
                let side = optional_side(obj.get("side"))?;
                let before = self.service.state().await?;
                let is_overlay_host = before.get("host").and_then(Value::as_str) == Some("overlay");
                let image = if let (Some(rect), true) = (source_rect, is_overlay_host) {
                    self.windows.capture(sender, rect).await.ok().flatten()
                } else {
                    None
                };
                let covered = if let (Some(rect), Some(img)) = (source_rect, image.as_deref()) {
                    self.windows.cover_chat(sender, &bot_id, rect, img).await.unwrap_or(false)
                } else {
                    false
                };
                let state = self
                    .service
                    .bubble(&bot_id, BotBubbleCreateOptions { side, display_id: self.windows.display_id_for(sender) })
                    .await?;
                if let Some(rect) = source_rect
                    && state.get("host").and_then(Value::as_str) == Some("overlay")
                    && !covered
                {
                    self.windows.play_shrink(sender, &bot_id, rect, image.as_deref());
                }
                Ok(state)
            }
            BOT_BUBBLE_CLOSE_CHANNEL => {
                require_aiden_window()?;
                let obj = fields(&raw, &["botId"])?;
                let bot_id = parse_bot_id(obj.get("botId").unwrap_or(&Value::Null))?;
                self.service.close(&bot_id).await
            }
            BOT_BUBBLE_OPEN_CHANNEL => {
                require_aiden_window()?;
                let obj = fields(&raw, &["botId", "ifOpen"])?;
                let bot_id = match obj.get("botId") {
                    Some(Value::Null) => None,
                    Some(v) => Some(parse_bot_id(v)?),
                    None => return Err(INVALID.to_owned()),
                };
                let if_open = match obj.get("ifOpen") {
                    None => None,
                    Some(v) => Some(parse_bot_id(v)?),
                };
                self.service.open(bot_id.as_deref(), if_open.as_deref()).await
            }
            BOT_BUBBLE_MOVE_CHANNEL => {
                require_aiden_window()?;
                let obj = fields(&raw, &["botId", "placement"])?;
                let bot_id = parse_bot_id(obj.get("botId").unwrap_or(&Value::Null))?;
                let placement = parse_bot_bubble_placement(obj.get("placement").unwrap_or(&Value::Null))
                    .ok_or_else(|| INVALID.to_owned())?;
                self.service.move_bubble(&bot_id, placement).await
            }
            BOT_BUBBLE_BRING_BACK_CHANNEL => {
                require_aiden_window()?;
                let obj = fields(&raw, &["botId", "sourceRect"])?;
                let bot_id = parse_bot_id(obj.get("botId").unwrap_or(&Value::Null))?;
                optional_rect(obj.get("sourceRect"))?;
                let service = self.service.clone();
                let bot_id_close = bot_id.clone();
                self.windows
                    .bring_back(&bot_id, Box::new(move || Box::pin(async move { service.close(&bot_id_close).await })))
                    .await
            }
            BOT_BUBBLE_FORGET_RECENT_CHANNEL => {
                require_aiden_window()?;
                let obj = fields(&raw, &["botId"])?;
                let bot_id = parse_bot_id(obj.get("botId").unwrap_or(&Value::Null))?;
                self.service.forget_recent(&bot_id).await
            }
            BOT_BUBBLE_SET_INTERACTIVE_CHANNEL => {
                require_overlay()?;
                self.windows.set_interactive(sender, flag(&raw, "interactive")?);
                Ok(Value::Null)
            }
            BOT_BUBBLE_SET_DRAGGING_CHANNEL => {
                require_overlay()?;
                self.windows.set_dragging(sender, flag(&raw, "dragging")?);
                Ok(Value::Null)
            }
            BOT_BUBBLE_TRANSITION_SHOWN_CHANNEL => {
                require_overlay()?;
                let obj = fields(&raw, &["cover"])?;
                let cover = obj.get("cover").and_then(Value::as_i64).ok_or_else(|| INVALID.to_owned())?;
                self.windows.transition_shown(sender, cover);
                Ok(Value::Null)
            }
            BOT_BUBBLE_OVERLAY_INFO_CHANNEL => {
                require_overlay()?;
                if !raw.is_null() {
                    return Err(INVALID.to_owned());
                }
                aiden_json::to_value(&self.windows.overlay_info(sender)).map_err(|e| e.to_string())
            }
            other => Err(format!("Unknown Bot bubble channel: {other}")),
        }
    }
}

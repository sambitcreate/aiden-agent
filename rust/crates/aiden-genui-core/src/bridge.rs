//! Closed guest↔host message contract for inline Generative UI frames
//! (`renderer/shared/generative-ui-bridge.ts`).

use aiden_json::Value;

use crate::generative_ui::GENERATIVE_UI_ESCAPE_MESSAGE;

/// `GENERATIVE_UI_RESIZE_MESSAGE`.
pub const GENERATIVE_UI_RESIZE_MESSAGE: &str = "aiden:generative-ui:resize";
/// `GENERATIVE_UI_PROMPT_MESSAGE`.
pub const GENERATIVE_UI_PROMPT_MESSAGE: &str = "aiden:generative-ui:prompt";
/// `GENERATIVE_UI_THEME_MESSAGE`.
pub const GENERATIVE_UI_THEME_MESSAGE: &str = "aiden:generative-ui:theme";
/// `GENERATIVE_UI_READY_MESSAGE`.
pub const GENERATIVE_UI_READY_MESSAGE: &str = "aiden:generative-ui:ready";

/// `MIN_INLINE_VISUAL_HEIGHT`.
pub const MIN_INLINE_VISUAL_HEIGHT: u32 = 64;
/// `MAX_INLINE_VISUAL_HEIGHT`.
pub const MAX_INLINE_VISUAL_HEIGHT: u32 = 1600;
/// `MAX_GUEST_PROMPT_CHARS`.
pub const MAX_GUEST_PROMPT_CHARS: usize = 2000;
/// `GUEST_PROMPT_COOLDOWN_MS`.
pub const GUEST_PROMPT_COOLDOWN_MS: f64 = 3000.0;

/// `GuestBridgeMessage`.
#[derive(Debug, Clone, PartialEq)]
pub enum GuestBridgeMessage {
    /// Legacy escape string.
    Escape,
    /// Guest bridge is ready.
    Ready,
    /// Guest reported content height.
    Resize {
        /// Height in CSS px.
        height: f64,
    },
    /// Guest requested a follow-up prompt confirmation.
    Prompt {
        /// Prompt text.
        text: String,
    },
}

/// `parseGuestBridgeMessage`.
pub fn parse_guest_bridge_message(data: &Value) -> Option<GuestBridgeMessage> {
    if data.as_str() == Some(GENERATIVE_UI_ESCAPE_MESSAGE) {
        return Some(GuestBridgeMessage::Escape);
    }
    let record = data.as_object()?;
    let msg_type = record.get("type")?.as_str()?;
    match msg_type {
        GENERATIVE_UI_READY_MESSAGE if record.len() == 1 => Some(GuestBridgeMessage::Ready),
        GENERATIVE_UI_RESIZE_MESSAGE if record.len() == 2 => {
            let height = match record.get("height") {
                Some(Value::Number(n)) => *n,
                _ => return None,
            };
            Some(GuestBridgeMessage::Resize { height })
        }
        GENERATIVE_UI_PROMPT_MESSAGE if record.len() == 2 => {
            let text = record.get("text")?.as_str()?.to_owned();
            Some(GuestBridgeMessage::Prompt { text })
        }
        _ => None,
    }
}

/// `clampInlineVisualHeight`.
pub fn clamp_inline_visual_height(height: f64) -> u32 {
    if height.is_nan() {
        return MIN_INLINE_VISUAL_HEIGHT;
    }
    let ceiled = height.ceil();
    if ceiled <= f64::from(MIN_INLINE_VISUAL_HEIGHT) {
        MIN_INLINE_VISUAL_HEIGHT
    } else if ceiled >= f64::from(MAX_INLINE_VISUAL_HEIGHT) {
        MAX_INLINE_VISUAL_HEIGHT
    } else {
        ceiled as u32
    }
}

/// `GuestPromptInput`.
#[derive(Debug, Clone)]
pub struct GuestPromptInput<'a> {
    /// Raw prompt text from the guest.
    pub text: &'a str,
    /// Monotonic milliseconds.
    pub now: f64,
    /// Previous accepted timestamp.
    pub last_accepted_at: Option<f64>,
}

/// `GuestPromptRejectReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestPromptRejectReason {
    /// Empty after trimming.
    Empty,
    /// Exceeded `MAX_GUEST_PROMPT_CHARS` before trimming.
    TooLong,
    /// Within `GUEST_PROMPT_COOLDOWN_MS`.
    Cooldown,
}

/// `GuestPromptDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestPromptDecision {
    /// Show host confirmation UI.
    Confirm {
        /// Trimmed prompt text.
        text: String,
    },
    /// Rejected.
    Reject {
        /// Why it was rejected.
        reason: GuestPromptRejectReason,
    },
}

/// `admitGuestPrompt`.
pub fn admit_guest_prompt(input: &GuestPromptInput<'_>) -> GuestPromptDecision {
    if input.text.encode_utf16().count() > MAX_GUEST_PROMPT_CHARS {
        return GuestPromptDecision::Reject { reason: GuestPromptRejectReason::TooLong };
    }
    let text = aiden_shared::js::trim(input.text);
    if text.is_empty() {
        return GuestPromptDecision::Reject { reason: GuestPromptRejectReason::Empty };
    }
    if let Some(last) = input.last_accepted_at
        && input.now - last < GUEST_PROMPT_COOLDOWN_MS
    {
        return GuestPromptDecision::Reject { reason: GuestPromptRejectReason::Cooldown };
    }
    GuestPromptDecision::Confirm { text: text.to_owned() }
}

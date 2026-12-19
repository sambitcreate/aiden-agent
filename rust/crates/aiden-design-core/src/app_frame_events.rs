//! Main -> renderer events for live app frames (`renderer/shared/design-canvas/app-frame-events.ts`).

use std::sync::LazyLock;

use aiden_core::utf16_len;
use aiden_json::Value;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::app_frame::parse_app_frame_name;
use crate::component_frame::is_component_card_path;

/// IPC event channel for live app frames.
pub const DESIGN_APP_FRAME_CHANNEL: &str = "designCanvas:appFrame";
/// IPC mount channel for live app frames.
pub const DESIGN_APP_FRAME_MOUNT_CHANNEL: &str = "designCanvas:appFrameMount";

/// Dialog kinds suppressed on app frames.
pub const APP_FRAME_DIALOG_KINDS: [&str; 5] = ["alert", "confirm", "prompt", "print", "beforeunload"];

/// At most this many distinct hosts travel with a `blocked` event.
pub const APP_FRAME_BLOCKED_HOSTS: usize = 20;
const HOST_CHARS: usize = 253;
const URL_CHARS: usize = 2048;
const MAX_COUNT: i64 = 1_000_000_000;

/// Dialog kind suppressed inside an app frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppFrameDialogKind {
    /// `window.alert`
    Alert,
    /// `window.confirm`
    Confirm,
    /// `window.prompt`
    Prompt,
    /// `window.print`
    Print,
    /// `beforeunload`
    Beforeunload,
}

/// Main -> renderer event for a mounted live app frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DesignAppFrameEvent {
    /// Subresource requests blocked by CSP / network guard.
    Blocked {
        /// Frame identifier.
        #[serde(rename = "frameId")]
        frame_id: String,
        /// One-use mount token.
        #[serde(rename = "mountToken")]
        mount_token: String,
        /// Total blocked count.
        count: i64,
        /// Distinct blocked hostnames (capped at 20).
        hosts: Vec<String>,
    },
    /// Navigation away from the app origin was refused.
    NavigationRefused {
        /// Frame identifier.
        #[serde(rename = "frameId")]
        frame_id: String,
        /// One-use mount token.
        #[serde(rename = "mountToken")]
        mount_token: String,
        /// Refused URL.
        url: String,
    },
    /// Frame landed on Chromium's blocked page and must be restored.
    NavigationRestore {
        /// Frame identifier.
        #[serde(rename = "frameId")]
        frame_id: String,
        /// One-use mount token.
        #[serde(rename = "mountToken")]
        mount_token: String,
    },
    /// A browser dialog was suppressed.
    DialogSuppressed {
        /// Frame identifier.
        #[serde(rename = "frameId")]
        frame_id: String,
        /// One-use mount token.
        #[serde(rename = "mountToken")]
        mount_token: String,
        /// Dialog kind.
        dialog: AppFrameDialogKind,
    },
    /// Frame's own document failed to load.
    LoadFailed {
        /// Frame identifier.
        #[serde(rename = "frameId")]
        frame_id: String,
        /// One-use mount token.
        #[serde(rename = "mountToken")]
        mount_token: String,
        /// Failure cause and code/status.
        #[serde(flatten)]
        failure: AppFrameLoadFailure,
    },
}

/// Cause of a `load-failed` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "lowercase")]
pub enum AppFrameLoadFailure {
    /// Chromium net error code (`-1000..=-1`, excluding `-3`).
    Network {
        /// Net error code.
        code: i64,
    },
    /// HTTP 4xx/5xx status code.
    Http {
        /// HTTP status code (`400..=599`).
        status: i64,
    },
}

/// Mount error reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignAppFrameMountError {
    /// Live mode is off.
    LiveOff,
    /// App dev server is not running.
    AppNotRunning,
    /// Too many live frames mounted.
    TooManyFrames,
    /// Mount unavailable or reply malformed.
    Unavailable,
}

/// Result of `designCanvas:appFrameMount`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DesignAppFrameMountResult {
    /// Mounted at `origin` (with optional `cardPath` for component cards).
    Ok {
        /// Loopback HTTP origin.
        origin: String,
        /// Optional validated `/__aiden/card?...` path.
        #[serde(rename = "cardPath", skip_serializing_if = "Option::is_none")]
        card_path: Option<String>,
    },
    /// Mount refused or unavailable.
    Err {
        /// Error reason.
        error: DesignAppFrameMountError,
    },
}

static LOOPBACK_ORIGIN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^http://(?:127\.0\.0\.1|localhost|\[::1\]):[0-9]{1,5}$").ok());

fn int_in_range(value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let n = value?.as_f64()?;
    if n.is_finite() && n.fract() == 0.0 && n >= min as f64 && n <= max as f64 { Some(n as i64) } else { None }
}

/// A main -> renderer event, checked field by field; anything else is `None`.
pub fn parse_design_app_frame_event(value: Option<&Value>) -> Option<DesignAppFrameEvent> {
    let obj = value?.as_object()?;
    let frame_id = obj.get("frameId").and_then(Value::as_str)?;
    let mount_token = obj.get("mountToken").and_then(Value::as_str)?;
    let (frame_id, mount_token) = parse_app_frame_name(&format!("aiden-app:{frame_id}:{mount_token}"))?;
    match obj.get("kind").and_then(Value::as_str)? {
        "blocked" => {
            let count = int_in_range(obj.get("count"), 1, MAX_COUNT)?;
            let hosts_arr = obj.get("hosts")?.as_array()?;
            let hosts: Vec<String> = hosts_arr
                .iter()
                .filter_map(Value::as_str)
                .filter(|h| {
                    let len = utf16_len(h);
                    len > 0 && len <= HOST_CHARS
                })
                .take(APP_FRAME_BLOCKED_HOSTS)
                .map(str::to_owned)
                .collect();
            Some(DesignAppFrameEvent::Blocked { frame_id, mount_token, count, hosts })
        }
        "navigation-refused" => {
            let url = obj.get("url").and_then(Value::as_str)?;
            let len = utf16_len(url);
            if len == 0 || len > URL_CHARS {
                return None;
            }
            Some(DesignAppFrameEvent::NavigationRefused { frame_id, mount_token, url: url.to_owned() })
        }
        "navigation-restore" => Some(DesignAppFrameEvent::NavigationRestore { frame_id, mount_token }),
        "dialog-suppressed" => {
            let dialog = match obj.get("dialog").and_then(Value::as_str)? {
                "alert" => AppFrameDialogKind::Alert,
                "confirm" => AppFrameDialogKind::Confirm,
                "prompt" => AppFrameDialogKind::Prompt,
                "print" => AppFrameDialogKind::Print,
                "beforeunload" => AppFrameDialogKind::Beforeunload,
                _ => return None,
            };
            Some(DesignAppFrameEvent::DialogSuppressed { frame_id, mount_token, dialog })
        }
        "load-failed" => {
            let reason = obj.get("reason").and_then(Value::as_str)?;
            let code_val = obj.get("code");
            let status_val = obj.get("status");
            if reason == "network" && status_val.is_none() {
                let code = int_in_range(code_val, -1000, -1)?;
                if code == -3 {
                    return None;
                }
                return Some(DesignAppFrameEvent::LoadFailed {
                    frame_id,
                    mount_token,
                    failure: AppFrameLoadFailure::Network { code },
                });
            }
            if reason == "http" && code_val.is_none() {
                let status = int_in_range(status_val, 400, 599)?;
                return Some(DesignAppFrameEvent::LoadFailed {
                    frame_id,
                    mount_token,
                    failure: AppFrameLoadFailure::Http { status },
                });
            }
            None
        }
        _ => None,
    }
}

/// The mount reply as the renderer reads it; an unknown shape is `Unavailable`.
pub fn parse_design_app_frame_mount_result(value: Option<&Value>) -> DesignAppFrameMountResult {
    if let Some(obj) = value.and_then(Value::as_object) {
        if let Some(origin) = obj.get("origin").and_then(Value::as_str)
            && LOOPBACK_ORIGIN_RE.as_ref().is_some_and(|r| r.is_match(origin))
        {
            if let Some(card_val) = obj.get("cardPath") {
                let Some(card_str) = card_val.as_str() else {
                    return DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable };
                };
                if !is_component_card_path(card_str) {
                    return DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable };
                }
                return DesignAppFrameMountResult::Ok {
                    origin: origin.to_owned(),
                    card_path: Some(card_str.to_owned()),
                };
            }
            return DesignAppFrameMountResult::Ok { origin: origin.to_owned(), card_path: None };
        }
        if let Some(err) = obj.get("error").and_then(Value::as_str) {
            let parsed = match err {
                "live-off" => Some(DesignAppFrameMountError::LiveOff),
                "app-not-running" => Some(DesignAppFrameMountError::AppNotRunning),
                "too-many-frames" => Some(DesignAppFrameMountError::TooManyFrames),
                "unavailable" => Some(DesignAppFrameMountError::Unavailable),
                _ => None,
            };
            if let Some(error) = parsed {
                return DesignAppFrameMountResult::Err { error };
            }
        }
    }
    DesignAppFrameMountResult::Err { error: DesignAppFrameMountError::Unavailable }
}

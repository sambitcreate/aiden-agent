//! Live app frame bridge message parser and command formatter
//! (`renderer/shared/design-canvas/app-bridge-messages.ts`).

use aiden_core::utf16_len;
use aiden_json::{Object, Value, to_value};
use aiden_shared::js::is_safe_integer;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub use crate::app_frame::is_app_source_path;
use crate::app_scan_messages::{AppScanReply, AppTokensReply, parse_app_tokens_reply, parse_scan_reply};
use crate::bridge_messages::{BridgeLocateItem, DesignBridgeMessage, parse_design_bridge_payload, parse_page_element};
use crate::comments::{DesignLocateCandidate, DesignLocateResult, DesignPageElement};
use crate::inspect_values::{
    DesignInspectSource, DesignInspectSourceBase, InspectCommand, InspectReply, parse_inspect_reply,
    parse_inspect_source,
};
use crate::page_text::page_text_str;
use crate::text_edit::{DesignTextChange, DesignTextEditLimits};

/// Message prefix used by the live app frame bridge.
pub const APP_BRIDGE_PREFIX: &str = "aiden-app:";

/// Bounds for app bridge messages (`APP_BRIDGE_LIMITS`).
pub struct AppBridgeLimits;

impl AppBridgeLimits {
    /// Maximum UTF-16 length of a route path.
    pub const ROUTE: usize = 2048;
    /// Maximum UTF-16 length of an error message.
    pub const MESSAGE: usize = 500;
    /// Maximum UTF-16 length of a component or owner name.
    pub const COMPONENT: usize = 120;
    /// Maximum number of owner names.
    pub const OWNERS: usize = 8;
    /// Maximum UTF-16 length of a source path.
    pub const PATH: usize = 512;
    /// Maximum valid source line number.
    pub const LINE: i64 = 10_000_000;
    /// Maximum UTF-16 length of a request id.
    pub const REQUEST_ID: usize = 128;
}

/// Bounds for breakpoint width lists (`APP_BREAKPOINT_LIMITS`).
pub struct AppBreakpointLimits;

impl AppBreakpointLimits {
    /// Minimum breakpoint width in CSS px.
    pub const MIN: i64 = 1;
    /// Maximum breakpoint width in CSS px.
    pub const MAX: i64 = 8000;
    /// Maximum number of breakpoint widths.
    pub const COUNT: usize = 24;
}

/// Kind of error reported by an app bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppBridgeErrorKind {
    /// Uncaught runtime error.
    Error,
    /// Unhandled rejection.
    Rejection,
    /// Framework error overlay.
    Overlay,
    /// Module load failure.
    Module,
}

impl AppBridgeErrorKind {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "error" => Some(Self::Error),
            "rejection" => Some(Self::Rejection),
            "overlay" => Some(Self::Overlay),
            "module" => Some(Self::Module),
            _ => None,
        }
    }
}

/// Source location attached to an app bridge error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppBridgeSourceAt {
    /// Validated relative POSIX source path.
    pub path: String,
    /// Optional 1-based line number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
}

/// Messages posted from a live app frame's bridge to the canvas (`AppBridgeMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AppBridgeMessage {
    /// Bridge ready.
    Ready,
    /// App route changed.
    Route {
        /// Route path starting with `/`.
        path: String,
    },
    /// Runtime/build/module error.
    Error {
        /// Error kind.
        kind: AppBridgeErrorKind,
        /// Sanitized single-line message.
        message: String,
        /// Optional source location.
        #[serde(skip_serializing_if = "Option::is_none")]
        at: Option<AppBridgeSourceAt>,
    },
    /// Hot module replacement update observed.
    Hmr,
    /// Escape key pressed inside the frame.
    Escape,
    /// Media-query breakpoint widths.
    Breakpoints {
        /// Strictly ascending widths in `1..=8000`.
        widths: Vec<i64>,
    },
    /// Source-walk answer to `source-at`.
    #[serde(rename_all = "camelCase")]
    Source {
        /// Request id.
        request_id: String,
        /// Optional component name.
        #[serde(skip_serializing_if = "Option::is_none")]
        component: Option<String>,
        /// Owner component stack.
        owners: Vec<String>,
        /// Validated relative POSIX source path.
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// 1-based line number (only with `path`).
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<i64>,
        /// Optional `"workspace"` base (only with `path`).
        #[serde(skip_serializing_if = "Option::is_none")]
        base: Option<DesignInspectSourceBase>,
    },
    /// Document scroll coordinates.
    Scroll {
        /// Scroll X.
        x: f64,
        /// Scroll Y.
        y: f64,
    },
    /// Picked element (with `source_path` always stripped) and optional source walk.
    #[serde(rename_all = "camelCase")]
    Picked {
        /// Request id.
        request_id: String,
        /// Picked element without `source_path`.
        element: Option<DesignPageElement>,
        /// Pick point `[x, y]`.
        point: [f64; 2],
        /// Optional source walk.
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<DesignInspectSource>,
    },
    /// Located anchors (with `source_path` always stripped).
    #[serde(rename_all = "camelCase")]
    Anchors {
        /// Request id.
        request_id: String,
        /// Map of comment id -> locate result.
        results: IndexMap<String, DesignLocateResult>,
    },
    /// Answer to `expect-update`.
    #[serde(rename_all = "camelCase")]
    Settled {
        /// Request id.
        request_id: String,
        /// Whether the page changed before settling.
        changed: bool,
    },
    /// Inline text editing started.
    #[serde(rename_all = "camelCase")]
    EditStart {
        /// Request id.
        request_id: String,
        /// Edited element without `source_path`.
        element: DesignPageElement,
    },
    /// Inline text editing ended.
    #[serde(rename_all = "camelCase")]
    EditEnd {
        /// Request id.
        request_id: String,
        /// Whether editing was cancelled.
        cancelled: bool,
        /// Whether only plain text nodes changed.
        plain: bool,
        /// Changed text nodes.
        changes: Vec<DesignTextChange>,
        /// Optional full new text when not plain.
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Edited element without `source_path`.
        element: Option<DesignPageElement>,
    },
    /// Root CSS custom properties reply (`tokens`).
    #[serde(rename = "tokens")]
    Tokens(AppTokensReply),
    /// Visible-element style scan reply (`scanned`).
    #[serde(rename = "scanned")]
    Scanned(AppScanReply),
    /// Inspect reply (`inspected` or `measured`).
    #[serde(untagged)]
    Inspect(InspectReply),
}

/// Commands posted to a live app frame's bridge (`AppBridgeCommand`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AppBridgeCommand {
    /// Switch colour scheme.
    SetScheme {
        /// Dark mode flag.
        dark: bool,
    },
    /// Query React/source info at `(x, y)`.
    #[serde(rename_all = "camelCase")]
    SourceAt {
        /// Request id.
        request_id: String,
        /// X coordinate.
        x: f64,
        /// Y coordinate.
        y: f64,
    },
    /// Hover element at `(x, y)`.
    HoverAt {
        /// X coordinate.
        x: f64,
        /// Y coordinate.
        y: f64,
        /// Optional wide hit mode.
        #[serde(skip_serializing_if = "Option::is_none")]
        wide: Option<bool>,
    },
    /// Clear hover highlight.
    #[serde(rename = "hover-at")]
    HoverClear {
        /// Always `true`.
        clear: bool,
    },
    /// Pick element at `(x, y)`.
    #[serde(rename_all = "camelCase")]
    PickAt {
        /// Request id.
        request_id: String,
        /// X coordinate.
        x: f64,
        /// Y coordinate.
        y: f64,
        /// Optional wide hit mode.
        #[serde(skip_serializing_if = "Option::is_none")]
        wide: Option<bool>,
    },
    /// Locate stored comment anchors.
    #[serde(rename_all = "camelCase")]
    Locate {
        /// Request id.
        request_id: String,
        /// Items to locate.
        items: Vec<BridgeLocateItem>,
    },
    /// Highlight a comment anchor.
    #[serde(rename_all = "camelCase")]
    Highlight {
        /// Comment id.
        comment_id: String,
        /// Optional selector fallback.
        #[serde(skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
    },
    /// Clear comment highlight.
    #[serde(rename = "highlight")]
    HighlightClear {
        /// Always `true`.
        clear: bool,
    },
    /// Ask the bridge to reply `settled` once DOM updates finish.
    #[serde(rename_all = "camelCase")]
    ExpectUpdate {
        /// Request id.
        request_id: String,
        /// Milliseconds since the save burst began.
        since_ms: i64,
    },
    /// Start editing the inspected element's words.
    #[serde(rename_all = "camelCase")]
    EditBegin {
        /// Request id.
        request_id: String,
    },
    /// Finish editing.
    EditFinish {
        /// Cancel flag.
        cancel: bool,
    },
    /// Request root CSS variables (`tokens`).
    #[serde(rename_all = "camelCase")]
    TokensRead {
        /// Request id.
        request_id: String,
    },
    /// Request visible-element style scan (`scanned`).
    #[serde(rename_all = "camelCase")]
    Scan {
        /// Request id.
        request_id: String,
    },
    /// Inspect command (`inspect-at`, `inspect-root`, `inspect-step`, `measure-at`, `inspect-clear`).
    #[serde(untagged)]
    Inspect(InspectCommand),
}

/// Plain HTTP loopback origin with a 1..=5 digit port (`http://127.0.0.1:<p>`, `http://localhost:<p>`, `http://[::1]:<p>`).
pub fn is_app_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://") else {
        return false;
    };
    let Some(port) = rest
        .strip_prefix("127.0.0.1:")
        .or_else(|| rest.strip_prefix("localhost:"))
        .or_else(|| rest.strip_prefix("[::1]:"))
    else {
        return false;
    };
    let bytes = port.as_bytes();
    (1..=5).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_digit)
}

fn bounded(value: Option<&Value>, max: usize) -> Option<&str> {
    let s = value?.as_str()?;
    let len = utf16_len(s);
    (len > 0 && len <= max).then_some(s)
}

fn line_number(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    if !is_safe_integer(n) {
        return None;
    }
    let i = n as i64;
    (i > 0 && i <= AppBridgeLimits::LINE).then_some(i)
}

fn source_at(value: &Value) -> Option<AppBridgeSourceAt> {
    let raw = value.as_object()?;
    let path = raw.get("path")?.as_str()?;
    if !is_app_source_path(path) {
        return None;
    }
    Some(AppBridgeSourceAt { path: path.to_owned(), line: line_number(raw.get("line")) })
}

fn edit_text(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if utf16_len(s) > DesignTextEditLimits::CHARS {
        return None;
    }
    Some(page_text_str(s, DesignTextEditLimits::CHARS))
}

fn without_source_path(mut element: DesignPageElement) -> DesignPageElement {
    element.source_path = None;
    element
}

fn parse_edit_end(raw: &Object, request_id: String) -> Option<AppBridgeMessage> {
    let cancelled = raw.get("cancelled")?.as_bool()?;
    let plain = raw.get("plain")?.as_bool()?;
    let raw_changes = raw.get("changes")?.as_array()?;
    if raw_changes.len() > DesignTextEditLimits::CHANGES {
        return None;
    }
    let mut changes = Vec::with_capacity(raw_changes.len());
    for entry in raw_changes {
        let obj = entry.as_object()?;
        let before = edit_text(obj.get("before"))?;
        let after = edit_text(obj.get("after"))?;
        changes.push(DesignTextChange { before, after });
    }
    let element = match raw.get("element") {
        None | Some(Value::Null) => None,
        other => parse_page_element(other).map(without_source_path),
    };
    let text = match raw.get("text") {
        None => None,
        other => Some(edit_text(other)?),
    };
    Some(AppBridgeMessage::EditEnd { request_id, cancelled, plain, changes, text, element })
}

fn parse_breakpoints(value: Option<&Value>) -> Option<Vec<i64>> {
    let arr = value?.as_array()?;
    if arr.len() > AppBreakpointLimits::COUNT {
        return None;
    }
    let mut widths = Vec::with_capacity(arr.len());
    for item in arr {
        let n = item.as_f64()?;
        if !is_safe_integer(n) {
            return None;
        }
        let w = n as i64;
        if !(AppBreakpointLimits::MIN..=AppBreakpointLimits::MAX).contains(&w) {
            return None;
        }
        if let Some(&prev) = widths.last()
            && w <= prev
        {
            return None;
        }
        widths.push(w);
    }
    Some(widths)
}

fn picked_source(value: &Value) -> Option<DesignInspectSource> {
    let raw = value.as_object()?;
    let owners = raw.get("owners")?.as_array()?;
    if owners.len() > AppBridgeLimits::OWNERS {
        return None;
    }
    if owners.iter().any(|o| bounded(Some(o), AppBridgeLimits::COMPONENT).is_none()) {
        return None;
    }
    if let Some(comp) = raw.get("component")
        && bounded(Some(comp), AppBridgeLimits::COMPONENT).is_none()
    {
        return None;
    }
    parse_inspect_source(Some(value))
}

/// Parse a message posted from an app frame, verifying loopback origin and `"aiden-app:"` prefix.
pub fn parse_app_bridge_message(data: Option<&Value>, origin: &str) -> Option<AppBridgeMessage> {
    if !is_app_origin(origin) {
        return None;
    }
    let raw = data?.as_object()?;
    let full_type = raw.get("type")?.as_str()?;
    let msg_type = full_type.strip_prefix(APP_BRIDGE_PREFIX)?;

    match msg_type {
        "ready" => Some(AppBridgeMessage::Ready),
        "hmr" => Some(AppBridgeMessage::Hmr),
        "escape" => Some(AppBridgeMessage::Escape),
        "route" => {
            let path = bounded(raw.get("path"), AppBridgeLimits::ROUTE)?;
            path.starts_with('/').then(|| AppBridgeMessage::Route { path: path.to_owned() })
        }
        "error" => {
            let kind = AppBridgeErrorKind::parse(raw.get("kind")?.as_str()?)?;
            let raw_msg = raw.get("message")?.as_str()?;
            if utf16_len(raw_msg) > AppBridgeLimits::MESSAGE {
                return None;
            }
            let message = page_text_str(raw_msg, AppBridgeLimits::MESSAGE);
            let at = raw.get("at").and_then(source_at);
            Some(AppBridgeMessage::Error { kind, message, at })
        }
        "breakpoints" => parse_breakpoints(raw.get("widths")).map(|widths| AppBridgeMessage::Breakpoints { widths }),
        "source" => {
            let request_id = bounded(raw.get("requestId"), AppBridgeLimits::REQUEST_ID)?.to_owned();
            let raw_owners = raw.get("owners")?.as_array()?;
            if raw_owners.len() > AppBridgeLimits::OWNERS {
                return None;
            }
            let mut owners = Vec::new();
            for owner in raw_owners {
                let name = bounded(Some(owner), AppBridgeLimits::COMPONENT)?;
                let clean = page_text_str(name, AppBridgeLimits::COMPONENT);
                if !clean.is_empty() {
                    owners.push(clean);
                }
            }
            let component = match raw.get("component") {
                None => None,
                other => {
                    let comp = bounded(other, AppBridgeLimits::COMPONENT)?;
                    let clean = page_text_str(comp, AppBridgeLimits::COMPONENT);
                    (!clean.is_empty()).then_some(clean)
                }
            };
            let (path, line, base) = match raw.get("path").and_then(Value::as_str) {
                Some(p) if is_app_source_path(p) => {
                    let line = line_number(raw.get("line"));
                    let base = (raw.get("base").and_then(Value::as_str) == Some("workspace"))
                        .then_some(DesignInspectSourceBase::Workspace);
                    (Some(p.to_owned()), line, base)
                }
                _ => (None, None, None),
            };
            Some(AppBridgeMessage::Source { request_id, component, owners, path, line, base })
        }
        "settled" => {
            let request_id = bounded(raw.get("requestId"), AppBridgeLimits::REQUEST_ID)?.to_owned();
            let changed = raw.get("changed")?.as_bool()?;
            Some(AppBridgeMessage::Settled { request_id, changed })
        }
        "edit-start" => {
            let request_id = bounded(raw.get("requestId"), AppBridgeLimits::REQUEST_ID)?.to_owned();
            let element = parse_page_element(raw.get("element")).map(without_source_path)?;
            Some(AppBridgeMessage::EditStart { request_id, element })
        }
        "edit-end" => {
            let request_id = bounded(raw.get("requestId"), AppBridgeLimits::REQUEST_ID)?.to_owned();
            parse_edit_end(raw, request_id)
        }
        "scroll" => match parse_design_bridge_payload("scroll", raw)? {
            DesignBridgeMessage::Scroll { x, y } => Some(AppBridgeMessage::Scroll { x, y }),
            _ => None,
        },
        "picked" => match parse_design_bridge_payload("picked", raw)? {
            DesignBridgeMessage::Picked { request_id, element, point } => {
                let source = raw.get("source").and_then(picked_source);
                Some(AppBridgeMessage::Picked { request_id, element: element.map(without_source_path), point, source })
            }
            _ => None,
        },
        "anchors" => match parse_design_bridge_payload("anchors", raw)? {
            DesignBridgeMessage::Anchors { request_id, results } => {
                let cleaned: IndexMap<String, DesignLocateResult> = results
                    .into_iter()
                    .map(|(comment_id, result)| {
                        let clean = DesignLocateResult {
                            by_id: result.by_id.map(without_source_path),
                            candidates: result
                                .candidates
                                .into_iter()
                                .map(|c| DesignLocateCandidate {
                                    element: without_source_path(c.element),
                                    selector_match: c.selector_match,
                                })
                                .collect(),
                        };
                        (comment_id, clean)
                    })
                    .collect();
                Some(AppBridgeMessage::Anchors { request_id, results: cleaned })
            }
            _ => None,
        },
        "tokens" => parse_app_tokens_reply(raw).map(AppBridgeMessage::Tokens),
        "scanned" => parse_scan_reply(raw).map(AppBridgeMessage::Scanned),
        other => parse_inspect_reply(other, raw).map(AppBridgeMessage::Inspect),
    }
}

/// Format a command for an app frame with `"aiden-app:"` prefix, returning `None` if `origin` is
/// not a valid loopback app origin.
pub fn format_app_bridge_command(origin: &str, command: &AppBridgeCommand) -> Option<Value> {
    if !is_app_origin(origin) {
        return None;
    }
    let mut val = to_value(command).ok()?;
    let obj = val.as_object_mut()?;
    let cmd_type = obj.get("type")?.as_str()?.to_owned();
    obj.insert("type", Value::String(format!("{APP_BRIDGE_PREFIX}{cmd_type}").into()));
    Some(val)
}

/// Post a prefixed command to a sink only when `origin` is a valid loopback app origin.
pub fn post_to_app_page(origin: &str, command: &AppBridgeCommand, mut post: impl FnMut(Value, &str)) {
    if let Some(payload) = format_app_bridge_command(origin, command) {
        post(payload, origin);
    }
}

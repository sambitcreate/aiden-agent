//! Design page bridge message parser and command formatter
//! (`renderer/shared/design-canvas/bridge-messages.ts` and `main-window-frame-src.json`).

use aiden_core::utf16_len;
use aiden_json::{Object, Value, to_value};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::comments::{DesignLocateCandidate, DesignLocateResult, DesignPageElement};
use crate::inspect_values::{InspectCommand, InspectReply, parse_inspect_reply};
use crate::schema::{DesignCanvasLimits, DesignRect, is_source_stamp};
use crate::text_edit::{DesignTextChange, DesignTextEditLimits};
use crate::tweaks::DesignTweakState;
use crate::unicode_prefix::{clipped_unicode, slice_utf16_floor};

/// Allowed `frame-src` CSP entries for the main window (`main-window-frame-src.json`).
pub const MAIN_WINDOW_FRAME_SRC: [&str; 5] =
    ["'self'", "aiden-genui:", "aiden-design:", "http://localhost:*", "http://127.0.0.1:*"];

/// Message prefix used by the design page bridge.
pub const DESIGN_BRIDGE_PREFIX: &str = "aiden-design:";

const MAX_COORD: f64 = 10_000_000.0;
const MAX_SELECTOR_CHARS: usize = 2000;
const MAX_TEXT_CHARS: usize = 200;
const MAX_TAG_CHARS: usize = 64;
const MAX_ID_CHARS: usize = 128;
const MAX_RESULTS: usize = 200;
const MAX_CANDIDATES: usize = 150;

/// Messages sent from a design page's bridge script to the canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum DesignBridgeMessage {
    /// Page loaded with document height.
    #[serde(rename_all = "camelCase")]
    Ready {
        /// Document height in CSS px.
        doc_height: f64,
    },
    /// Document height changed.
    #[serde(rename_all = "camelCase")]
    Resize {
        /// Document height in CSS px.
        doc_height: f64,
    },
    /// Document scroll position.
    Scroll {
        /// Scroll X.
        x: f64,
        /// Scroll Y.
        y: f64,
    },
    /// Element picked at a point.
    #[serde(rename_all = "camelCase")]
    Picked {
        /// Request id.
        request_id: String,
        /// Picked element, if any.
        element: Option<DesignPageElement>,
        /// Pick point `[x, y]`.
        point: [f64; 2],
    },
    /// Anchor location results keyed by comment id.
    #[serde(rename_all = "camelCase")]
    Anchors {
        /// Request id.
        request_id: String,
        /// Map of comment id -> locate result.
        results: IndexMap<String, DesignLocateResult>,
    },
    /// Inline text editing started.
    EditStart {
        /// Element being edited.
        element: DesignPageElement,
    },
    /// Inline text editing ended.
    #[serde(rename_all = "camelCase")]
    EditEnd {
        /// Whether editing was cancelled.
        cancelled: bool,
        /// Whether only plain text nodes changed.
        plain: bool,
        /// Changed text nodes.
        changes: Vec<DesignTextChange>,
        /// Outer HTML before edit.
        before_html: String,
        /// Outer HTML after edit.
        after_html: String,
        /// Edited element, if available.
        element: Option<DesignPageElement>,
    },
    /// Inspect reply (`inspected` or `measured`).
    #[serde(untagged)]
    Inspect(InspectReply),
}

/// Formatting bar commands during inline text editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesignTextCommand {
    /// Bold.
    #[serde(rename = "bold")]
    Bold,
    /// Italic.
    #[serde(rename = "italic")]
    Italic,
    /// Underline.
    #[serde(rename = "underline")]
    Underline,
    /// Link.
    #[serde(rename = "link")]
    Link,
    /// Unlink.
    #[serde(rename = "unlink")]
    Unlink,
    /// Insert unordered list.
    #[serde(rename = "insertUnorderedList")]
    InsertUnorderedList,
    /// Insert ordered list.
    #[serde(rename = "insertOrderedList")]
    InsertOrderedList,
    /// Align text.
    #[serde(rename = "align")]
    Align,
    /// Change block element.
    #[serde(rename = "block")]
    Block,
}

/// One anchor lookup target sent in a `locate` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeLocateItem {
    /// Comment id.
    pub comment_id: String,
    /// Stored CSS selector.
    pub selector: String,
    /// Stored text excerpt.
    pub text: String,
    /// Stored HTML tag.
    pub tag: String,
}

/// Commands posted to a design page's bridge.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum DesignBridgeCommand {
    /// Hover an element at `(x, y)`.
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
    /// Apply tweak state.
    SetTweaks {
        /// Flattened tweak state.
        #[serde(flatten)]
        state: DesignTweakState,
    },
    /// Trigger a tweak action button.
    TweakAction {
        /// Action id.
        id: String,
    },
    /// Enable or disable inline text editing.
    EditEnable {
        /// Enabled state.
        on: bool,
    },
    /// Run a formatting command.
    EditCommand {
        /// Formatting command.
        command: DesignTextCommand,
        /// Optional argument value.
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    /// Finish inline text editing.
    EditFinish {
        /// Whether to cancel edits.
        cancel: bool,
    },
    /// Inspect command (`inspect-at`, `inspect-root`, `inspect-step`, `measure-at`, `inspect-clear`).
    #[serde(untagged)]
    Inspect(InspectCommand),
}

fn coord(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n.abs() <= MAX_COORD).then_some(n)
}

fn bounded_id(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    let len = utf16_len(s);
    (len > 0 && len <= MAX_ID_CHARS).then(|| s.to_owned())
}

fn parse_rect(value: Option<&Value>) -> Option<DesignRect> {
    let box_obj = value?.as_object()?;
    let x = coord(box_obj.get("x"))?;
    let y = coord(box_obj.get("y"))?;
    let w = coord(box_obj.get("w"))?;
    let h = coord(box_obj.get("h"))?;
    if w < 0.0 || h < 0.0 {
        return None;
    }
    Some(DesignRect { x, y, w, h })
}

fn is_valid_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_TAG_CHARS || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn parse_page_element(value: Option<&Value>) -> Option<DesignPageElement> {
    let raw = value?.as_object()?;
    let rect = parse_rect(raw.get("rect"))?;
    let selector = raw.get("selector")?.as_str()?;
    let text = raw.get("text")?.as_str()?;
    let tag = raw.get("tag")?.as_str()?;
    if !is_valid_tag(tag) {
        return None;
    }
    let source_path = raw.get("sourcePath").and_then(Value::as_str).filter(|s| is_source_stamp(s)).map(str::to_owned);
    let comment_id = bounded_id(raw.get("commentId"));
    let html = raw
        .get("html")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| clipped_unicode(s, DesignCanvasLimits::ANCHOR_HTML_CHARS, ""));
    Some(DesignPageElement {
        selector: clipped_unicode(selector, MAX_SELECTOR_CHARS, ""),
        text: clipped_unicode(text, MAX_TEXT_CHARS, ""),
        tag: tag.to_owned(),
        rect,
        source_path,
        comment_id,
        html,
    })
}

fn parse_locate_result(value: &Value) -> Option<DesignLocateResult> {
    let raw = value.as_object()?;
    let by_id = raw.get("byId").and_then(|v| parse_page_element(Some(v)));
    let mut candidates = Vec::new();
    if let Some(list) = raw.get("candidates").and_then(Value::as_array) {
        for candidate in list.iter().take(MAX_CANDIDATES) {
            if let Some(el) = parse_page_element(Some(candidate)) {
                let selector_match =
                    candidate.as_object().and_then(|o| o.get("selectorMatch")).and_then(Value::as_bool) == Some(true);
                candidates.push(DesignLocateCandidate { element: el, selector_match });
            }
        }
    }
    Some(DesignLocateResult { by_id, candidates })
}

pub(crate) fn parse_design_bridge_payload(msg_type: &str, raw: &Object) -> Option<DesignBridgeMessage> {
    if msg_type == "ready" || msg_type == "resize" {
        let doc_height = coord(raw.get("docHeight"))?;
        if doc_height < 0.0 {
            return None;
        }
        return Some(if msg_type == "ready" {
            DesignBridgeMessage::Ready { doc_height }
        } else {
            DesignBridgeMessage::Resize { doc_height }
        });
    }
    if msg_type == "scroll" {
        let x = coord(raw.get("x"))?;
        let y = coord(raw.get("y"))?;
        return Some(DesignBridgeMessage::Scroll { x, y });
    }
    if msg_type == "picked" {
        let request_id = bounded_id(raw.get("requestId"))?;
        let pts = raw.get("point")?.as_array()?;
        if pts.len() != 2 {
            return None;
        }
        let px = coord(pts.first())?;
        let py = coord(pts.get(1))?;
        let el_val = raw.get("element");
        let element = if matches!(el_val, Some(Value::Null)) { None } else { Some(parse_page_element(el_val)?) };
        return Some(DesignBridgeMessage::Picked { request_id, element, point: [px, py] });
    }
    if msg_type == "edit-start" {
        let element = parse_page_element(raw.get("element"))?;
        return Some(DesignBridgeMessage::EditStart { element });
    }
    if msg_type == "edit-end" {
        let cancelled = raw.get("cancelled")?.as_bool()?;
        let plain = raw.get("plain")?.as_bool()?;
        let raw_changes = raw.get("changes")?.as_array()?;
        if raw_changes.len() > DesignTextEditLimits::CHANGES {
            return None;
        }
        let mut changes = Vec::with_capacity(raw_changes.len());
        for entry in raw_changes {
            let obj = entry.as_object()?;
            let before = obj.get("before")?.as_str()?;
            let after = obj.get("after")?.as_str()?;
            changes.push(DesignTextChange {
                before: slice_utf16_floor(before, DesignTextEditLimits::CHARS).to_owned(),
                after: slice_utf16_floor(after, DesignTextEditLimits::CHARS).to_owned(),
            });
        }
        let html_str = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .map(|s| slice_utf16_floor(s, DesignTextEditLimits::CHARS).to_owned())
                .unwrap_or_default()
        };
        let element = match raw.get("element") {
            None | Some(Value::Null) => None,
            other => parse_page_element(other),
        };
        return Some(DesignBridgeMessage::EditEnd {
            cancelled,
            plain,
            changes,
            before_html: html_str("beforeHtml"),
            after_html: html_str("afterHtml"),
            element,
        });
    }
    if msg_type == "anchors" {
        let request_id = bounded_id(raw.get("requestId"))?;
        let results_obj = raw.get("results")?.as_object()?;
        let mut parsed = IndexMap::new();
        for (key, value) in results_obj.iter().take(MAX_RESULTS) {
            let klen = utf16_len(key);
            if klen > 0
                && klen <= MAX_ID_CHARS
                && let Some(res) = parse_locate_result(value)
            {
                parsed.insert(key.clone(), res);
            }
        }
        return Some(DesignBridgeMessage::Anchors { request_id, results: parsed });
    }
    parse_inspect_reply(msg_type, raw).map(DesignBridgeMessage::Inspect)
}

/// Defensively parse a message posted from a design page's bridge script.
pub fn parse_design_bridge_message(data: Option<&Value>) -> Option<DesignBridgeMessage> {
    let raw = data?.as_object()?;
    let full_type = raw.get("type")?.as_str()?;
    let msg_type = full_type.strip_prefix(DESIGN_BRIDGE_PREFIX)?;
    parse_design_bridge_payload(msg_type, raw)
}

/// Serialize a [`DesignBridgeCommand`] with the `"aiden-design:"` type prefix.
pub fn format_design_bridge_command(command: &DesignBridgeCommand) -> Option<Value> {
    let mut val = to_value(command).ok()?;
    let obj = val.as_object_mut()?;
    let cmd_type = obj.get("type")?.as_str()?.to_owned();
    obj.insert("type", Value::String(format!("{DESIGN_BRIDGE_PREFIX}{cmd_type}").into()));
    Some(val)
}

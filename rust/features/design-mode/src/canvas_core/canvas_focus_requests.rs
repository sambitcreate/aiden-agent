//! Aiden's `canvas_focus` requests, parsed from IPC payloads and held per chat
//! (`renderer/design/canvas-focus-requests.ts`).

use std::collections::HashMap;

use aiden_core::{Clock, SystemClock};
use aiden_json::Value;

/// Element key for the main canvas region (`role="region"`, `label="Design canvas"`).
pub const CANVAS_REGION_KEY: &str = "design-canvas-region";

/// One focus request for the design canvas (`CanvasFocusRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanvasFocusRequest {
    /// Frame ids to fit (whole page when empty).
    pub ids: Vec<String>,
    /// Target page id, when present and non-empty.
    pub page_id: Option<String>,
    /// Main's monotonic `focusId` for the page change, when a non-negative safe integer.
    pub focus_id: Option<u64>,
    /// Marks the person's own placement (`Add ▸ Page from app…`), which never yields.
    pub own: bool,
    /// Selects the frames after fitting and focuses the canvas (Find a frame).
    pub select: bool,
    /// Select without moving keyboard focus to the canvas (Checks' Show).
    pub keep_focus: bool,
    /// Epoch milliseconds when the request was received.
    pub at: u64,
}

/// Result of parsing a `designCanvas:focus` IPC payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCanvasFocus {
    /// Owning chat id.
    pub chat_id: String,
    /// Parsed focus request.
    pub request: CanvasFocusRequest,
}

/// Maximum exact integer representable in IEEE-754 f64 (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn parse_non_negative_safe_int(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    if n.is_finite() && (0.0..=MAX_SAFE_INTEGER).contains(&n) && n.fract() == 0.0 { Some(n as u64) } else { None }
}

/// Parses a `designCanvas:focus` payload with an explicit timestamp (`canvasFocusFrom`).
pub fn canvas_focus_from_at(payload: &Value, at: u64) -> Option<ParsedCanvasFocus> {
    let obj = payload.as_object()?;
    let chat_id = obj.get("chatId")?.as_str()?.to_owned();
    let ids = obj
        .get("frameIds")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let page_id = obj.get("pageId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let focus_id = obj.get("focusId").and_then(parse_non_negative_safe_int);
    let own = obj.get("own").and_then(Value::as_bool) == Some(true);
    Some(ParsedCanvasFocus {
        chat_id,
        request: CanvasFocusRequest { ids, page_id, focus_id, own, select: false, keep_focus: false, at },
    })
}

/// Parses a `designCanvas:focus` payload using the supplied clock (`canvasFocusFrom`).
pub fn canvas_focus_from_with_clock(payload: &Value, clock: &dyn Clock) -> Option<ParsedCanvasFocus> {
    let at = u64::try_from(clock.now_ms()).unwrap_or(0);
    canvas_focus_from_at(payload, at)
}

/// Parses a `designCanvas:focus` payload using the system clock (`canvasFocusFrom`).
pub fn canvas_focus_from(payload: &Value) -> Option<ParsedCanvasFocus> {
    canvas_focus_from_with_clock(payload, &SystemClock::default())
}

/// Snapshot of the person's recent activity on the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonCanvasActivity {
    /// True while a drag/resize gesture is in progress.
    pub gesture: bool,
    /// Milliseconds since the person's last canvas interaction.
    pub since_interaction_ms: u64,
    /// Quiet period required before Aiden's focus may move the view.
    pub quiet_ms: u64,
}

/// Whether a focus request gives way to the person (`focusYieldsToPerson`).
///
/// Aiden's never takes the view while the person drags or within `quiet_ms` of their last move.
/// The person's own placement (`own: true`) never waits.
pub fn focus_yields_to_person(own: bool, person: PersonCanvasActivity) -> bool {
    !own && (person.gesture || person.since_interaction_ms < person.quiet_ms)
}

/// Lightweight node model representing focus ancestry for [`canvas_focus_lost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusNode {
    /// Unique element id.
    pub id: String,
    /// True when attached to the live document/tree.
    pub is_connected: bool,
    /// True for the document body / root fallback target.
    pub is_body: bool,
    /// Optional `data-slot` attribute (e.g. `"popover-content"`).
    pub data_slot: Option<String>,
    /// Optional `data-state` attribute (e.g. `"open"` or `"closed"`).
    pub data_state: Option<String>,
    /// Parent element id, if any.
    pub parent: Option<String>,
}

/// Ancestor tree lookup for [`canvas_focus_lost`].
#[derive(Debug, Clone, Default)]
pub struct FocusTree {
    nodes: HashMap<String, FocusNode>,
}

impl FocusTree {
    /// Creates an empty focus tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or updates a node in the tree.
    pub fn insert(&mut self, node: FocusNode) {
        self.nodes.insert(node.id.clone(), node);
    }

    /// Returns a mutable reference to a node by id.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut FocusNode> {
        self.nodes.get_mut(id)
    }

    /// Detaches a node (simulating `element.remove()`).
    pub fn disconnect(&mut self, id: &str) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.is_connected = false;
            node.parent = None;
        }
    }

    /// True when `ancestor_id` is `node_id` or one of its ancestors.
    fn contains(&self, ancestor_id: &str, node_id: &str) -> bool {
        let mut cursor = Some(node_id);
        let mut guard = 0usize;
        while let Some(id) = cursor {
            if id == ancestor_id {
                return true;
            }
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            cursor = self.nodes.get(id).and_then(|n| n.parent.as_deref());
        }
        false
    }

    /// True when `node_id` or any ancestor matches `[data-slot="popover-content"][data-state="closed"]`.
    fn in_closing_popover(&self, node_id: &str) -> bool {
        let mut cursor = Some(node_id);
        let mut guard = 0usize;
        while let Some(id) = cursor {
            let Some(node) = self.nodes.get(id) else {
                break;
            };
            if node.data_slot.as_deref() == Some("popover-content") && node.data_state.as_deref() == Some("closed") {
                return true;
            }
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
            cursor = node.parent.as_deref();
        }
        false
    }
}

/// Whether focus is the canvas's to take back after a change it made (`canvasFocusLost`, S363).
///
/// Focus is considered lost when nothing is focused, the active element is disconnected, it fell
/// back to the document body, it is already inside `host`, or it sits inside a closing popover
/// (`[data-slot="popover-content"][data-state="closed"]`). A closed trigger outside the canvas
/// (`data-state="closed"` without `data-slot="popover-content"`) is kept.
pub fn canvas_focus_lost(tree: &FocusTree, active_id: Option<&str>, host_id: Option<&str>) -> bool {
    let Some(active_id) = active_id else {
        return true;
    };
    let Some(active) = tree.nodes.get(active_id) else {
        return true;
    };
    if !active.is_connected || active.is_body {
        return true;
    }
    if let Some(host_id) = host_id
        && tree.contains(host_id, active_id)
    {
        return true;
    }
    tree.in_closing_popover(active_id)
}

/// In-memory per-chat store for pending `canvas_focus` requests.
#[derive(Debug, Default)]
pub struct CanvasFocusStore {
    latest: HashMap<String, CanvasFocusRequest>,
}

impl CanvasFocusStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a raw `designCanvas:focus` payload if valid.
    pub fn record_payload(&mut self, payload: &Value) -> bool {
        let Some(parsed) = canvas_focus_from(payload) else {
            return false;
        };
        self.latest.insert(parsed.chat_id, parsed.request);
        true
    }

    /// Records a parsed focus request directly.
    pub fn record(&mut self, chat_id: impl Into<String>, request: CanvasFocusRequest) {
        self.latest.insert(chat_id.into(), request);
    }

    /// Takes the chat's newest focus request once (`takeCanvasFocus`).
    pub fn take(&mut self, chat_id: &str) -> Option<CanvasFocusRequest> {
        self.latest.remove(chat_id)
    }

    /// Forgets a request the canvas already acted on (`forgetCanvasFocus`).
    pub fn forget(&mut self, chat_id: &str) {
        self.latest.remove(chat_id);
    }
}

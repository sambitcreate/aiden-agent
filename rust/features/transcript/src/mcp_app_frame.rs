//! MCP App frame state & Rune view (`renderer/components/mcp-app-frame.tsx`).
//!
//! Renders an MCP App below its tool-call row inside the existing isolated guest
//! (`sandbox="allow-scripts"`, opaque origin, `referrerpolicy="no-referrer"`, `allow="..."`).
//!
//! Lifecycle & safety rules (matching `origin/main` `#1092`):
//! - Live attended turns auto-mount (unless Inline visuals = Off); stored/reopened/unattended
//!   apps wait behind an **Open app** card until the person clicks it.
//! - At most ONE pending interactive ask (`tool` approval, `message`, `download`, `fullscreen`)
//!   at a time, with a 1-second arming guard (`ASK_GUARD_MS = 1_000.0`) before the confirm
//!   button activates.
//! - Rule/hook refusals display the real reason in Aiden's own UI above the app (`refusal_notice`)
//!   while returning ONLY `MCP_APP_REFUSED_TEXT` (`"Refused by your rules."`) to the app.

use std::collections::BTreeMap;

use aiden_shared::mcp_apps::{
    JsonRpcId, MCP_APP_DEFAULT_HEIGHT, MCP_APP_IFRAME_SANDBOX, MCP_APP_REFUSED_TEXT, McpAppDownloadFile,
    McpAppIndexEntryV1, McpAppToolInfo, McpAppViewV1, clamp_mcp_app_height,
};
use serde_json::{Map, Value, json};

use crate::html_frame::HtmlGuestFrame;
use crate::mcp_app_host::{McpAppHost, McpAppHostEffect, error_code};

/// Guard delay before a confirm button (`Run`, `Send`, `Save…`, `Full screen`) becomes clickable.
pub const ASK_GUARD_MS: f64 = 1_000.0;

/// Tool approval card payload (`McpAppToolApproval`).
#[derive(Clone, Debug, PartialEq)]
pub struct FrameToolApproval {
    /// Single-use approval id confirmed in main.
    pub approval_id: String,
    /// Connector display name.
    pub server_name: String,
    /// Tool metadata.
    pub tool: McpAppToolInfo,
    /// Full `mcp_app_review_json` arguments (never truncated).
    pub arguments: String,
}

/// One pending interactive confirmation shown in Aiden's own UI outside the guest iframe.
#[derive(Clone, Debug, PartialEq)]
pub enum McpAppAsk {
    /// App asked to run a tool requiring user approval.
    Tool {
        /// Monotonic ask id.
        ask_id: u64,
        /// Pending JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Approval card payload.
        approval: FrameToolApproval,
        /// Host ms when `Run` becomes enabled (`asked_at + ASK_GUARD_MS`).
        armed_at: f64,
    },
    /// App suggested a user chat message (`ui/message`).
    Message {
        /// Monotonic ask id.
        ask_id: u64,
        /// Pending JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Exact message text to send or add to draft.
        text: String,
        /// Host ms when `Send` / `Add to draft` becomes enabled.
        armed_at: f64,
    },
    /// App wants to save embedded files (`ui/download-file`).
    Download {
        /// Monotonic ask id.
        ask_id: u64,
        /// Pending JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Validated files (<= 4, <= 10 MiB total, active extensions suffixed `.txt`).
        files: Vec<McpAppDownloadFile>,
        /// Host ms when `Save…` becomes enabled.
        armed_at: f64,
    },
    /// App requested fullscreen display mode (`ui/request-display-mode`).
    Fullscreen {
        /// Monotonic ask id.
        ask_id: u64,
        /// Pending JSON-RPC request id.
        rpc_id: JsonRpcId,
        /// Host ms when `Full screen` becomes enabled.
        armed_at: f64,
    },
}

impl McpAppAsk {
    /// Monotonic ask id.
    pub const fn ask_id(&self) -> u64 {
        match self {
            Self::Tool { ask_id, .. }
            | Self::Message { ask_id, .. }
            | Self::Download { ask_id, .. }
            | Self::Fullscreen { ask_id, .. } => *ask_id,
        }
    }

    /// Pending JSON-RPC request id.
    pub fn rpc_id(&self) -> &JsonRpcId {
        match self {
            Self::Tool { rpc_id, .. }
            | Self::Message { rpc_id, .. }
            | Self::Download { rpc_id, .. }
            | Self::Fullscreen { rpc_id, .. } => rpc_id,
        }
    }

    /// Host ms when the confirm button unlocks.
    pub const fn armed_at(&self) -> f64 {
        match self {
            Self::Tool { armed_at, .. }
            | Self::Message { armed_at, .. }
            | Self::Download { armed_at, .. }
            | Self::Fullscreen { armed_at, .. } => *armed_at,
        }
    }

    /// True once the 1-second guard has elapsed.
    pub fn is_armed(&self, now_ms: f64) -> bool {
        now_ms >= self.armed_at()
    }
}

/// Runtime state of one mounted or gated MCP App in the transcript.
#[derive(Clone, Debug)]
pub struct McpAppFrameState {
    /// Owning chat id.
    pub chat_id: String,
    /// Lightweight index entry.
    pub entry: McpAppIndexEntryV1,
    /// True once the app has been opened (either auto-mounted on a live attended turn or clicked).
    pub opened: bool,
    /// Loaded full view once `open` succeeded.
    pub view: Option<McpAppViewV1>,
    /// One-time document URL (`aiden-genui://mcp-app/<token>`).
    pub src: Option<String>,
    /// Current rendered height (clamped `80..=1600`, default `320`).
    pub height: u32,
    /// True when expanded fullscreen in Aiden.
    pub expanded: bool,
    /// True when the isolated guest tab is attached.
    pub guest_attached: bool,
    /// True when keyboard Tab focus entered the guest.
    pub guest_focused: bool,
    /// Load/open error shown in place of the guest.
    pub error: Option<String>,
    /// Policy refusal notice shown in Aiden's own UI above the app (never sent to the app).
    pub refusal_notice: Option<String>,
    /// Single pending interactive prompt (if any).
    pub ask: Option<McpAppAsk>,
    /// Active JSON-RPC host session once opened.
    pub host: Option<McpAppHost>,
}

impl McpAppFrameState {
    /// Build a new frame state for `entry`.
    ///
    /// Auto-mounts ONLY when `live_attended && !inline_visuals_off && !entry.unattended`.
    pub fn new(chat_id: String, entry: McpAppIndexEntryV1, live_attended: bool, inline_visuals_off: bool) -> Self {
        let auto_open = live_attended && !inline_visuals_off && !entry.unattended;
        Self {
            chat_id,
            entry,
            opened: auto_open,
            view: None,
            src: None,
            height: MCP_APP_DEFAULT_HEIGHT,
            expanded: false,
            guest_attached: false,
            guest_focused: false,
            error: None,
            refusal_notice: None,
            ask: None,
            host: None,
        }
    }

    /// Owner key used by `HtmlGuests` for the isolated guest tab (`mcp-app:<app_id>`).
    pub fn guest_owner(&self) -> String {
        format!("mcp-app:{}", self.entry.id)
    }

    /// Guest frame descriptor when loaded.
    pub fn guest_frame(&self) -> Option<HtmlGuestFrame> {
        let src = self.src.as_ref()?;
        Some(HtmlGuestFrame {
            owner: self.guest_owner(),
            src: src.clone(),
            title: self.entry.title.clone(),
            sandbox: MCP_APP_IFRAME_SANDBOX,
        })
    }

    /// Deliver the loaded document URL and view (`mcpApps:open` reply).
    pub fn deliver_open(&mut self, src: String, view: McpAppViewV1, host_version: &str) {
        self.opened = true;
        self.error = None;
        self.src = Some(src);
        self.host = Some(McpAppHost::new(&view, host_version));
        self.view = Some(view);
    }

    /// Record an open failure.
    pub fn deliver_open_error(&mut self, message: String) {
        self.opened = true;
        self.error = Some(message);
    }

    /// Record a rule/hook refusal from main: show `notice` in Aiden UI and reply to the app with
    /// ONLY `MCP_APP_REFUSED_TEXT`.
    pub fn record_rule_refusal(&mut self, rpc_id: JsonRpcId, notice: String) -> Option<McpAppHostEffect> {
        self.refusal_notice = Some(notice);
        self.host
            .as_mut()
            .and_then(|h| h.resolve_request(rpc_id, Err((error_code::REFUSED, MCP_APP_REFUSED_TEXT.to_owned()))))
    }

    /// Stage one interactive ask. If another ask is already pending, immediately refuses the new
    /// RPC request without replacing the existing ask.
    pub fn stage_ask(&mut self, ask: McpAppAsk) -> Option<McpAppHostEffect> {
        if self.ask.is_some() {
            let rpc_id = ask.rpc_id().clone();
            return self.host.as_mut().and_then(|h| {
                h.resolve_request(
                    rpc_id,
                    Err((
                        error_code::REFUSED,
                        "Another request from this app is already waiting for your answer.".to_owned(),
                    )),
                )
            });
        }
        self.ask = Some(ask);
        None
    }

    /// Dismiss the active ask if it matches `ask_id`, replying refused to the app and returning
    /// any pending tool `approval_id` that main should forget.
    pub fn decline_ask(&mut self, ask_id: u64) -> (Option<String>, Option<McpAppHostEffect>) {
        if self.ask.as_ref().is_none_or(|a| a.ask_id() != ask_id) {
            return (None, None);
        }
        let Some(ask) = self.ask.take() else { return (None, None) };
        let approval_id = match &ask {
            McpAppAsk::Tool { approval, .. } => Some(approval.approval_id.clone()),
            _ => None,
        };
        let rpc_id = ask.rpc_id().clone();
        let effect = self
            .host
            .as_mut()
            .and_then(|h| h.resolve_request(rpc_id, Err((error_code::REFUSED, "Declined by the user.".to_owned()))));
        (approval_id, effect)
    }

    /// Process a relayed guest message through this frame's `McpAppHost`.
    pub fn receive_guest_message(
        &mut self,
        data: &Value,
        host_context: Map<String, Value>,
        now_ms: f64,
    ) -> Vec<McpAppHostEffect> {
        if !self.guest_attached {
            return Vec::new();
        }
        let Some(host) = self.host.as_mut() else { return Vec::new() };
        let effects = host.receive(data, host_context, now_ms);
        for effect in &effects {
            match effect {
                McpAppHostEffect::SizeChanged { height } => {
                    self.height = clamp_mcp_app_height(Some(f64::from(*height)));
                }
                McpAppHostEffect::Teardown => {
                    self.opened = false;
                    self.src = None;
                    self.view = None;
                    self.host = None;
                    self.ask = None;
                    self.guest_attached = false;
                    self.guest_focused = false;
                    self.expanded = false;
                }
                _ => {}
            }
        }
        effects
    }
}

/// Collection of mounted MCP App frames on a transcript (`TranscriptUi::mcp_apps`).
#[derive(Clone, Debug, Default)]
pub struct McpAppFrames {
    /// Frames keyed by `app_id`.
    pub frames: BTreeMap<String, McpAppFrameState>,
    next_ask_id: u64,
}

impl McpAppFrames {
    /// Allocate the next monotonic ask id.
    pub fn next_ask_id(&mut self) -> u64 {
        self.next_ask_id += 1;
        self.next_ask_id
    }

    /// Sync the index of apps for `chat_id`, removing frames from other chats or deleted apps.
    pub fn sync_index(
        &mut self,
        chat_id: &str,
        entries: &[McpAppIndexEntryV1],
        live_generation_id: Option<&str>,
        inline_visuals_off: bool,
    ) {
        self.frames.retain(|id, frame| frame.chat_id == chat_id && entries.iter().any(|entry| &entry.id == id));
        for entry in entries {
            if !self.frames.contains_key(&entry.id) {
                let live_attended = live_generation_id.is_some_and(|g| g == entry.generation_id);
                self.frames.insert(
                    entry.id.clone(),
                    McpAppFrameState::new(chat_id.to_owned(), entry.clone(), live_attended, inline_visuals_off),
                );
            }
        }
    }

    /// Resolve a `ui/request-display-mode` fullscreen confirmation once armed.
    pub fn confirm_fullscreen(&mut self, app_id: &str, ask_id: u64, now_ms: f64) -> Option<McpAppHostEffect> {
        let frame = self.frames.get_mut(app_id)?;
        let matches = matches!(
            &frame.ask,
            Some(McpAppAsk::Fullscreen { ask_id: id, .. }) if *id == ask_id && frame.ask.as_ref().is_some_and(|a| a.is_armed(now_ms))
        );
        if !matches {
            return None;
        }
        let Some(McpAppAsk::Fullscreen { rpc_id, .. }) = frame.ask.take() else { return None };
        frame.expanded = true;
        frame.host.as_mut().and_then(|h| h.resolve_request(rpc_id, Ok(json!({ "mode": "fullscreen" }))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_shared::mcp_apps::McpAppCsp;

    fn entry(id: &str, generation_id: &str, unattended: bool) -> McpAppIndexEntryV1 {
        McpAppIndexEntryV1 {
            id: id.to_owned(),
            generation_id: generation_id.to_owned(),
            tool_call_id: "call-1".to_owned(),
            server_name: "Demo".to_owned(),
            title: "Board".to_owned(),
            unattended,
        }
    }

    fn view(id: &str) -> McpAppViewV1 {
        McpAppViewV1 {
            id: id.to_owned(),
            generation_id: "gen-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            server_name: "Demo".to_owned(),
            title: "Board".to_owned(),
            unattended: false,
            tool: McpAppToolInfo { name: "show".to_owned(), title: None, description: None, input_schema: None },
            tool_input: Map::new(),
            tool_result: Map::new(),
            csp: McpAppCsp::default(),
            prefers_border: None,
        }
    }

    #[test]
    fn live_attended_mounts_automatically_while_reopened_unattended_or_off_waits_for_open_app() {
        let mut frames = McpAppFrames::default();
        let e1 = entry("a", "gen-live", false);
        let e2 = entry("b", "gen-old", false);
        let e3 = entry("c", "gen-live", true);
        frames.sync_index("chat-1", &[e1, e2, e3], Some("gen-live"), false);
        assert!(frames.frames["a"].opened, "live attended turn mounts automatically");
        assert!(!frames.frames["b"].opened, "reopened historical app waits behind Open app card");
        assert!(!frames.frames["c"].opened, "unattended app waits behind Open app card");

        let mut off_frames = McpAppFrames::default();
        off_frames.sync_index("chat-1", &[entry("d", "gen-live", false)], Some("gen-live"), true);
        assert!(!off_frames.frames["d"].opened, "Inline visuals Off never auto-mounts");
    }

    #[test]
    fn single_pending_ask_guard_and_rule_refusal_hides_reason_from_app() {
        let mut frame = McpAppFrameState::new("chat-1".to_owned(), entry("a", "gen-1", false), true, false);
        frame.deliver_open("aiden-genui://mcp-app/".to_owned() + &"f".repeat(64), view("a"), "0.73.0");
        frame.guest_attached = true;
        let _ = frame.receive_guest_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "ui/initialize" }),
            Map::new(),
            0.0,
        );

        let ask1 = McpAppAsk::Fullscreen { ask_id: 1, rpc_id: JsonRpcId::Number(2), armed_at: 1_000.0 };
        assert!(frame.stage_ask(ask1).is_none());
        assert!(!frame.ask.as_ref().unwrap().is_armed(999.0));
        assert!(frame.ask.as_ref().unwrap().is_armed(1_000.0));

        // Second concurrent ask is immediately refused without replacing ask1.
        let ask2 =
            McpAppAsk::Message { ask_id: 2, rpc_id: JsonRpcId::Number(3), text: "hi".to_owned(), armed_at: 1_500.0 };
        let refused = frame.stage_ask(ask2).expect("concurrent ask refused");
        assert!(matches!(refused, McpAppHostEffect::Post(v) if v["error"]["code"] == error_code::REFUSED));
        assert_eq!(frame.ask.as_ref().unwrap().ask_id(), 1);

        // Rule refusal shows real notice in Aiden UI, but sends ONLY MCP_APP_REFUSED_TEXT to the app.
        let eff = frame
            .record_rule_refusal(JsonRpcId::Number(4), "Blocked by secret rule XYZ".to_owned())
            .expect("refusal post");
        assert_eq!(frame.refusal_notice.as_deref(), Some("Blocked by secret rule XYZ"));
        if let McpAppHostEffect::Post(v) = eff {
            assert_eq!(v["error"]["message"], MCP_APP_REFUSED_TEXT);
        } else {
            panic!("expected refusal post");
        }
    }
}

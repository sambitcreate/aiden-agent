//! Streaming `render_ui` draft session (`main/services/aiden-ui-draft.ts`).
//!
//! Compiles partial AUM markup tolerantly (`draft: true`) at most once per throttle window,
//! skips unchanged recompiles, flushes on `end`, and retracts on `cancel` / `dispose`.

use std::collections::HashMap;

use aiden_json::{Object, Value, to_string};

use crate::aiden_ui::compile::{CompileAumOptions, compile_aum};
use crate::aiden_ui::types::{AIDEN_UI_CATALOG_VERSION, ChatUiVisualV1};
use crate::aiden_ui::visual::parse_chat_ui_visual_v1;
use crate::generative_ui::{GENERATIVE_UI_DRAFT_THROTTLE_MS, RENDER_UI_TOOL_NAME, is_html_artifact_title};

/// Draft event emitted by [`UiDraftSession`].
#[derive(Debug, Clone, PartialEq)]
pub enum UiDraftEvent {
    UiDraft { tool_call_id: String, visual: Box<ChatUiVisualV1> },
    DraftEnd { tool_call_id: String },
}

impl UiDraftEvent {
    /// Wire representation matching `ChatArtifactEventV1`.
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(1.0));
        match self {
            Self::UiDraft { tool_call_id, visual } => {
                obj.insert("operation", Value::from("ui_draft"));
                obj.insert("toolCallId", Value::from(tool_call_id.as_str()));
                obj.insert("visual", visual.to_aiden_value());
            }
            Self::DraftEnd { tool_call_id } => {
                obj.insert("operation", Value::from("draft_end"));
                obj.insert("toolCallId", Value::from(tool_call_id.as_str()));
            }
        }
        Value::Object(obj)
    }
}

/// Host callbacks driving [`UiDraftSession`] (public id resolution, event sink, timer scheduling).
pub trait UiDraftHost {
    fn public_tool_call_id(&self, raw_tool_call_id: &str) -> Option<String>;
    fn send(&mut self, event: UiDraftEvent);
    /// Schedule a flush callback for `raw_tool_call_id` after `delay_ms`, returning a timer handle.
    fn schedule(&mut self, raw_tool_call_id: String, delay_ms: u64) -> u64;
    fn cancel_scheduled(&mut self, handle: u64);
}

#[derive(Debug, Clone)]
struct UiDraftCall {
    latest_args: Option<Value>,
    timer: Option<u64>,
    public_id: Option<String>,
    last_sent: Option<String>,
    stopped: bool,
}

/// State machine mirroring `createUiDraftSession`.
pub struct UiDraftSession {
    enabled: bool,
    throttle_ms: u64,
    calls: HashMap<String, UiDraftCall>,
}

impl UiDraftSession {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, throttle_ms: GENERATIVE_UI_DRAFT_THROTTLE_MS, calls: HashMap::new() }
    }

    pub fn with_throttle_ms(mut self, throttle_ms: u64) -> Self {
        self.throttle_ms = throttle_ms;
        self
    }

    pub fn delta(&mut self, host: &mut dyn UiDraftHost, raw_tool_call_id: &str, tool_name: &str, args: Value) {
        if !self.enabled || tool_name != RENDER_UI_TOOL_NAME {
            return;
        }
        let call = self.calls.entry(raw_tool_call_id.to_owned()).or_insert_with(|| UiDraftCall {
            latest_args: None,
            timer: None,
            public_id: None,
            last_sent: None,
            stopped: false,
        });
        if call.stopped {
            return;
        }
        call.latest_args = Some(args);
        if call.timer.is_none() {
            call.timer = Some(host.schedule(raw_tool_call_id.to_owned(), self.throttle_ms));
        }
    }

    /// Invoke when the scheduled timer fires for `raw_tool_call_id`.
    pub fn flush_call(&mut self, host: &mut dyn UiDraftHost, raw_tool_call_id: &str) {
        self.apply(host, raw_tool_call_id);
    }

    /// Arguments are complete: flush the final draft and stop scheduling further updates.
    pub fn end(&mut self, host: &mut dyn UiDraftHost, raw_tool_call_id: &str) {
        let Some(call) = self.calls.get_mut(raw_tool_call_id) else {
            return;
        };
        if call.stopped {
            return;
        }
        if let Some(handle) = call.timer.take() {
            host.cancel_scheduled(handle);
        }
        self.apply(host, raw_tool_call_id);
        if let Some(call) = self.calls.get_mut(raw_tool_call_id) {
            stop_call(host, call, false);
        }
    }

    /// The call will not present a visual: retract its draft.
    pub fn cancel(&mut self, host: &mut dyn UiDraftHost, raw_tool_call_id: &str) {
        if let Some(mut call) = self.calls.remove(raw_tool_call_id) {
            stop_call(host, &mut call, true);
        }
    }

    /// Retract every active draft and clear all call state.
    pub fn dispose(&mut self, host: &mut dyn UiDraftHost) {
        let mut keys: Vec<String> = self.calls.keys().cloned().collect();
        keys.sort();
        for key in keys {
            if let Some(mut call) = self.calls.remove(&key) {
                stop_call(host, &mut call, true);
            }
        }
    }

    fn apply(&mut self, host: &mut dyn UiDraftHost, raw_tool_call_id: &str) {
        let Some(call) = self.calls.get_mut(raw_tool_call_id) else {
            return;
        };
        if call.stopped {
            return;
        }
        call.timer = None;
        if call.public_id.is_none() {
            call.public_id = host.public_tool_call_id(raw_tool_call_id);
        }
        let Some(public_id) = call.public_id.clone() else {
            return;
        };
        let Some(args) = call.latest_args.as_ref().and_then(Value::as_object) else {
            return;
        };
        let Some(markup) = args.get("markup").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
            return;
        };
        let compiled = compile_aum(markup, CompileAumOptions { draft: true, ..Default::default() });
        let Some(tree) = compiled.tree else {
            return;
        };
        let raw_title = args
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| is_html_artifact_title(t))
            .or(compiled.title.as_deref())
            .unwrap_or("Visualizing");
        let title = if is_html_artifact_title(raw_title) { raw_title } else { "Visualizing" };

        let mut candidate = Object::new();
        candidate.insert("version", Value::from(1.0));
        candidate.insert("kind", Value::from("ui"));
        candidate.insert("id", Value::from(format!("draft-{public_id}")));
        candidate.insert("toolCallId", Value::from(public_id.as_str()));
        candidate.insert("title", Value::from(title));
        candidate.insert("catalogVersion", Value::from(AIDEN_UI_CATALOG_VERSION as f64));
        if let Ok(tree_val) = serde_json::to_value(&tree).map(aiden_json::Value::from) {
            candidate.insert("tree", tree_val);
        } else {
            return;
        }
        if let Some(data_json) = &compiled.data_json {
            candidate.insert("dataJson", Value::from(data_json.as_str()));
        }
        if let Some(state) = &compiled.state
            && let Ok(state_val) = serde_json::to_value(state).map(aiden_json::Value::from)
        {
            candidate.insert("state", state_val);
        }
        candidate.insert("fallbackText", Value::from(compiled.fallback_text.as_str()));
        if args.get("layout").and_then(Value::as_str) == Some("wide") {
            candidate.insert("layout", Value::from("wide"));
        }

        let Some(visual) = parse_chat_ui_visual_v1(&Value::Object(candidate)) else {
            return;
        };
        let serialized = to_string(&visual.to_aiden_value());
        if call.last_sent.as_deref() == Some(serialized.as_str()) {
            return;
        }
        call.last_sent = Some(serialized);
        host.send(UiDraftEvent::UiDraft { tool_call_id: public_id, visual: Box::new(visual) });
    }
}

fn stop_call(host: &mut dyn UiDraftHost, call: &mut UiDraftCall, retract: bool) {
    if let Some(handle) = call.timer.take() {
        host.cancel_scheduled(handle);
    }
    call.stopped = true;
    if retract
        && let Some(public_id) = &call.public_id
        && call.last_sent.is_some()
    {
        host.send(UiDraftEvent::DraftEnd { tool_call_id: public_id.clone() });
    }
}

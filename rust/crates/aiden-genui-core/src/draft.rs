//! Streaming `render_artifact` draft tracker and session (`main/services/generative-ui-draft.ts`).

use std::collections::HashMap;

use aiden_json::Value;

use crate::generative_ui::{RENDER_ARTIFACT_TOOL_NAME, is_html_artifact_title};
use crate::html::{GenerativeUiDraftCheck, is_generative_ui_draft_acceptable};

/// Re-export `isDraftHtmlAcceptable`.
pub fn is_draft_html_acceptable(html: &str) -> bool {
    is_generative_ui_draft_acceptable(html)
}

/// `DraftAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftAction {
    /// Open a new draft stream.
    Open {
        /// Tool call id.
        tool_call_id: String,
        /// Optional title.
        title: Option<String>,
    },
    /// Append a new suffix chunk.
    Append {
        /// Tool call id.
        tool_call_id: String,
        /// New suffix chunk.
        chunk: String,
    },
    /// Restart because HTML stopped being a prefix of what was sent.
    Restart {
        /// Tool call id.
        tool_call_id: String,
        /// Optional title.
        title: Option<String>,
    },
}

/// `createGenerativeUiDraftTracker`.
#[derive(Default)]
pub struct GenerativeUiDraftTracker {
    sent_by_call: HashMap<String, String>,
}

impl GenerativeUiDraftTracker {
    /// Create a fresh tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Process partially parsed `render_artifact` arguments.
    pub fn update(&mut self, tool_call_id: &str, args: &Value) -> Option<DraftAction> {
        let record = args.as_object()?;
        if record.get("path").and_then(Value::as_str).is_some() {
            return None;
        }
        let html = record.get("html").and_then(Value::as_str).filter(|s| !s.is_empty())?;
        let title = record.get("title").and_then(Value::as_str).map(str::to_owned);
        match self.sent_by_call.get(tool_call_id) {
            None => {
                self.sent_by_call.insert(tool_call_id.to_owned(), String::new());
                Some(DraftAction::Open { tool_call_id: tool_call_id.to_owned(), title })
            }
            Some(sent) => {
                if !html.starts_with(sent.as_str()) {
                    self.sent_by_call.insert(tool_call_id.to_owned(), String::new());
                    return Some(DraftAction::Restart { tool_call_id: tool_call_id.to_owned(), title });
                }
                let chunk = &html[sent.len()..];
                if chunk.is_empty() {
                    return None;
                }
                let chunk = chunk.to_owned();
                self.sent_by_call.insert(tool_call_id.to_owned(), html.to_owned());
                Some(DraftAction::Append { tool_call_id: tool_call_id.to_owned(), chunk })
            }
        }
    }

    /// Forget a finished call.
    pub fn end(&mut self, tool_call_id: &str) {
        self.sent_by_call.remove(tool_call_id);
    }
}

/// Draft event emitted by a draft session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftSessionEvent {
    /// Announce an open or updated draft.
    Draft {
        /// Public `call-N` id.
        tool_call_id: String,
        /// Optional valid title.
        title: Option<String>,
        /// Preview URL.
        src: String,
        /// Optional `"wide"` layout.
        layout: Option<String>,
    },
    /// Retract a draft.
    DraftEnd {
        /// Public `call-N` id.
        tool_call_id: String,
    },
}

/// Sink for an open draft stream.
pub trait DraftStreamSink {
    /// Preview URL.
    fn src(&self) -> &str;
    /// Append checked HTML chunk.
    fn append(&mut self, chunk: &str);
    /// Close the stream.
    fn close(&mut self);
}

struct DraftCall {
    latest_args: Value,
    pending_flush: bool,
    stream: Option<Box<dyn DraftStreamSink>>,
    public_id: Option<String>,
    label: Option<String>,
    wide: bool,
    check: GenerativeUiDraftCheck,
    stopped: bool,
}

fn requests_wide(args: &Value) -> bool {
    args.as_object().and_then(|o| o.get("layout")).and_then(Value::as_str) == Some("wide")
}

/// `createGenerativeUiDraftSession` (deterministic flush-based session for both runtime & tests).
pub struct GenerativeUiDraftSession<P, O>
where
    P: Fn(&str) -> Option<String>,
    O: FnMut(&str) -> Box<dyn DraftStreamSink>,
{
    enabled: bool,
    public_tool_call_id: P,
    open: O,
    tracker: GenerativeUiDraftTracker,
    calls: HashMap<String, DraftCall>,
    events: Vec<DraftSessionEvent>,
}

impl<P, O> GenerativeUiDraftSession<P, O>
where
    P: Fn(&str) -> Option<String>,
    O: FnMut(&str) -> Box<dyn DraftStreamSink>,
{
    /// Create a draft session.
    pub fn new(enabled: bool, public_tool_call_id: P, open: O) -> Self {
        Self {
            enabled,
            public_tool_call_id,
            open,
            tracker: GenerativeUiDraftTracker::new(),
            calls: HashMap::new(),
            events: Vec::new(),
        }
    }

    /// Take all emitted events since the last drain.
    pub fn take_events(&mut self) -> Vec<DraftSessionEvent> {
        std::mem::take(&mut self.events)
    }

    /// Borrow all emitted events so far.
    pub fn events(&self) -> &[DraftSessionEvent] {
        &self.events
    }

    /// Queue a tool-argument delta (coalesced until `flush()` or `end()`).
    pub fn delta(&mut self, raw_tool_call_id: &str, tool_name: &str, args: Value) {
        if !self.enabled || tool_name != RENDER_ARTIFACT_TOOL_NAME {
            return;
        }
        let call = self.calls.entry(raw_tool_call_id.to_owned()).or_insert_with(|| DraftCall {
            latest_args: Value::Null,
            pending_flush: false,
            stream: None,
            public_id: None,
            label: None,
            wide: false,
            check: GenerativeUiDraftCheck::new(),
            stopped: false,
        });
        if call.stopped {
            return;
        }
        call.latest_args = args;
        call.pending_flush = true;
    }

    /// Flush all pending throttled deltas.
    pub fn flush(&mut self) {
        let keys: Vec<String> =
            self.calls.iter().filter(|(_, c)| c.pending_flush && !c.stopped).map(|(k, _)| k.clone()).collect();
        for key in keys {
            self.apply(&key);
        }
    }

    /// Arguments are complete: flush, finish check, close stream, keep draft for replacement.
    pub fn end(&mut self, raw_tool_call_id: &str) {
        if self.calls.get(raw_tool_call_id).is_none_or(|c| c.stopped) {
            return;
        }
        self.apply(raw_tool_call_id);
        let Some(call) = self.calls.get_mut(raw_tool_call_id) else { return };
        if call.stopped {
            return;
        }
        match call.check.finish() {
            None => self.stop(raw_tool_call_id, true),
            Some(rest) => {
                if !rest.is_empty()
                    && let Some(stream) = call.stream.as_mut()
                {
                    stream.append(&rest);
                }
                self.stop(raw_tool_call_id, false);
            }
        }
    }

    /// Cancel a call and retract its draft.
    pub fn cancel(&mut self, raw_tool_call_id: &str) {
        if self.calls.contains_key(raw_tool_call_id) {
            self.stop(raw_tool_call_id, true);
            self.calls.remove(raw_tool_call_id);
        }
    }

    /// Dispose the session, closing and retracting all active drafts.
    pub fn dispose(&mut self) {
        let mut keys: Vec<String> = self.calls.keys().cloned().collect();
        keys.sort();
        for key in keys {
            self.stop(&key, true);
        }
        self.calls.clear();
    }

    fn stop(&mut self, raw_tool_call_id: &str, retract: bool) {
        let Some(call) = self.calls.get_mut(raw_tool_call_id) else { return };
        call.pending_flush = false;
        if let Some(stream) = call.stream.as_mut() {
            stream.close();
        }
        call.stopped = true;
        self.tracker.end(raw_tool_call_id);
        if retract && let Some(public_id) = &call.public_id {
            self.events.push(DraftSessionEvent::DraftEnd { tool_call_id: public_id.clone() });
        }
    }

    fn announce(&mut self, raw_tool_call_id: &str) {
        let Some(call) = self.calls.get(raw_tool_call_id) else { return };
        let (Some(stream), Some(public_id)) = (&call.stream, &call.public_id) else { return };
        self.events.push(DraftSessionEvent::Draft {
            tool_call_id: public_id.clone(),
            title: call.label.clone(),
            src: stream.src().to_owned(),
            layout: if call.wide { Some("wide".to_owned()) } else { None },
        });
    }

    fn apply(&mut self, raw_tool_call_id: &str) {
        let Some(call) = self.calls.get_mut(raw_tool_call_id) else { return };
        if call.stopped {
            return;
        }
        call.pending_flush = false;
        if call.public_id.is_none() {
            call.public_id = (self.public_tool_call_id)(raw_tool_call_id);
        }
        if call.public_id.is_none() {
            return;
        }
        for _ in 0..2 {
            let latest = match self.calls.get(raw_tool_call_id) {
                Some(c) => c.latest_args.clone(),
                None => return,
            };
            let action = self.tracker.update(raw_tool_call_id, &latest);
            match action {
                None => {
                    self.follow_layout(raw_tool_call_id);
                    return;
                }
                Some(DraftAction::Open { title, .. } | DraftAction::Restart { title, .. }) => {
                    let label = title.filter(|t| is_html_artifact_title(t));
                    let stream_title = label.as_deref().unwrap_or("Visualizing");
                    let new_stream = (self.open)(stream_title);
                    if let Some(c) = self.calls.get_mut(raw_tool_call_id) {
                        if let Some(old) = c.stream.as_mut() {
                            old.close();
                        }
                        c.check = GenerativeUiDraftCheck::new();
                        c.label = label;
                        c.stream = Some(new_stream);
                        c.wide = requests_wide(&c.latest_args);
                    }
                    self.announce(raw_tool_call_id);
                }
                Some(DraftAction::Append { chunk, .. }) => {
                    let checked = match self.calls.get_mut(raw_tool_call_id) {
                        Some(c) => c.check.append(&chunk),
                        None => return,
                    };
                    match checked {
                        None => {
                            self.stop(raw_tool_call_id, true);
                            return;
                        }
                        Some(safe) => {
                            if !safe.is_empty()
                                && let Some(c) = self.calls.get_mut(raw_tool_call_id)
                                && let Some(stream) = c.stream.as_mut()
                            {
                                stream.append(&safe);
                            }
                            self.follow_layout(raw_tool_call_id);
                            return;
                        }
                    }
                }
            }
        }
    }

    fn follow_layout(&mut self, raw_tool_call_id: &str) {
        let should_announce = if let Some(c) = self.calls.get_mut(raw_tool_call_id) {
            let wide = requests_wide(&c.latest_args);
            if c.stream.is_some() && wide != c.wide {
                c.wide = wide;
                true
            } else {
                false
            }
        } else {
            false
        };
        if should_announce {
            self.announce(raw_tool_call_id);
        }
    }
}

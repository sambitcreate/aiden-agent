//! port-of: main/services/aiden-ui-draft.test.ts

use std::collections::VecDeque;

use aiden_genui_core::ui_draft::{UiDraftEvent, UiDraftHost, UiDraftSession};
use aiden_json::json;

const MARKUP: &str = r#"<Visual title="Board"><Stat label="Total" value={3} /><Text>Hello</Text></Visual>"#;

struct FakeHost {
    events: Vec<UiDraftEvent>,
    timers: VecDeque<(u64, String)>,
    next_id: u64,
}

impl FakeHost {
    fn new() -> Self {
        Self { events: Vec::new(), timers: VecDeque::new(), next_id: 1 }
    }

    fn flush(&mut self, session: &mut UiDraftSession) {
        while let Some((_, raw_id)) = self.timers.pop_front() {
            session.flush_call(self, &raw_id);
        }
    }
}

impl UiDraftHost for FakeHost {
    fn public_tool_call_id(&self, raw_tool_call_id: &str) -> Option<String> {
        match raw_tool_call_id {
            "raw1" => Some("call-1".to_owned()),
            "raw2" => Some("call-2".to_owned()),
            _ => None,
        }
    }

    fn send(&mut self, event: UiDraftEvent) {
        self.events.push(event);
    }

    fn schedule(&mut self, raw_tool_call_id: String, _delay_ms: u64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.timers.push_back((id, raw_tool_call_id));
        id
    }

    fn cancel_scheduled(&mut self, handle: u64) {
        self.timers.retain(|(id, _)| *id != handle);
    }
}

/// ts: streaming markup becomes throttled, valid draft visuals at the call's row
#[test]
fn streaming_markup_becomes_throttled_valid_draft_visuals_at_the_calls_row() {
    let mut host = FakeHost::new();
    let mut session = UiDraftSession::new(true);
    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "markup": &MARKUP[..40] }));
    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "markup": &MARKUP[..70] }));
    assert_eq!(host.events.len(), 0);
    host.flush(&mut session);
    assert_eq!(host.events.len(), 1);
    let UiDraftEvent::UiDraft { tool_call_id, visual } = &host.events[0] else { panic!("expected ui_draft") };
    assert_eq!(tool_call_id, "call-1");
    assert_eq!(visual.title, "Board");

    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "layout": "wide", "markup": MARKUP }));
    host.flush(&mut session);
    let UiDraftEvent::UiDraft { visual: last, .. } = host.events.last().unwrap() else { panic!("expected ui_draft") };
    assert_eq!(last.layout.as_deref(), Some("wide"));
    assert!(last.fallback_text.contains("Hello"));
}

/// ts: unchanged markup is not re-sent, and other tools or unknown calls are ignored
#[test]
fn unchanged_markup_is_not_re_sent_and_other_tools_or_unknown_calls_are_ignored() {
    let mut host = FakeHost::new();
    let mut session = UiDraftSession::new(true);
    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "markup": MARKUP }));
    host.flush(&mut session);
    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "markup": MARKUP }));
    host.flush(&mut session);
    session.delta(&mut host, "raw1", "render_artifact", json!({ "title": "x", "html": "<p>" }));
    session.delta(&mut host, "unknown", "render_ui", json!({ "title": "x", "markup": MARKUP }));
    host.flush(&mut session);
    assert_eq!(host.events.len(), 1);
}

/// ts: end flushes the final draft; cancel and dispose retract it
#[test]
fn end_flushes_the_final_draft_cancel_and_dispose_retract_it() {
    let mut host = FakeHost::new();
    let mut session = UiDraftSession::new(true);
    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "markup": MARKUP }));
    session.end(&mut host, "raw1");
    assert_eq!(host.events.len(), 1);
    session.cancel(&mut host, "raw1");
    assert_eq!(
        host.events.last().unwrap().to_value(),
        json!({ "version": 1, "operation": "draft_end", "toolCallId": "call-1" })
    );
    session.delta(&mut host, "raw2", "render_ui", json!({ "title": "Other", "markup": MARKUP }));
    host.flush(&mut session);
    session.dispose(&mut host);
    assert_eq!(
        host.events.last().unwrap().to_value(),
        json!({ "version": 1, "operation": "draft_end", "toolCallId": "call-2" })
    );
    host.flush(&mut session);
}

/// ts: a disabled session never emits
#[test]
fn a_disabled_session_never_emits() {
    let mut host = FakeHost::new();
    let mut session = UiDraftSession::new(false);
    session.delta(&mut host, "raw1", "render_ui", json!({ "title": "Board", "markup": MARKUP }));
    host.flush(&mut session);
    session.end(&mut host, "raw1");
    session.dispose(&mut host);
    assert!(host.events.is_empty());
}

//! Rust-only: a scripted [`GenerationEvent`] sequence, projected the way a run journal projects
//! generation notifications (`projectRunContentNotification` in
//! `main/services/run-event-projection.ts`, plus the Remote stream's approval and questionnaire
//! cards in `aiden-remote-streams.ts`), produces exactly the event shapes the Aiden Remote
//! contract fixture (`protocol/aiden-remote/v1/fixtures/contract.json`) pins.
//!
//! `snapshot`, `heartbeat` and `server_interrupted` errors are host-owned (the journal, the SSE
//! writer and startup recovery), so they are not produced from generation events.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "contract checks fail loudly")]

use std::collections::HashMap;

use aiden_generation_core::contracts::{
    ApprovalPrompt, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner, GenerationOwnerKind,
    QuestionPrompt, StatusPhase, ToolPhase, last_assistant_message_id,
};
use aiden_generation_core::recaps::StepRecaps;
use aiden_generation_core::timeline::parse_generation_timeline_value;
use aiden_json::{JsString, Object, Value, json};

/// The host injects the composer crates' recap parsers; they are verified there.
struct HostRecaps;

impl StepRecaps for HostRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        Some(value.clone())
    }
    fn extraction(&self, value: &Value) -> Option<Value> {
        Some(value.clone())
    }
}

/// `RunProjectionState` plus the journal's context.
#[derive(Default)]
struct Journal {
    tool_counter: u32,
    active_tools: HashMap<String, Vec<String>>,
    cancel_requested: bool,
}

fn text_of(payload: &Value, key: &str) -> String {
    payload.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

impl Journal {
    /// One generation event as `(type, payload, terminal)`, or `None` when ignored.
    fn project(&mut self, event: &GenerationEvent, host_deadline: &str) -> Option<(&'static str, Value, bool)> {
        let channel = event.channel()?;
        let payload = event.notification_payload()?;
        let timeline_status = || {
            payload
                .get("timeline")
                .and_then(|timeline| parse_generation_timeline_value(timeline, None, None, &HostRecaps))
                .and_then(|timeline| timeline.get("status").and_then(Value::as_str).map(str::to_owned))
        };
        let cancelled = |journal: &Self| {
            (journal.cancel_requested
                || payload.get("cancelled") == Some(&Value::Bool(true))
                || timeline_status().as_deref() == Some("cancelled"))
            .then(|| {
                ("cancelled", json!({ "source": if journal.cancel_requested { "device" } else { "server" } }), true)
            })
        };
        Some(match channel {
            "chat:delta" => {
                let text = text_of(&payload, "delta");
                if text.is_empty() {
                    return None;
                }
                ("text_delta", json!({ "text": text }), false)
            }
            "chat:reasoning-delta" => {
                let text = text_of(&payload, "delta");
                if text.is_empty() {
                    return None;
                }
                ("reasoning_delta", json!({ "text": text }), false)
            }
            "chat:status" => ("status", json!({ "state": "running" }), false),
            "chat:tool" => {
                let name = text_of(&payload, "toolName");
                if text_of(&payload, "phase") == "call" {
                    self.tool_counter += 1;
                    let tool_id = format!("tool_{}", self.tool_counter);
                    self.active_tools.entry(name.clone()).or_default().push(tool_id.clone());
                    ("tool_started", json!({ "toolId": tool_id, "name": name }), false)
                } else {
                    let queue = self.active_tools.entry(name.clone()).or_default();
                    let tool_id = if queue.is_empty() { None } else { Some(queue.remove(0)) };
                    let tool_id = tool_id.unwrap_or_else(|| {
                        self.tool_counter += 1;
                        format!("tool_{}", self.tool_counter)
                    });
                    let status = if text_of(&payload, "phase") == "result" { "succeeded" } else { "failed" };
                    ("tool_finished", json!({ "toolId": tool_id, "status": status }), false)
                }
            }
            "chat:timeline" => {
                let timeline = parse_generation_timeline_value(payload.get("timeline")?, None, None, &HostRecaps)?;
                ("timeline", json!({ "timeline": timeline }), false)
            }
            "chat:approval" => (
                "approval_required",
                json!({ "approvalId": text_of(&payload, "approvalId"), "summary": text_of(&payload, "summary"), "expiresAt": host_deadline }),
                false,
            ),
            "chat:questionnaire" => (
                "question_required",
                json!({ "promptId": text_of(&payload, "promptId"), "questions": payload.get("questions")?.clone(), "expiresAt": host_deadline }),
                false,
            ),
            "chat:error" => cancelled(self).unwrap_or((
                "error",
                json!({ "code": "internal_error", "message": "The model provider could not complete this response." }),
                true,
            )),
            "chat:done" => match cancelled(self) {
                Some(projection) => projection,
                None => {
                    let message_id = payload
                        .get("chat")
                        .and_then(last_assistant_message_id)
                        .map_or_else(|| "assistant_turn".to_owned(), str::to_owned);
                    ("done", json!({ "messageId": message_id }), true)
                }
            },
            _ => return None,
        })
    }
}

fn contract_events() -> Vec<Value> {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json");
    let contract = aiden_json::parse(&text).unwrap();
    contract.get("events").and_then(Value::as_array).unwrap().clone()
}

fn event(stream_id: &str, body: GenerationEventBody) -> GenerationEvent {
    GenerationEvent {
        owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: "device-1".into() },
        stream_id: stream_id.into(),
        body,
    }
}

/// The envelope a journal appends.
fn envelope(fixture: &Value, kind: &str, payload: Value, terminal: bool) -> Value {
    let mut out = Object::new();
    for key in ["protocolVersion", "streamId", "sequence", "timestamp"] {
        out.insert(key, fixture.get(key).unwrap().clone());
    }
    out.insert("type", Value::from(kind));
    out.insert("terminal", Value::Bool(terminal));
    out.insert("payload", payload);
    Value::Object(out)
}

/// Raw tool ids never reach the wire; the journal mints its own, so only their pairing counts.
fn without_tool_id(mut value: Value) -> Value {
    if let Some(payload) =
        value.as_object_mut().and_then(|object| object.get_mut("payload")).and_then(Value::as_object_mut)
        && payload.contains_key("toolId")
    {
        payload.insert("toolId", Value::from("<tool>"));
    }
    value
}

#[test]
fn a_generation_event_sequence_projects_to_the_remote_contract_event_shapes() {
    let fixtures = contract_events();
    let stream = "stream_fixture_01";
    let main: Vec<&Value> =
        fixtures.iter().filter(|event| event.get("streamId").and_then(Value::as_str) == Some(stream)).collect();
    let deadline = |sequence: f64| {
        main.iter()
            .find(|event| event.get("sequence").and_then(Value::as_f64) == Some(sequence))
            .and_then(|event| event.get("payload")?.get("expiresAt")?.as_str())
            .unwrap()
            .to_owned()
    };
    let fixture_timeline = main[5].get("payload").and_then(|payload| payload.get("timeline")).unwrap().clone();
    let fixture_questions = main[8].get("payload").and_then(|payload| payload.get("questions")).unwrap().clone();
    let chat = json!({ "messages": [
        { "id": "message_fixture_user_02", "role": "user" },
        { "id": "message_fixture_assistant_02", "role": "assistant" }
    ]});

    let script: Vec<(f64, GenerationEventBody)> = vec![
        (2.0, GenerationEventBody::Status { phase: StatusPhase::ModelReady, fields: Object::new() }),
        (3.0, GenerationEventBody::ReasoningDelta { delta: JsString::from("Checking invariants.") }),
        (4.0, GenerationEventBody::Delta { delta: JsString::from("The protocol "), reset: false }),
        (5.0, GenerationEventBody::Tool { phase: ToolPhase::Call, tool_name: "read".into() }),
        (6.0, GenerationEventBody::Timeline { timeline: fixture_timeline }),
        (7.0, GenerationEventBody::Tool { phase: ToolPhase::Result, tool_name: "read".into() }),
        (
            8.0,
            GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: "approval_fixture_01".into(),
                tool_call_id: "call-private".into(),
                tool_name: "write_file".into(),
                summary: JsString::from("Allow a write operation?"),
                details: None,
                preview: Some(json!({ "private": "diff never crosses" })),
                reading: None,
                scopes: None,
                auto_would_judge: false,
            }),
        ),
        (
            9.0,
            GenerationEventBody::Question(QuestionPrompt {
                prompt_id: "q-fixture-01".into(),
                tool_call_id: "call-question".into(),
                questions: fixture_questions,
                expires_at: Some(deadline(9.0)),
            }),
        ),
        (11.0, GenerationEventBody::Done(GenerationEnd { chat: Some(chat), ..GenerationEnd::default() })),
    ];

    let mut journal = Journal::default();
    let mut started_tool = None;
    for (sequence, body) in script {
        let fixture =
            main.iter().find(|event| event.get("sequence").and_then(Value::as_f64) == Some(sequence)).unwrap();
        let generation_event = event(stream, body);
        let host_deadline =
            fixture.get("payload").and_then(|payload| payload.get("expiresAt")).and_then(Value::as_str).unwrap_or("");
        let (kind, payload, terminal) = journal.project(&generation_event, host_deadline).unwrap();
        assert_eq!(terminal, generation_event.is_terminal(), "{kind}");
        let produced = envelope(fixture, kind, payload, terminal);
        match kind {
            "tool_started" => started_tool = produced.get("payload").and_then(|payload| payload.get("toolId")).cloned(),
            "tool_finished" => {
                assert_eq!(produced.get("payload").and_then(|payload| payload.get("toolId")), started_tool.as_ref())
            }
            _ => {}
        }
        assert_eq!(
            aiden_json::to_string(&without_tool_id(produced)),
            aiden_json::to_string(&without_tool_id((*fixture).clone())),
            "sequence {sequence}"
        );
    }

    // A Stop the device asked for ends the stream as `cancelled`, whatever the final event.
    let cancelled_fixture =
        fixtures.iter().find(|event| event.get("type").and_then(Value::as_str) == Some("cancelled")).unwrap();
    let mut journal = Journal { cancel_requested: true, ..Journal::default() };
    let end = GenerationEnd { cancelled: true, ..GenerationEnd::default() };
    let (kind, payload, terminal) =
        journal.project(&event("stream_fixture_cancelled", GenerationEventBody::Done(end)), "").unwrap();
    assert_eq!(
        aiden_json::to_string(&envelope(cancelled_fixture, kind, payload, terminal)),
        aiden_json::to_string(cancelled_fixture)
    );

    // A provider failure is a terminal `error` with the fixture's shape; its text never carries
    // the provider's raw message.
    let error_fixture =
        fixtures.iter().find(|event| event.get("type").and_then(Value::as_str) == Some("error")).unwrap();
    let failure = GenerationEventBody::Error { message: "PRIVATE provider body".into(), end: GenerationEnd::default() };
    let (kind, payload, terminal) = Journal::default().project(&event("stream_fixture_error", failure), "").unwrap();
    assert_eq!((kind, terminal), ("error", true));
    let keys = |value: &Value| value.as_object().unwrap().keys().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(keys(&payload), keys(error_fixture.get("payload").unwrap()));
    assert!(!aiden_json::to_string(&payload).contains("PRIVATE"));

    // Withdrawals and empty deltas never reach the wire.
    let withdrawn = event(stream, GenerationEventBody::QuestionWithdrawn { prompt_id: "q-fixture-01".into() });
    assert_eq!(Journal::default().project(&withdrawn, ""), None);
    let empty = event(stream, GenerationEventBody::Delta { delta: JsString::from(""), reset: false });
    assert_eq!(Journal::default().project(&empty, ""), None);
}

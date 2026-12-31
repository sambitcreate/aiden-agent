//! main/services/aiden-utility-tools.test.ts, terminal-panel-tool.test.ts and
//! voice-control-tool.test.ts.
//!
//! port-of: main/services/aiden-utility-tools.test.ts

use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::app_tools::app_window::{WindowPort, aiden_window_tool};
use aiden_chat_orchestration::app_tools::studio::{StudioPort, create_images_studio_tool};
use aiden_chat_orchestration::app_tools::terminal_panel::{
    TerminalOutput, TerminalPanelPort, TerminalSession, terminal_panel_tool,
};
use aiden_chat_orchestration::app_tools::usage::{UsagePort, aiden_usage_tool};
use aiden_chat_orchestration::app_tools::voice::{DictationEntry, VoiceLimits, VoicePort, aiden_voice_tool};
use aiden_json::{Value, json};
use aiden_tools::seam::ReplayPolicy;

use super::{answer, at, call, is_outside, refused};
use aiden_approvals::coordinator::AbortSignal;

/// What a fake port was asked to do.
#[derive(Default)]
struct Seen(Mutex<Vec<String>>);

impl Seen {
    fn note(&self, what: impl Into<String>) {
        self.0.lock().unwrap().push(what.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl UsagePort for Seen {
    fn summary(&self, range: &str) -> Result<Value, String> {
        self.note(range);
        Ok(json!({ "totalTokens": 4200 }))
    }

    fn spending(&self) -> Result<Value, String> {
        Ok(json!({ "chat": { "spentUsd": 0.12 } }))
    }
}

/// ts: aiden_usage reads summary and spending cleanly
/// port: "aiden_usage reads summary and spending cleanly"
#[test]
fn usage_reads_the_range_asked_for_and_the_spending() {
    let seen = Arc::new(Seen::default());
    let tool = aiden_usage_tool(seen.clone());
    let read = answer(&tool, json!({ "range": "7d" }));
    assert_eq!(
        read,
        json!({ "range": "7d", "usage": { "totalTokens": 4200 }, "spending": { "chat": { "spentUsd": 0.12 } } })
    );
    answer(&tool, json!({}));
    assert_eq!(seen.take(), ["7d", "today"]);
    refused(&tool, json!({ "range": "1y" }), "today, 7d, 30d, or all");
    assert_eq!(tool.replay, Some(ReplayPolicy::Safe), "reading again changes nothing");
}

#[derive(Default)]
struct FakeWindow {
    seen: Seen,
    off: bool,
}

impl WindowPort for FakeWindow {
    fn check_change_allowed(&self) -> Result<(), String> {
        if self.off { Err("App control is turned off in Settings.".to_owned()) } else { Ok(()) }
    }
    fn state(&self) -> Result<Value, String> {
        Ok(json!({ "maximized": false, "fullScreen": false, "minimized": false }))
    }
    fn minimize(&self) -> Result<bool, String> {
        self.seen.note("minimize");
        Ok(true)
    }
    fn maximize(&self) -> Result<Value, String> {
        self.seen.note("maximize");
        self.state()
    }
    fn restore(&self) -> Result<Value, String> {
        self.seen.note("restore");
        self.state()
    }
    fn open_quick_chat(&self) -> Result<bool, String> {
        self.seen.note("quick_chat");
        Ok(true)
    }
    fn bot_bubbles(&self) -> Result<Value, String> {
        Ok(json!({ "bubbles": [] }))
    }
    fn toggle_bot_bubble(&self, bot_id: &str, open: bool) -> Result<Value, String> {
        self.seen.note(format!("bubble:{bot_id}:{open}"));
        self.bot_bubbles()
    }
}

/// ts: aiden_window performs non-destructive chrome, quick-chat, and bot-bubble actions
/// port: "aiden_window performs non-destructive chrome, quick-chat, and bot-bubble actions"
#[test]
fn the_window_tool_acts_only_where_controls_in_chat_allow_it() {
    let port = Arc::new(FakeWindow::default());
    let tool = aiden_window_tool(port.clone());
    assert_eq!(answer(&tool, json!({ "action": "minimize" })), json!({ "minimized": true }));
    assert_eq!(answer(&tool, json!({ "action": "open_quick_chat" })), json!({ "opened": true }));
    answer(&tool, json!({ "action": "toggle_bot_bubble", "botId": "bot-1", "open": true }));
    assert_eq!(port.seen.take(), ["minimize", "quick_chat", "bubble:bot-1:true"]);
    refused(&tool, json!({ "action": "toggle_bot_bubble" }), "botId");
    refused(&tool, json!({ "action": "toggle_bot_bubble", "botId": "bot-1" }), "Provide open");
    refused(&tool, json!({ "action": "quit" }), "Unsupported aiden_window action.");

    let off = Arc::new(FakeWindow { off: true, ..FakeWindow::default() });
    let tool = aiden_window_tool(off.clone());
    answer(&tool, json!({ "action": "get_state" }));
    answer(&tool, json!({ "action": "list_bot_bubbles" }));
    for ask in [
        json!({ "action": "minimize" }),
        json!({ "action": "maximize" }),
        json!({ "action": "restore" }),
        json!({ "action": "open_quick_chat" }),
        json!({ "action": "toggle_bot_bubble", "botId": "b1", "open": true }),
    ] {
        refused(&tool, ask, "App control is turned off");
    }
    assert_eq!(off.seen.take(), Vec::<String>::new());
}

impl StudioPort for Seen {
    fn workflows(&self) -> Result<Value, String> {
        Ok(json!([{ "id": "wf-1", "title": "Hero" }]))
    }
    fn workflow(&self, workflow_id: &str) -> Result<Value, String> {
        Ok(json!({ "id": workflow_id, "nodes": [] }))
    }
    fn runs(&self, workflow_id: Option<&str>) -> Result<Value, String> {
        self.note(format!("runs:{}", workflow_id.unwrap_or("all")));
        Ok(json!([]))
    }
    fn run(&self, workflow_id: &str, call_id: &str, _signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.note(format!("run:{workflow_id}:{call_id}"));
        Ok(json!({ "runId": "run-9" }))
    }
}

/// ts: create_images_studio marks run_workflow as explicit-only and runs workflows via port
/// port: "create_images_studio marks run_workflow as explicit-only and runs workflows via port"
#[test]
fn the_studio_tool_runs_a_workflow_for_the_call_that_was_approved() {
    let seen = Arc::new(Seen::default());
    let tool = create_images_studio_tool(seen.clone());
    let ran = answer(&tool, json!({ "action": "run_workflow", "workflowId": "wf-1" }));
    assert_eq!(ran, json!({ "run": { "runId": "run-9" } }));
    answer(&tool, json!({ "action": "list_runs" }));
    answer(&tool, json!({ "action": "list_runs", "workflowId": "wf-1" }));
    assert_eq!(seen.take(), ["run:wf-1:call-1", "runs:all", "runs:wf-1"]);
    refused(&tool, json!({ "action": "run_workflow" }), "Provide workflowId to run a workflow.");
    refused(&tool, json!({ "action": "get_workflow" }), "Provide workflowId to inspect a workflow.");
}

impl TerminalPanelPort for Seen {
    fn list(&self) -> Result<Vec<TerminalSession>, String> {
        Ok(vec![session("term-1", Some("npm"))])
    }
    fn open(&self) -> Result<TerminalSession, String> {
        Ok(session("term-2", None))
    }
    fn read(&self, session_id: &str, max_chars: usize) -> Result<TerminalOutput, String> {
        self.note(format!("read:{session_id}:{max_chars}"));
        Ok(TerminalOutput { text: "a".repeat(max_chars), sequence: 7, truncated: true })
    }
    fn send(&self, session_id: &str, input: &str) -> Result<(), String> {
        self.note(format!("send:{session_id}:{input}"));
        Ok(())
    }
    fn close(&self, session_id: &str) -> Result<(), String> {
        self.note(format!("close:{session_id}"));
        Ok(())
    }
}

fn session(id: &str, foreground: Option<&str>) -> TerminalSession {
    TerminalSession {
        id: id.to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/repo".to_owned(),
        resolved_shell: "/bin/zsh".to_owned(),
        foreground_command: foreground.map(str::to_owned),
    }
}

/// port: "terminal_panel lists, opens, reads truncated output, sends input, and closes sessions"
#[test]
fn the_terminal_tool_never_guesses_which_session_to_type_into_or_close() {
    let seen = Arc::new(Seen::default());
    let tool = terminal_panel_tool(seen.clone());
    assert_eq!(
        answer(&tool, json!({ "action": "list" })),
        json!({ "sessions": [{
            "id": "term-1", "workspaceId": "ws-1", "cwd": "/repo", "resolvedShell": "/bin/zsh", "foregroundCommand": "npm",
        }] })
    );
    let opened = answer(&tool, json!({ "action": "open" }));
    assert_eq!(at(at(&opened, "session"), "foregroundCommand"), &Value::Null);

    let read = call(&tool, json!({ "action": "read", "maxChars": 256 })).unwrap();
    assert!(is_outside(&read), "a program printed it");
    let read = aiden_json::parse(read.first_text().unwrap()).unwrap();
    assert_eq!((at(&read, "truncated"), at(&read, "sessionId")), (&Value::Bool(true), &json!("term-1")));
    assert_eq!(at(&read, "output").as_str().map(str::len), Some(256));
    answer(&tool, json!({ "action": "read", "sessionId": "term-1" }));
    assert_eq!(seen.take(), ["read:term-1:256", "read:term-1:8000"]);

    refused(&tool, json!({ "action": "send", "input": "ls\n" }), "sessionId");
    refused(&tool, json!({ "action": "close" }), "sessionId");
    refused(&tool, json!({ "action": "send", "sessionId": "term-1", "input": "" }), "non-empty");
    assert_eq!(seen.take(), Vec::<String>::new());
    let sent = answer(&tool, json!({ "action": "send", "sessionId": "term-1", "input": "ls é\n" }));
    assert_eq!(sent, json!({ "sent": true, "sessionId": "term-1", "bytes": 6 }));
    answer(&tool, json!({ "action": "close", "sessionId": "term-1" }));
    assert_eq!(seen.take(), ["send:term-1:ls é\n", "close:term-1"]);
}

#[derive(Default)]
struct FakeVoice {
    seen: Seen,
    past: Vec<DictationEntry>,
}

impl VoicePort for FakeVoice {
    fn check_change_allowed(&self) -> Result<(), String> {
        self.seen.note("allowed?");
        Ok(())
    }
    fn check_enabled(&self) -> Result<(), String> {
        self.seen.note("enabled?");
        Ok(())
    }
    fn status(&self) -> Result<Value, String> {
        Ok(json!({ "tts": { "enabled": true }, "dictation": { "enabled": true } }))
    }
    fn speak_latest(&self, message_id: Option<&str>) -> Result<Value, String> {
        self.seen.note(format!("speak:{}", message_id.unwrap_or("latest")));
        Ok(json!({ "queued": true }))
    }
    fn preview_voice(&self) -> Result<Value, String> {
        self.seen.note("preview");
        Ok(json!({ "triggered": true }))
    }
    fn stop_speaking(&self) -> Result<Value, String> {
        self.seen.note("stop");
        Ok(json!({ "stopped": true }))
    }
    fn update_tts(&self, patch: &Value) -> Result<Value, String> {
        self.seen.note(aiden_json::to_string(patch));
        Ok(json!({ "updated": true }))
    }
    fn update_dictation(&self, patch: &Value) -> Result<Value, String> {
        self.seen.note(aiden_json::to_string(patch));
        Ok(json!({ "updated": true }))
    }
    fn search_dictation(&self, query: Option<&str>, limit: usize) -> Result<Vec<DictationEntry>, String> {
        self.seen.note(format!("search:{}:{limit}", query.unwrap_or("-")));
        Ok(self.past.clone())
    }
}

const LIMITS: VoiceLimits =
    VoiceLimits { models: &["gemini-3.8-flash-tts"], delivery_note_max: 240, dictation_history: true };

/// port: "aiden_voice controls TTS/dictation safely, refuses silent opt-in, and taints dictation history"
#[test]
fn the_voice_tool_never_turns_the_cloud_or_the_microphone_on() {
    let port = Arc::new(FakeVoice {
        past: vec![DictationEntry {
            id: "d1".to_owned(),
            created_at: 1000,
            text: "Remind me to ship Wave 6 today".to_owned(),
            provider: "local".to_owned(),
            duration_seconds: 4.0,
            starred: false,
        }],
        ..FakeVoice::default()
    });
    let tool = aiden_voice_tool(LIMITS, port.clone());
    let tts = |fields: Value| {
        let mut ask = fields;
        ask.as_object_mut().unwrap().insert("action", "set_tts_prefs".into());
        ask
    };
    refused(&tool, tts(json!({ "enabled": true })), "explicit user confirmation");
    for name in ["dictationEnabled", "aidenLiveEnabled"] {
        let mut ask = json!({ "action": "set_dictation_prefs" });
        ask.as_object_mut().unwrap().insert(name, true.into());
        refused(&tool, ask, "Settings → Voice & Speech → Voice");
    }
    refused(&tool, tts(json!({ "model": "bad-model" })), "Unknown TTS model");
    refused(&tool, tts(json!({})), "at least one TTS preference");
    refused(&tool, json!({ "action": "set_dictation_prefs" }), "at least one dictation preference");
    assert_eq!(port.seen.take(), Vec::<String>::new(), "nothing was even asked for");

    answer(&tool, tts(json!({ "voiceId": "Kore", "deliveryPreset": "calm" })));
    answer(&tool, tts(json!({ "voiceId": null, "enabled": false })));
    answer(&tool, json!({ "action": "set_dictation_prefs", "dictationCleanup": false }));
    assert_eq!(
        port.seen.take(),
        [
            "allowed?",
            r#"{"voiceId":"Kore","deliveryPreset":"calm"}"#,
            "allowed?",
            r#"{"enabled":false,"voiceId":null}"#,
            "allowed?",
            r#"{"dictationCleanup":false}"#,
        ]
    );
    answer(&tool, json!({ "action": "stop_speaking" }));
    assert_eq!(port.seen.take(), ["stop"], "silence needs no permission");

    let ask = json!({ "action": "search_dictation_history", "query": " Wave 6 ", "limit": 5 });
    let found = call(&tool, ask).unwrap();
    assert!(is_outside(&found));
    let found = aiden_json::parse(found.first_text().unwrap()).unwrap();
    assert_eq!(at(&found, "count"), &json!(1));
    assert_eq!(port.seen.take(), ["enabled?", "search:Wave 6:5"]);

    let blocked = aiden_voice_tool(VoiceLimits { dictation_history: false, ..LIMITS }, port.clone());
    refused(&blocked, json!({ "action": "search_dictation_history" }), "no-access chat");
    assert_eq!(port.seen.take(), Vec::<String>::new());
}

/// rust-only: the limits of `search_dictation_history` in voice-control-tool.ts.
#[test]
fn a_dictation_search_answers_with_bounded_snippets() {
    let long = DictationEntry { id: "d".to_owned(), text: "é".repeat(1000), ..DictationEntry::default() };
    let port = Arc::new(FakeVoice { past: vec![long; 40], ..FakeVoice::default() });
    let tool = aiden_voice_tool(LIMITS, port);
    let found = answer(&tool, json!({ "action": "search_dictation_history", "limit": 20 }));
    let entries = at(&found, "entries").as_array().unwrap();
    assert_eq!(entries.len(), 20);
    assert!(entries.iter().all(|entry| at(entry, "text").as_str().unwrap().chars().count() == 240));
    let found = answer(&tool, json!({ "action": "search_dictation_history" }));
    assert_eq!(at(&found, "count"), &json!(10));
}

//! rust-only: what `run_command` reports while it runs, as of main #1157 (`coding-tools.test.ts`).
//! `coding_tools.rs` holds the other cases; masking is the hub's (`aiden-generation-core`), so
//! the case about it is in the desktop's `turns/command_output.rs`, where the tool and the hub meet.
//!
//! port-of: main/services/coding-tools.test.ts

use std::sync::{Arc, Mutex};

use aiden_core::SystemClock;
use aiden_json::json;
use aiden_tools::bounded_shell::ShellOutputStream;
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use aiden_tools::seam::ToolCall;

/// ts: run_command streams stdout/stderr chunks via onUpdate before exit
#[test]
fn run_command_reports_both_streams_under_its_call_id() {
    let dir = tempfile::tempdir().unwrap();
    let seen: Arc<Mutex<Vec<(String, ShellOutputStream, String)>>> = Arc::default();
    let mut options =
        CodingToolsOptions::new(vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())], Arc::new(SystemClock::new()));
    options.on_command_output = Some(Arc::new({
        let seen = Arc::clone(&seen);
        move |id, stream, text| seen.lock().unwrap().push((id.to_owned(), stream, text.to_owned()))
    }));
    let tools = build_coding_tools(dir.path(), options);
    let tool = tools.iter().find(|tool| tool.name == "run_command").unwrap();
    let command = json!({ "command": "echo hello-out; echo hello-err >&2", "description": "Prints two words" });
    let result = tool.call(&ToolCall::new("call-stream-1", command), None).unwrap();

    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|(id, ..)| id == "call-stream-1"));
    let of = |stream| -> String {
        seen.iter().filter(|(_, from, _)| *from == stream).map(|(.., text)| text.as_str()).collect()
    };
    assert_eq!(of(ShellOutputStream::Stdout), "hello-out\n");
    assert_eq!(of(ShellOutputStream::Stderr), "hello-err\n");
    let text = result.first_text().unwrap();
    assert!(text.contains("hello-out") && text.contains("hello-err"), "{text}");
}

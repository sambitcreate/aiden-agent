//! `createDurableToolOutputs` over the host `ToolSpec` catalog: `run_command` retains an oversized
//! result through its sink, its preview stays bounded and names a handle, and the generation's
//! `read_tool_output` reads that handle back only while the authority is unchanged.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on unexpected results")]

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_core::{RandomIds, SystemClock};
use aiden_json::json;
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use aiden_tools::seam::{ReplayPolicy, ToolCall, ToolSpec};
use aiden_tools::tool_output_context::{DurableToolOutputsOptions, READ_TOOL_OUTPUT, ToolOutputRetention};
use aiden_tools::tool_output_store::{ToolOutputError, ToolOutputStore, tool_output_scope_str};

const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

fn retention(store: Arc<ToolOutputStore>, revoked: Arc<AtomicBool>) -> ToolOutputRetention {
    ToolOutputRetention::new(DurableToolOutputsOptions {
        tools: Vec::new(),
        store,
        chat_id: "chat-a".to_owned(),
        scope: tool_output_scope_str("workspace-a"),
        assert_current: Arc::new(move || {
            if revoked.load(Ordering::SeqCst) {
                return Err(ToolOutputError::Message("Tool output access changed."));
            }
            Ok(())
        }),
        is_current: Arc::new(|| true),
    })
}

fn handle_of(preview: &str) -> String {
    let start = preview.find("handle=").expect("preview names a handle") + "handle=".len();
    preview[start..start + 36].to_owned()
}

#[test]
fn run_command_retains_an_oversized_result_and_read_tool_output_reads_it_back() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = fs::canonicalize(temp.path()).unwrap().join("ws");
    fs::create_dir_all(&workspace).unwrap();
    let data = temp.path().join("data");
    let root = data.clone();
    let store = Arc::new(ToolOutputStore::new(
        Arc::new(move || root.clone()),
        Arc::new(|| 1_000_000),
        None,
        Arc::new(RandomIds),
    ));
    let revoked = Arc::new(AtomicBool::new(false));
    let retention = retention(store.clone(), revoked.clone());
    let mut options = CodingToolsOptions::new(vec![("PATH".to_owned(), PATH.to_owned())], Arc::new(SystemClock::new()));
    options.output_sink = Some(retention.sink("run_command"));
    let tools = build_coding_tools(&workspace, options);
    retention.allow_tools(tools.iter().map(|tool| tool.name.as_str()));
    let run = tools.iter().find(|tool| tool.name == "run_command").unwrap();

    // 60,000 'x' characters: well past the 20,000-character run_command cap.
    let result = run
        .call(
            &ToolCall::new(
                "call-1",
                json!({ "command": "head -c 60000 /dev/zero | tr '\\0' x", "description": "Print a long line." }),
            ),
            None,
        )
        .unwrap();
    let preview = result.first_text().unwrap().to_owned();
    assert!(preview.encode_utf16().count() <= 20_000, "the preview stays within the run_command cap");
    assert!(preview.contains("[Output truncated: "));
    assert!(preview.contains(
        "; offsets are UTF-16 characters. Retained 60000 of 60000 characters, for up to 7 days subject to storage limits.]"
    ));
    let handle = handle_of(&preview);

    // The full text is in the private spill file, bound to this chat and tool.
    let spills = data.join("tool-output-spills.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(fs::metadata(&spills).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let rows = store.rows().unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("tool").and_then(|v| v.as_str()), Some("run_command"));
    assert_eq!(rows[0].get("text").and_then(|v| v.as_str()).map(str::len), Some(60_000));

    let reader: ToolSpec = retention.read_tool_output_spec();
    assert_eq!(reader.name, READ_TOOL_OUTPUT);
    assert_eq!(reader.replay, Some(ReplayPolicy::Safe));
    let window = reader
        .call(&ToolCall::new("call-2", json!({ "handle": handle, "offset": 59_990, "length": 100 })), None)
        .unwrap();
    assert_eq!(window.first_text(), Some("Retained output characters 59990–60000 of 60000:\nxxxxxxxxxx"));

    // A handle never crosses chats, and changed authority refuses the read.
    let other_chat = ToolOutputRetention::new(DurableToolOutputsOptions {
        tools: Vec::new(),
        store: store.clone(),
        chat_id: "chat-b".to_owned(),
        scope: tool_output_scope_str("workspace-a"),
        assert_current: Arc::new(|| Ok(())),
        is_current: Arc::new(|| true),
    });
    other_chat.allow_tools(["run_command"]);
    let refused = other_chat
        .read_tool_output_spec()
        .call(&ToolCall::new("call-3", json!({ "handle": handle })), None)
        .unwrap_err();
    assert_eq!(refused.message, "This output is unavailable or its access has changed.");
    revoked.store(true, Ordering::SeqCst);
    let refused = reader.call(&ToolCall::new("call-4", json!({ "handle": handle })), None).unwrap_err();
    assert_eq!(refused.message, "Tool output access changed.");
}

#[test]
fn a_failed_save_keeps_the_bounded_preview_without_a_handle() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = fs::canonicalize(temp.path()).unwrap();
    let root = temp.path().join("data");
    let store =
        Arc::new(ToolOutputStore::new(Arc::new(move || root.clone()), Arc::new(|| 1), None, Arc::new(RandomIds)));
    // Authority already revoked: the sink refuses, and the command still succeeds.
    let retention = retention(store.clone(), Arc::new(AtomicBool::new(true)));
    let mut options = CodingToolsOptions::new(vec![("PATH".to_owned(), PATH.to_owned())], Arc::new(SystemClock::new()));
    options.output_sink = Some(retention.sink("run_command"));
    let tools = build_coding_tools(&workspace, options);
    let run = tools.iter().find(|tool| tool.name == "run_command").unwrap();
    let result = run
        .call(
            &ToolCall::new(
                "call-1",
                json!({ "command": "head -c 40000 /dev/zero | tr '\\0' y", "description": "Print a long line." }),
            ),
            None,
        )
        .unwrap();
    let preview = result.first_text().unwrap();
    assert!(preview.contains("characters omitted from the middle; no retained output available.]"));
    assert!(!preview.contains("handle="));
    assert!(store.rows().unwrap().as_array().is_none_or(Vec::is_empty));
}

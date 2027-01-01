//! A name that hangs in the file system while a tool of `aiden serve` looks it up.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::EnvSnapshot;
use aiden_server::daemon_turns::{cli_workspace_coding_tools, cli_workspace_coding_tools_with_precheck};
use aiden_tools::seam::{ToolCall as SpecToolCall, ToolError, ToolResult, ToolSpec};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::support::temp_dir;

/// The reading tools of `folder`. Every look-up of a name tells `entered` and waits for `held`.
pub fn tools_that_look_up(folder: &Path, entered: &Arc<Notify>, held: &Arc<Barrier>) -> Vec<ToolSpec> {
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let (entered, held) = (Arc::clone(entered), Arc::clone(held));
    let look_up = Arc::new(move |_: &Path, _: Option<&AbortSignal>| {
        entered.notify_one();
        held.wait();
        Ok(())
    });
    cli_workspace_coding_tools_with_precheck(folder, None, true, &env, Some(look_up)).unwrap()
}

async fn call_tool(
    tools: &[ToolSpec],
    name: &str,
    params: &Value,
    stop: &AbortSignal,
) -> Result<ToolResult, ToolError> {
    let tool = tools.iter().find(|tool| tool.name == name).unwrap().clone();
    let call = SpecToolCall::new("call", aiden_json::parse(&params.to_string()).unwrap());
    let stop = stop.clone();
    tokio::task::spawn_blocking(move || tool.call(&call, Some(&stop))).await.unwrap()
}

/// Calls the tool, and stops it once its look-up hangs.
pub async fn stop_when_it_hangs(
    tools: &[ToolSpec],
    name: &str,
    params: &Value,
    entered: &Notify,
) -> Result<ToolResult, ToolError> {
    let stop = AbortSignal::new();
    let stopped = async {
        entered.notified().await;
        stop.abort();
    };
    tokio::join!(call_tool(tools, name, params, &stop), stopped).0
}

/// rust-only: a name that hangs in the file system keeps back the reads of its own owner until it answers,
/// and nobody else's (`ownerKey`, main/services/foreground-read-scope.ts:49-64)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_look_up_that_hangs_fences_only_its_owner() {
    let tmp = temp_dir();
    let folders = ["stuck", "other"].map(|name| tmp.path().join(name));
    for folder in &folders {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("note.txt"), "Visible note").unwrap();
    }
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let [plain, other] =
        [&folders[0], &folders[1]].map(|folder| cli_workspace_coding_tools(folder, None, true, &env).unwrap());
    let (entered, held) = (Arc::new(Notify::new()), Arc::new(Barrier::new(2)));
    let hanging = tools_that_look_up(&folders[0], &entered, &held);
    let (note, going) = (json!({ "path": "note.txt" }), AbortSignal::new());
    assert!(stop_when_it_hangs(&hanging, "read_file", &note, &entered).await.unwrap_err().aborted);

    let refused = call_tool(&plain, "read_file", &note, &going).await.unwrap_err();
    assert!(refused.message.contains("still stalled"), "{}", refused.message);
    let read = call_tool(&other, "read_file", &note, &going).await.unwrap();
    assert!(format!("{read:?}").contains("Visible note"), "{read:?}");
    held.wait();
    let read = async {
        while call_tool(&plain, "read_file", &note, &going).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read).await.expect("the folder is read again");
}

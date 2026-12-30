//! port-of: packages/cli/tests/daemon-turns.test.mjs
//!
//! What a workspace chat is offered: four coding tools with Full access and all seven with Ask, and
//! the rest once the model loads it (main's #1246). Titles after "v0.75:" are those of
//! `packages/cli/tests/daemon-turns.test.mjs` there; the file on this branch is older.

use aiden_json::{Value, json};
use aiden_server::daemon_turns::{
    DaemonApprovalDecision, WorkspaceAccess, cli_workspace_coding_tools, workspace_command,
};

use super::bot_fixtures::{admitting, brief_bot, plain_tool};
use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, call_tool, call_tools, large_prompt_reply, reply,
    tool_result_seen,
};

const FOUR: [&str; 4] = ["read_file", "edit_file", "write_file", "run_command"];

async fn with_access(access: WorkspaceAccess) -> DaemonFixture {
    DaemonFixture::new(FixtureOptions { access: Some(access), ..FixtureOptions::default() }).await
}

/// Runs turn number `turn` of `chat` against `steps` and returns how many approvals it asked for.
async fn run(f: &DaemonFixture, chat: &str, turn: u32, steps: Vec<StepFn>) -> usize {
    for step in steps {
        f.server.push_step(step);
    }
    let options =
        BeginTurnOpts { stream_id: Some(format!("{chat}-{turn}")), create: turn == 1, ..BeginTurnOpts::default() };
    let started = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, options).await.unwrap();
    f.daemon.wait_for_chat_idle(chat).await;
    started.owner.of("chat:approval").len()
}

fn functions(request: &Value) -> Vec<Value> {
    let tools = request.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
    tools.iter().map(|tool| tool.get("function").unwrap().clone()).collect()
}

fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn names(request: &Value) -> Vec<String> {
    functions(request).iter().map(|tool| text(tool, "name").to_owned()).collect()
}

fn function(request: &Value, name: &str) -> Value {
    functions(request).into_iter().find(|tool| text(tool, "name") == name).unwrap_or_else(|| panic!("{name}"))
}

/// Whether `run_command` asks the model to describe each command.
fn asks_for_a_description(request: &Value) -> bool {
    let run = function(request, "run_command");
    run.get("parameters").unwrap().get("properties").unwrap().get("description").is_some()
}

fn messages(request: &Value, role: &str) -> Vec<String> {
    let all = request.get("messages").and_then(Value::as_array).unwrap();
    all.iter()
        .filter(|message| text(message, "role") == role)
        .map(|message| text(message, "content").to_owned())
        .collect()
}

fn system_prompt(request: &Value) -> String {
    messages(request, "system").remove(0)
}

/// v0.75: daemon chats send a lean Turn-1 prompt, defer optional tools behind load_tools, and allow 12 concurrent reads
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_chats_send_a_lean_prompt_and_load_optional_tools_when_asked() {
    let f = with_access(WorkspaceAccess::Full).await;
    for index in 0..12 {
        std::fs::write(f.dir.join(format!("item-{index}.txt")), format!("payload-{index}")).unwrap();
    }
    let reads = (0..12).map(|index| ("read_file".to_owned(), json!({ "path": format!("item-{index}.txt") }))).collect();
    let steps = vec![
        call_tool("load_tools", json!({ "names": ["todo", "advisor"] })),
        call_tools(reads),
        reply("All 12 read."),
    ];
    run(&f, "p0-lean", 1, steps).await;
    let requests = f.server.request_bodies();
    assert_eq!(requests.len(), 3);

    let prompt = system_prompt(&requests[0]);
    assert!(!prompt.contains("(none)") && !prompt.contains("<docs>"), "{prompt}");
    assert!(prompt.contains("- read_file:") && prompt.contains("- run_command:"), "{prompt}");
    assert_eq!(prompt.matches("<model>").count(), 1, "{prompt}");
    let at = |mark: &str| prompt.find(mark).unwrap_or_else(|| panic!("{mark} is not in {prompt}"));
    assert!(prompt[at("<model>")..at("</model>")].contains("test"), "{prompt}");
    assert!(at("</rules>") < at("<model>") && at("</model>") < at("<cwd>"), "{prompt}");

    assert_eq!(names(&requests[0]), [&FOUR[..], &["load_tools"]].concat());
    assert!(!asks_for_a_description(&requests[0]));
    // What it can load is named, with what is still to be learned about it.
    let load = function(&requests[0], "load_tools");
    for deferred in ["todo", "render_artifact", "render_ui", "recall_memory", "remember_fact", "forget_fact", "advisor"]
    {
        assert!(text(&load, "description").contains(&format!("\n- {deferred}: ")), "{deferred}: {load:?}");
    }

    // The loaded ones are declared after what the provider has cached already.
    assert_eq!(names(&requests[1]), [&FOUR[..], &["load_tools", "todo", "advisor"]].concat());
    let loaded = tool_result_seen(&requests[1]);
    assert!(loaded.contains("Loaded todo, advisor."), "{loaded}");
    assert!(loaded.contains("todo tool"), "{loaded}");
    assert!(
        loaded.contains("Advisor sends bounded surviving conversation, completed tool evidence, a sanitized tool inventory, and supported images"),
        "{loaded}"
    );
    assert!(loaded.contains("only when the latest user request explicitly names both exact reviewer IDs"), "{loaded}");
    assert_eq!(system_prompt(&requests[1]), prompt);

    let read = messages(&requests[2], "tool");
    for index in 0..12 {
        assert!(read.iter().any(|text| text.contains(&format!("payload-{index}"))), "{index}: {read:?}");
    }
    assert!(!read.iter().any(|text| text.contains("Filesystem operations are busy")), "{read:?}");
    for store in ["memory/memory-v1.sqlite", "shared-memory/memory-v1.sqlite"] {
        assert!(!f.dir.join(store).exists(), "a turn that saves nothing makes no {store}");
    }
    f.daemon.stop().await;

    // Ask mode keeps the search tools and the description, and never asks approval for load_tools.
    let ask = with_access(WorkspaceAccess::Ask).await;
    let steps = vec![call_tool("load_tools", json!({ "names": ["todo"] })), reply("Loaded.")];
    assert_eq!(run(&ask, "p0-ask", 1, steps).await, 0, "load_tools must not prompt for approval");
    let requests = ask.server.request_bodies();
    let seven = ["read_file", "list_dir", "glob", "grep", "edit_file", "write_file", "run_command"];
    let mut offered = names(&requests[0]);
    assert_eq!(offered.pop().as_deref(), Some("load_tools"));
    offered.sort();
    let mut expected = seven;
    expected.sort_unstable();
    assert_eq!(offered, expected);
    assert!(asks_for_a_description(&requests[0]));
    let prompt = system_prompt(&requests[0]);
    assert!(prompt.contains("- grep: ") && prompt.contains("- list_dir: "), "{prompt}");
    assert!(names(&requests[1]).contains(&"todo".to_owned()));
    ask.daemon.stop().await;

    // The read-only tools of a scheduled run always have the search tools (daemon-turns.test.mjs:1032-1036).
    let read_only = cli_workspace_coding_tools(&f.dir, None, true, &aiden_core::EnvSnapshot::empty()).unwrap();
    let read_only: Vec<&str> = read_only.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(read_only, ["read_file", "list_dir", "glob", "grep"]);
}

/// rust-only: a loaded tool stays declared for the chat, and the next turn begins like the last one
/// (`ON_DEMAND_DECLARED_ENTRY`, main/services/on-demand-tools.ts)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loaded_tool_stays_for_the_chat_also_after_a_compaction() {
    let f = with_access(WorkspaceAccess::Full).await;
    let steps = vec![call_tool("load_tools", json!({ "names": ["todo"] })), reply("Loaded.")];
    run(&f, "kept", 1, steps).await;
    run(&f, "kept", 2, vec![reply("Hello again.")]).await;
    let requests = f.server.request_bodies();
    let told = |request: &Value| (request.get("tools").cloned(), system_prompt(request));
    assert_eq!(names(&requests[2]), [&FOUR[..], &["load_tools", "todo"]].concat());
    assert_eq!(told(&requests[2]), told(&requests[1]), "the provider's cache still fits");

    // The load itself is no longer in what the model reads.
    std::fs::write(f.dir.join("settings.json"), r#"{ "compaction": { "keepRecentTokens": 1 } }"#).unwrap();
    run(&f, "kept", 3, vec![large_prompt_reply("Big."), reply("## Goal\nTalk.")]).await;
    assert!(!f.daemon.compaction_summaries("kept").is_empty());
    run(&f, "kept", 4, vec![reply("Still here.")]).await;
    let last = f.server.request_bodies().pop().unwrap();
    assert!(!aiden_json::to_string(last.get("messages").unwrap()).contains("Loaded todo."), "{last:?}");
    assert_eq!(names(&last), [&FOUR[..], &["load_tools", "todo"]].concat());

    // Another chat starts without it.
    run(&f, "other", 1, vec![reply("Hi.")]).await;
    let other = f.server.request_bodies().pop().unwrap();
    assert_eq!(names(&other), [&FOUR[..], &["load_tools"]].concat());
    f.daemon.stop().await;
}

/// rust-only: a chat begun with all seven tools goes on with four, its earlier calls included, and a
/// tool that is no longer offered is an answer to the model, not the end of the turn
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_begun_with_seven_tools_goes_on_with_four() {
    let f = with_access(WorkspaceAccess::Ask).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    f.server.push_step(call_tool("list_dir", json!({ "path": "." })));
    f.server.push_step(reply("Listed."));
    let first = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "old", BeginTurnOpts::default()).await.unwrap();
    let card = first.owner.next("chat:approval").await;
    assert!(f.daemon.approve(text(&card, "approvalId"), DaemonApprovalDecision::Allow, &first.owner.document_id));
    f.daemon.wait_for_chat_idle("old").await;

    workspace_command(&f.dir, &["access", &f.workspace.id, "full"]).unwrap();
    let steps = vec![
        call_tool("grep", json!({ "pattern": "x" })),
        call_tool("run_command", json!({ "command": "cat visible.txt; echo -shown" })),
        reply("Done."),
    ];
    assert_eq!(run(&f, "old", 2, steps).await, 0);
    let requests = f.server.request_bodies();
    assert_eq!(names(&requests[2]), [&FOUR[..], &["load_tools"]].concat());
    let history = messages(&requests[2], "tool");
    assert!(history[0].contains("visible.txt"), "the old listing is still there: {history:?}");
    let answers = messages(&requests[4], "tool");
    assert!(answers[1].contains("grep") && answers[2].contains("x-shown"), "{answers:?}");
    f.daemon.stop().await;
}

/// rust-only: a Bot has the tools it was given and nothing to load, and is told nothing of coding
/// (`isCoding: false`, main/services/coding-harness-assembly.ts)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bot_is_offered_only_its_own_tools() {
    let f = with_access(WorkspaceAccess::Full).await;
    f.daemon.set_bots(admitting(brief_bot(vec![plain_tool("probe")])));
    f.server.push_step(reply("Hello."));
    let options = BeginTurnOpts { bot_audience_id: Some("audience".to_owned()), ..BeginTurnOpts::default() };
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "bot", options).await.unwrap();
    f.daemon.wait_for_chat_idle("bot").await;
    let request = f.server.request_bodies().remove(0);
    assert_eq!(names(&request), ["probe"]);
    let prompt = system_prompt(&request);
    assert!(prompt.starts_with("You are a helpful assistant running inside Aiden."), "{prompt}");
    assert!(prompt.contains("Be brief.") && !prompt.contains("<cwd>") && !prompt.contains("<tools>"), "{prompt}");
    f.daemon.stop().await;
}

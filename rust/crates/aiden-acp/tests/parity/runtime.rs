//! port-of: main/services/acp/runtime.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_acp::client_files::capture_root_identity;
use aiden_acp::generation_host::{
    AcpGenerationHostOptions, GenerationApprovalPort, GenerationApprovalPrompt, GenerationApprovalScope,
    GenerationToolApprovalOutcome, ProducedFileRecord, create_acp_generation_host, pages_written_in_chat,
};
use aiden_acp::harness::{AcpHostPermission, AcpLaunchPurpose};
use aiden_acp::host::{AcpActivityTerminalStatus, AcpApprovalKind, AcpApprovalOutcome, AcpHostRegistry};
use aiden_acp::runtime::{AcpHarnessRuntime, AcpRuntimeOptions};
use aiden_acp::session_store::AcpSessionStore;
use aiden_agent_core::{AgentContext, AgentMessage};
use aiden_extensions::agents_instructions::{
    AgentsInstructionOptions, AgentsInstructionRefresher, current_context_system_prompt,
};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::json as aiden_json;
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, Model, SimpleStreamOptions, StopReason, SystemMessage,
    TextContent, Tool, ToolResultMessage,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::support::{
    FakeAgentShared, FakeDefinition, FakeLauncher, RecordingHost, assistant_text, fake_flash, fake_pro,
    make_transcript, user_message,
};

pub(crate) struct RuntimeHarness {
    pub(crate) runtime: Arc<AcpHarnessRuntime>,
    pub(crate) hosts: AcpHostRegistry,
    pub(crate) launcher: Arc<FakeLauncher>,
    pub(crate) shared: FakeAgentShared,
    pub(crate) store: Arc<AcpSessionStore>,
    pub(crate) dir: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

pub(crate) fn make_harness(
    dir: Option<PathBuf>,
    shared: Option<FakeAgentShared>,
    opts: AcpRuntimeOptions,
    def: Option<FakeDefinition>,
) -> RuntimeHarness {
    let (tmp, path) = match dir {
        Some(d) => (None, d),
        None => {
            let t = tempfile::tempdir().unwrap();
            let p = std::fs::canonicalize(t.path()).unwrap();
            (Some(t), p)
        }
    };
    let shared = shared.unwrap_or_default();
    let hosts = AcpHostRegistry::new();
    let launcher = Arc::new(FakeLauncher::new(shared.clone()));
    let store = Arc::new(AcpSessionStore::new(path.join("sessions.json"), None));
    let runtime = AcpHarnessRuntime::new(
        Arc::new(def.unwrap_or_default()),
        Arc::clone(&launcher) as Arc<dyn aiden_acp::launcher::AcpProcessLauncher>,
        hosts.clone(),
        Arc::clone(&store),
        opts,
    );
    RuntimeHarness { runtime, hosts, launcher, shared, store, dir: path, _tmp: tmp }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_turn(
    h: &RuntimeHarness,
    messages: Vec<Message>,
    chat_id: &str,
    model: Option<Model>,
    reasoning: Option<&str>,
    tools: Vec<Tool>,
    system_prompt: Option<&str>,
    cancel: Option<CancellationToken>,
) -> AssistantMessage {
    let m = model.unwrap_or_else(fake_flash);
    let ctx = make_transcript(messages, Some(system_prompt.unwrap_or("Be helpful.")), tools);
    let opts = SimpleStreamOptions {
        session_id: Some(chat_id.to_owned()),
        reasoning: reasoning.map(str::to_owned),
        ..Default::default()
    };
    let stream = h.runtime.stream(&m, ctx, opts, cancel);
    tokio::task::spawn_blocking(move || stream.result().expect("stream finished")).await.unwrap()
}

pub(crate) fn lookup_tools() -> Vec<Tool> {
    vec![Tool {
        name: "lookup".into(),
        description: "Look something up".into(),
        parameters: aiden_json!({
            "type": "object",
            "properties": { "value": { "type": "string" } },
            "required": ["value"]
        }),
        constrained_sampling: None,
    }]
}

pub(crate) fn tool_result_for(msg: &AssistantMessage, text_val: &str) -> Message {
    let call = msg
        .content
        .iter()
        .find_map(|b| match b {
            Content::ToolCall(tc) => Some(tc),
            _ => None,
        })
        .expect("expected a tool call");
    Message::ToolResult(ToolResultMessage {
        tool_call_id: call.id.clone(),
        tool_name: call.name.clone(),
        content: vec![Content::Text(TextContent { text: text_val.into(), text_signature: None })],
        details: None,
        is_error: false,
        timestamp: 2.0,
    })
}

fn tool_script(entries: Value) -> Message {
    user_message(&format!("tool-updates:{}", serde_json::to_string(&entries).unwrap()))
}

const CHAT_SECRET: [u8; 32] = [7u8; 32];

async fn refreshed_agents_prompt(global_root: &std::path::Path, workspace_root: &std::path::Path) -> String {
    let refresher = AgentsInstructionRefresher::create(AgentsInstructionOptions {
        chat_secret: CHAT_SECRET.to_vec(),
        global_root: global_root.to_path_buf(),
        workspace_root: Some(workspace_root.to_path_buf()),
        revalidate: Arc::new(|_| Box::pin(async { Ok(()) })),
        read: Some(Arc::new(|root, _| {
            Box::pin(async move {
                std::fs::read_to_string(root.canonical_path.join("AGENTS.md")).map_err(|e| e.to_string())
            })
        })),
        on_notices: None,
    })
    .await
    .expect("create AgentsInstructionRefresher");
    let prepared = refresher
        .apply(
            AgentContext {
                messages: vec![AgentMessage::System(SystemMessage {
                    content: MessageContent::Text("HOST".into()),
                    sections: None,
                    tools_added: None,
                    tools_removed: None,
                    timestamp: 0.0,
                })],
                tools: Vec::new(),
            },
            None,
        )
        .await
        .expect("apply AgentsInstructionRefresher");
    current_context_system_prompt(&prepared.messages)
}

struct SequenceApprovals(Mutex<Vec<GenerationToolApprovalOutcome>>);

#[async_trait]
impl GenerationApprovalPort for SequenceApprovals {
    async fn request_approval(
        &self,
        _prompt: GenerationApprovalPrompt,
        _cancel: CancellationToken,
    ) -> GenerationToolApprovalOutcome {
        let mut q = self.0.lock().unwrap();
        if q.is_empty() { GenerationToolApprovalOutcome::Denied } else { q.remove(0) }
    }
    fn take_approval_scope(&self, _: &str, _: &str) -> Option<GenerationApprovalScope> {
        None
    }
}

/// ts: 300 growing diff updates keep timeline and Remote journal publications bounded and finish with the last line counts
/// `hostInstructions` (runtime.test.ts:89-98): the fake agent takes HTTP MCP servers, so the bridge's
/// naming note comes before the system prompt.
fn host_instructions(system_prompt: &str) -> String {
    format!("# Instructions from Aiden\n\n{}\n\n{system_prompt}", aiden_acp::mcp_bridge::BRIDGE_TOOL_NAMING_NOTE)
}

#[tokio::test]
async fn growing_diff_updates_keep_timeline_and_remote_journal_publications_bounded_and_finish_with_the_last_line_counts()
 {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let publishes = Arc::new(AtomicUsize::new(0));
    let running = Arc::new(AtomicUsize::new(0));
    let pub_c = Arc::clone(&publishes);
    let remote = Arc::new(
        aiden_remote_host::streams::service::StreamService::new(
            aiden_remote_host::streams::service::StreamOptions::new(
                Arc::new(|| 1_000),
                Arc::new(|_, _| true),
                Arc::new(|_, _, _, _| true),
            ),
        )
        .unwrap(),
    );
    let owner = remote.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
    let clock_val = Arc::new(AtomicU64::new(1_000));
    let timeline = Arc::new(Mutex::new(GenerationTimelineProjector::new(
        "stream-1",
        Box::new(move |snapshot| {
            pub_c.fetch_add(1, Ordering::SeqCst);
            owner
                .send("chat:timeline", &aiden_json!({ "streamId": "stream-1", "timeline": snapshot.clone() }))
                .unwrap();
        }),
        Box::new(move || clock_val.fetch_add(1, Ordering::SeqCst) as f64),
    )));
    {
        let tl = Arc::clone(&timeline);
        *host.custom_activity_started.lock().unwrap() = Some(Arc::new(move |id, name, args| {
            let v = aiden_json::Value::Object(args);
            tl.lock().unwrap().tool_started(id, name, Some(&v));
        }));
    }
    {
        let tl = Arc::clone(&timeline);
        let run_c = Arc::clone(&running);
        *host.custom_activity_running.lock().unwrap() = Some(Arc::new(move |id| {
            run_c.fetch_add(1, Ordering::SeqCst);
            tl.lock().unwrap().tool_running(id);
        }));
    }
    {
        let tl = Arc::clone(&timeline);
        *host.custom_activity_finished.lock().unwrap() = Some(Arc::new(move |id, status, details| {
            let s = match status {
                AcpActivityTerminalStatus::Completed => "completed",
                AcpActivityTerminalStatus::Failed => "failed",
                AcpActivityTerminalStatus::Blocked => "blocked",
                AcpActivityTerminalStatus::Cancelled => "cancelled",
            };
            tl.lock().unwrap().tool_finished(id, s, details.as_ref(), false);
        }));
    }
    let _reg = h.hosts.register(host);
    let res = run_turn(&h, vec![user_message("stream-diff")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(res.stop_reason, StopReason::Stop);
    assert_eq!(publishes.load(Ordering::SeqCst), 3);
    assert_eq!(running.load(Ordering::SeqCst), 31, "initial running update plus 30 checkpoints");
    let journal = remote.snapshot();
    let timeline_events = journal
        .get("streams")
        .and_then(aiden_json::Value::as_array)
        .and_then(|streams| streams.first())
        .and_then(|stream| stream.get("events"))
        .and_then(aiden_json::Value::as_array)
        .unwrap()
        .iter()
        .filter(|event| event.get("type").and_then(aiden_json::Value::as_str) == Some("timeline"))
        .count();
    assert_eq!(timeline_events, 3);
    let snap = timeline.lock().unwrap().snapshot();
    let step0 = &snap.get("steps").and_then(aiden_json::Value::as_array).unwrap()[0];
    assert_eq!(step0.get("kind").and_then(aiden_json::Value::as_str), Some("tool"));
    assert_eq!(step0.get("status").and_then(aiden_json::Value::as_str), Some("completed"));
    assert_eq!(step0.get("lineChanges"), Some(&aiden_json!({ "additions": 300, "deletions": 1 })));
    h.runtime.close().await;
}

/// ts: two interleaved tools checkpoint independently and never skip completed or failed after a silent chunk
#[tokio::test]
async fn two_interleaved_tools_checkpoint_independently_and_never_skip_completed_or_failed_after_a_silent_chunk() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let mut entries = vec![
        json!({ "sessionUpdate": "tool_call", "toolCallId": "a", "title": "Edit A", "kind": "edit", "status": "in_progress" }),
        json!({ "sessionUpdate": "tool_call", "toolCallId": "b", "title": "Edit B", "kind": "edit", "status": "in_progress" }),
    ];
    for chunk in 1..=11 {
        for id in ["a", "b"] {
            entries
                .push(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "rawInput": { "chunk": chunk } }));
        }
    }
    entries.push(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "a", "status": "completed" }));
    entries.push(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "b", "status": "failed" }));

    let res =
        run_turn(&h, vec![tool_script(Value::Array(entries))], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(res.stop_reason, StopReason::Stop);
    {
        let acts = host.activities.lock().unwrap();
        let run_ids: Vec<&str> =
            acts.iter().filter(|a| a.event == "running").map(|a| a.id.rsplit(':').next().unwrap()).collect();
        assert_eq!(run_ids, vec!["a", "b", "a", "b"]);
        let fin: Vec<_> = acts.iter().filter(|a| a.event == "finished").filter_map(|a| a.status).collect();
        assert_eq!(fin, vec![AcpActivityTerminalStatus::Completed, AcpActivityTerminalStatus::Failed]);
    }
    h.runtime.close().await;
}

/// ts: status, title, text output, and raw output changes report before the next checkpoint
#[tokio::test]
async fn status_title_text_output_and_raw_output_changes_report_before_the_next_checkpoint() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let msg = tool_script(json!([
        { "sessionUpdate": "tool_call", "toolCallId": "a", "title": "Command", "kind": "execute", "status": "pending" },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "rawInput": { "chunk": 1 } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "status": "in_progress" },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "rawInput": { "chunk": 2 } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "title": "Command progressing" },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "content": [{ "type": "content", "content": { "type": "text", "text": "stdout" } }] },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "rawOutput": { "stdout": "result" } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "a", "status": "completed" }
    ]));
    assert_eq!(
        run_turn(&h, vec![msg], "chat-1", None, None, Vec::new(), None, None).await.stop_reason,
        StopReason::Stop
    );
    let events: Vec<String> = host.activities.lock().unwrap().iter().map(|a| a.event.clone()).collect();
    assert_eq!(events, vec!["started", "running", "running", "running", "running", "finished"]);
    h.runtime.close().await;
}

/// ts: a permission after a skipped update still presents its card; subagent and MCP classification are preserved
#[tokio::test]
async fn a_permission_after_a_skipped_update_still_presents_its_card_subagent_and_mcp_classification_are_preserved() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let notes = h.dir.join("notes.txt").to_string_lossy().into_owned();
    let approval = tool_script(json!([
        { "sessionUpdate": "tool_call", "toolCallId": "edit", "title": "Edit", "kind": "edit", "status": "pending" },
        { "sessionUpdate": "tool_call_update", "toolCallId": "edit", "rawInput": { "text": "partial" } },
        { "permission": { "toolCallId": "edit", "title": "Edit", "kind": "edit", "locations": [{ "path": notes }] } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "edit", "status": "completed" }
    ]));
    let reply = run_turn(&h, vec![approval.clone()], "chat-1", None, None, Vec::new(), None, None).await;
    {
        let apps = host.approvals.lock().unwrap();
        let acts = host.activities.lock().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].paths, vec!["notes.txt"]);
        assert_eq!(apps[0].activity_id.as_deref(), Some(acts[0].id.as_str()));
        assert_eq!(acts.last().unwrap().status, Some(AcpActivityTerminalStatus::Completed));
    }

    let mut next_entries = vec![
        json!({ "sessionUpdate": "tool_call", "toolCallId": "edit", "title": "Edit", "kind": "edit", "status": "in_progress" }),
    ];
    for chunk in 0..9 {
        next_entries
            .push(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "edit", "rawInput": { "chunk": chunk } }));
    }
    next_entries.push(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "edit", "status": "completed" }));
    let start = host.activities.lock().unwrap().len();
    let _ = run_turn(
        &h,
        vec![approval, Message::Assistant(reply), tool_script(Value::Array(next_entries))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    let events: Vec<String> = host.activities.lock().unwrap()[start..].iter().map(|a| a.event.clone()).collect();
    assert_eq!(events, vec!["started", "running", "finished"]);
    h.runtime.close().await;

    let def = FakeDefinition {
        is_subagent_override: Some(Arc::new(|u| {
            u.meta.as_ref().and_then(|m| m.get("subagent")).and_then(aiden_json::Value::as_bool) == Some(true)
        })),
        ..Default::default()
    };
    let h2 = make_harness(Some(h.dir.clone()), Some(h.shared.clone()), AcpRuntimeOptions::default(), Some(def));
    let _reg2 = h2.hosts.register(host.clone());
    let boundary = host.activities.lock().unwrap().len();
    let classified = tool_script(json!([
        { "sessionUpdate": "tool_call", "toolCallId": "child", "title": "Research", "kind": "other", "status": "in_progress", "_meta": { "subagent": true } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "child", "rawInput": { "chunk": 1 } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "child", "status": "completed" },
        { "sessionUpdate": "tool_call", "toolCallId": "mcp", "title": "MCP", "kind": "other", "status": "in_progress", "_meta": { "is_mcp_tool_call": true } },
        { "sessionUpdate": "tool_call_update", "toolCallId": "mcp", "status": "failed" }
    ]));
    let _ = run_turn(&h2, vec![classified], "chat-1", None, None, Vec::new(), None, None).await;
    {
        let acts = host.activities.lock().unwrap();
        let slice = &acts[boundary..];
        assert_eq!(slice[0].tool_name.as_deref(), Some("agent_subagents"));
        assert_eq!(slice.iter().map(|a| a.event.as_str()).collect::<Vec<_>>(), vec!["started", "running", "finished"]);
        assert_eq!(slice[2].status, Some(AcpActivityTerminalStatus::Completed));
    }
    h2.runtime.close().await;
}

/// ts: a turn without a registered host is refused instead of running an unsupervised agent
#[tokio::test]
async fn a_turn_without_a_registered_host_is_refused_instead_of_running_an_unsupervised_agent() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let res = run_turn(&h, vec![user_message("echo:hi")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(res.stop_reason, StopReason::Error);
    assert!(res.error_message.unwrap_or_default().contains("only in ordinary chats in Aiden Agent"));
    assert_eq!(h.launcher.launches.lock().unwrap().len(), 0);
    h.runtime.close().await;
}

/// ts: streams the agent's reply and thinking, and reuses one session per chat
#[tokio::test]
async fn streams_the_agents_reply_and_thinking_and_reuses_one_session_per_chat() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let reg = h.hosts.register(host);
    let first =
        run_turn(&h, vec![user_message("think:hello there")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::Stop);
    assert_eq!(assistant_text(&first), "hello there");
    assert!(first.content.iter().any(|b| matches!(b, Content::Thinking(_))));
    assert_eq!(first.usage.input, 10.0);
    assert_eq!(first.usage.output, 5.0);

    let second = run_turn(
        &h,
        vec![user_message("think:hello there"), Message::Assistant(first), user_message("history")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&second), "prompts:2");
    assert_eq!(h.launcher.launches.lock().unwrap().iter().filter(|(p, _)| *p == AcpLaunchPurpose::Chat).count(), 1);
    reg.unregister();
    h.runtime.close().await;
}

/// ts: host instructions reconcile on every turn, including A to B to A, while unchanged instructions reuse the warm session
#[tokio::test]
async fn host_instructions_reconcile_on_every_turn_including_a_to_b_to_a_while_unchanged_instructions_reuse_the_warm_session()
 {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let first =
        run_turn(&h, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), Some("INSTRUCTION_A"), None)
            .await;
    let unchanged = run_turn(
        &h,
        vec![user_message("echo:one"), Message::Assistant(first.clone()), user_message("prompt-dump")],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some("INSTRUCTION_A"),
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&assistant_text(&unchanged)).unwrap(),
        json!([{ "type": "text", "text": "prompt-dump" }])
    );
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 1);

    let changed = run_turn(
        &h,
        vec![
            user_message("echo:one"),
            Message::Assistant(first.clone()),
            user_message("prompt-dump"),
            Message::Assistant(unchanged.clone()),
            user_message("prompt-dump"),
        ],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some("INSTRUCTION_B"),
        None,
    )
    .await;
    let changed_prompt: Value = serde_json::from_str(&assistant_text(&changed)).unwrap();
    let ctx_b = changed_prompt[0]["resource"]["text"].as_str().unwrap();
    assert!(ctx_b.starts_with(&host_instructions("INSTRUCTION_B")));
    assert!(!ctx_b.contains(&host_instructions("INSTRUCTION_A")));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 2);

    let reverted = run_turn(
        &h,
        vec![
            user_message("echo:one"),
            Message::Assistant(first),
            user_message("prompt-dump"),
            Message::Assistant(unchanged),
            user_message("prompt-dump"),
            Message::Assistant(changed),
            user_message("prompt-dump"),
        ],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some("INSTRUCTION_A"),
        None,
    )
    .await;
    let reverted_prompt: Value = serde_json::from_str(&assistant_text(&reverted)).unwrap();
    assert!(reverted_prompt[0]["resource"]["text"].as_str().unwrap().starts_with(&host_instructions("INSTRUCTION_A")));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 3);
    assert_eq!(host.notices.lock().unwrap().len(), 2);
    h.runtime.close().await;
}

/// ts: separate AGENTS refreshers reuse a warm ACP session for the same guidance and rebuild for A to B to A
#[tokio::test]
async fn separate_agents_refreshers_reuse_a_warm_acp_session_for_the_same_guidance_and_rebuild_for_a_to_b_to_a() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let global_root = h.dir.join("global");
    std::fs::create_dir_all(&global_root).unwrap();
    let agents_file = h.dir.join("AGENTS.md");
    std::fs::write(&agents_file, "INSTRUCTION_A").unwrap();
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());

    let p1 = refreshed_agents_prompt(&global_root, &h.dir).await;
    let first = run_turn(&h, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), Some(&p1), None).await;
    let p_same = refreshed_agents_prompt(&global_root, &h.dir).await;
    assert_eq!(p_same, p1, "a chat's generations send the same AGENTS block");
    let same = run_turn(
        &h,
        vec![user_message("echo:one"), Message::Assistant(first.clone()), user_message("prompt-dump")],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some(&p_same),
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&assistant_text(&same)).unwrap(),
        json!([{ "type": "text", "text": "prompt-dump" }])
    );
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 1);
    assert_eq!(host.notices.lock().unwrap().len(), 0);

    std::fs::write(&agents_file, "INSTRUCTION_B").unwrap();
    let p2 = refreshed_agents_prompt(&global_root, &h.dir).await;
    let changed = run_turn(
        &h,
        vec![
            user_message("echo:one"),
            Message::Assistant(first.clone()),
            user_message("prompt-dump"),
            Message::Assistant(same.clone()),
            user_message("prompt-dump"),
        ],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some(&p2),
        None,
    )
    .await;
    let changed_blocks: Value = serde_json::from_str(&assistant_text(&changed)).unwrap();
    assert!(changed_blocks[0]["resource"]["text"].as_str().unwrap_or("").contains("INSTRUCTION_B"));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 2);

    std::fs::write(&agents_file, "INSTRUCTION_A").unwrap();
    let p3 = refreshed_agents_prompt(&global_root, &h.dir).await;
    let reverted = run_turn(
        &h,
        vec![
            user_message("echo:one"),
            Message::Assistant(first),
            user_message("prompt-dump"),
            Message::Assistant(same),
            user_message("prompt-dump"),
            Message::Assistant(changed),
            user_message("prompt-dump"),
        ],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some(&p3),
        None,
    )
    .await;
    let reverted_blocks: Value = serde_json::from_str(&assistant_text(&reverted)).unwrap();
    assert!(reverted_blocks[0]["resource"]["text"].as_str().unwrap_or("").contains("INSTRUCTION_A"));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 3);
    h.runtime.close().await;
}

/// ts: an AGENTS edit beyond the delivered instruction limit keeps the native ACP session
#[tokio::test]
async fn an_agents_edit_beyond_the_delivered_instruction_limit_keeps_the_native_acp_session() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let global_root = h.dir.join("global");
    std::fs::create_dir_all(&global_root).unwrap();
    let file = h.dir.join("AGENTS.md");
    let body = "x".repeat(4_000);
    std::fs::write(&file, &body).unwrap();
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));

    let refresher = AgentsInstructionRefresher::create(AgentsInstructionOptions {
        chat_secret: CHAT_SECRET.to_vec(),
        global_root,
        workspace_root: Some(h.dir.clone()),
        revalidate: Arc::new(|_| Box::pin(async { Ok(()) })),
        read: Some(Arc::new(|root, _| {
            Box::pin(async move {
                std::fs::read_to_string(root.canonical_path.join("AGENTS.md")).map_err(|e| e.to_string())
            })
        })),
        on_notices: None,
    })
    .await
    .expect("create refresher");
    let base = || AgentContext {
        messages: vec![AgentMessage::System(SystemMessage {
            content: MessageContent::Text("H".repeat(63_000)),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: 0.0,
        })],
        tools: Vec::new(),
    };
    let p1 = current_context_system_prompt(&refresher.apply(base(), None).await.unwrap().messages);
    let first = run_turn(&h, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), Some(&p1), None).await;

    let target = 64_010usize;
    let needle = "\"instructions\":\"";
    let body_start = p1.find(needle).expect("instructions marker") + needle.len();
    assert!(body_start >= 63_000 && target >= body_start && target < body_start + body.len());
    let mut body2 = body.clone();
    let rel = target - body_start;
    body2.replace_range(rel..rel + 1, "y");
    std::fs::write(&file, &body2).unwrap();
    let p2 = current_context_system_prompt(&refresher.apply(base(), None).await.unwrap().messages);
    assert_eq!(&p1[..64_000], &p2[..64_000]);
    assert_eq!(p1.as_bytes()[target], b'x');
    assert_eq!(p2.as_bytes()[target], b'y');

    let next = run_turn(
        &h,
        vec![user_message("echo:one"), Message::Assistant(first.clone()), user_message("prompt-dump")],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some(&p2),
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&assistant_text(&next)).unwrap(),
        json!([{ "type": "text", "text": "prompt-dump" }])
    );
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 1);
    h.runtime.close().await;

    let mut body3 = body;
    body3.replace_range(rel..rel + 2, "yz");
    std::fs::write(&file, &body3).unwrap();
    let p3 = current_context_system_prompt(&refresher.apply(base(), None).await.unwrap().messages);
    assert_eq!(&p2[..64_000], &p3[..64_000]);
    let resumed = make_harness(Some(h.dir.clone()), Some(h.shared.clone()), AcpRuntimeOptions::default(), None);
    let _reg2 = resumed.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let after_restart = run_turn(
        &resumed,
        vec![
            user_message("echo:one"),
            Message::Assistant(first),
            user_message("prompt-dump"),
            Message::Assistant(next),
            user_message("prompt-dump"),
        ],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some(&p3),
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&assistant_text(&after_restart)).unwrap(),
        json!([{ "type": "text", "text": "prompt-dump" }])
    );
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "resumeSession" && e["known"] == true).count(), 1);
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 1);
    resumed.runtime.close().await;
}

/// ts: a saved ACP session resumes across separate AGENTS refreshers when file guidance is unchanged
#[tokio::test]
async fn a_saved_acp_session_resumes_across_separate_agents_refreshers_when_file_guidance_is_unchanged() {
    let dir_td = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir_td.path()).unwrap();
    let global_root = dir.join("global");
    std::fs::create_dir_all(&global_root).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "INSTRUCTION_A").unwrap();
    let shared = FakeAgentShared::new();
    let first = make_harness(Some(dir.clone()), Some(shared.clone()), AcpRuntimeOptions::default(), None);
    let _r1 = first.hosts.register(RecordingHost::new("chat-1", &dir.to_string_lossy()));
    let p1 = refreshed_agents_prompt(&global_root, &dir).await;
    let reply =
        run_turn(&first, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), Some(&p1), None).await;
    first.runtime.close().await;

    let second = make_harness(Some(dir.clone()), Some(shared.clone()), AcpRuntimeOptions::default(), None);
    let host2 = RecordingHost::new("chat-1", &dir.to_string_lossy());
    let _r2 = second.hosts.register(host2.clone());
    let p2 = refreshed_agents_prompt(&global_root, &dir).await;
    let res = run_turn(
        &second,
        vec![user_message("echo:one"), Message::Assistant(reply), user_message("prompt-dump")],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some(&p2),
        None,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&assistant_text(&res)).unwrap(),
        json!([{ "type": "text", "text": "prompt-dump" }])
    );
    assert_eq!(shared.entries().iter().filter(|e| e["method"] == "resumeSession" && e["known"] == true).count(), 1);
    assert_eq!(shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 1);
    assert_eq!(host2.notices.lock().unwrap().len(), 0);
    second.runtime.close().await;
}

/// ts: a resumed ACP session rebuilds before prompting when saved host instructions changed
#[tokio::test]
async fn a_resumed_acp_session_rebuilds_before_prompting_when_saved_host_instructions_changed() {
    let dir_td = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir_td.path()).unwrap();
    let shared = FakeAgentShared::new();
    let first = make_harness(Some(dir.clone()), Some(shared.clone()), AcpRuntimeOptions::default(), None);
    let _r1 = first.hosts.register(RecordingHost::new("chat-1", &dir.to_string_lossy()));
    let reply =
        run_turn(&first, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), Some("INSTRUCTION_A"), None)
            .await;
    first.runtime.close().await;

    let second = make_harness(Some(dir.clone()), Some(shared.clone()), AcpRuntimeOptions::default(), None);
    let _r2 = second.hosts.register(RecordingHost::new("chat-1", &dir.to_string_lossy()));
    let res = run_turn(
        &second,
        vec![user_message("echo:one"), Message::Assistant(reply), user_message("prompt-dump")],
        "chat-1",
        None,
        None,
        Vec::new(),
        Some("INSTRUCTION_B"),
        None,
    )
    .await;
    let prompt: Value = serde_json::from_str(&assistant_text(&res)).unwrap();
    assert!(prompt[0]["resource"]["text"].as_str().unwrap().starts_with(&host_instructions("INSTRUCTION_B")));
    assert_eq!(shared.entries().iter().filter(|e| e["method"] == "resumeSession").count(), 1);
    assert_eq!(shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 2);
    second.runtime.close().await;
}

/// ts: selects the native model for Aiden's model and reasoning level, and the mode for the permission
#[tokio::test]
async fn selects_the_native_model_for_aidens_model_and_reasoning_level_and_the_mode_for_the_permission() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    *host.current_permission.lock().unwrap() = AcpHostPermission::Full;
    let _reg = h.hosts.register(host);
    let _ = run_turn(&h, vec![user_message("echo:a")], "chat-1", None, Some("high"), Vec::new(), None, None).await;
    let _ = run_turn(
        &h,
        vec![user_message("echo:a"), user_message("echo:b")],
        "chat-1",
        Some(fake_pro()),
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    let sets: Vec<String> = h
        .shared
        .entries()
        .into_iter()
        .filter(|e| e["method"] == "setConfigOption")
        .map(|e| format!("{}={}", e["configId"].as_str().unwrap(), e["value"].as_str().unwrap()))
        .collect();
    assert_eq!(sets, vec!["mode=yolo", "model=fake-flash-high", "model=fake-pro"]);
    h.runtime.close().await;
}

/// ts: a rewound conversation starts a fresh session that receives a reconstruction
#[tokio::test]
async fn a_rewound_conversation_starts_a_fresh_session_that_receives_a_reconstruction() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let first = run_turn(&h, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), None, None).await;
    let _ = run_turn(
        &h,
        vec![user_message("echo:one"), Message::Assistant(first), user_message("echo:two")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    let edited = run_turn(
        &h,
        vec![user_message("echo:changed"), user_message("prompt-dump")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    let dump: Value = serde_json::from_str(&assistant_text(&edited)).unwrap();
    assert_eq!(dump[0]["type"], "resource");
    let rt = dump[0]["resource"]["text"].as_str().unwrap();
    assert!(rt.contains("echo:changed"));
    assert!(rt.contains(&host_instructions("Be helpful.")));
    assert_eq!(host.notices.lock().unwrap().len(), 1);
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 2);
    h.runtime.close().await;
}

/// ts: native edits go through Aiden's file callback, after Aiden's approval in Ask mode
#[tokio::test]
async fn native_edits_go_through_aidens_file_callback_after_aidens_approval_in_ask_mode() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let file = h.dir.join("notes.txt");
    std::fs::write(&file, "old line\n").unwrap();
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let res = run_turn(
        &h,
        vec![user_message(&format!("edit:{}", file.display()))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&res), "edit applied");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new line\n");
    {
        let apps = host.approvals.lock().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].kind, AcpApprovalKind::FileChange);
        assert_eq!(apps[0].paths, vec!["notes.txt"]);
        assert_eq!(apps[0].warning.as_deref(), Some("Prompt injection risk"));
        assert!(apps[0].offers_always);
        let acts = host.activities.lock().unwrap();
        let started = acts.iter().find(|a| a.event == "started").unwrap();
        assert_eq!(apps[0].activity_id.as_deref(), Some(started.id.as_str()));
        assert_eq!(started.tool_name.as_deref(), Some("edit_file"));
        assert_eq!(started.args.as_ref().unwrap().get("path"), Some(&aiden_json!("notes.txt")));
        assert_eq!(host.writes.lock().unwrap().len(), 1);
        let finished = acts.iter().find(|a| a.event == "finished").unwrap();
        assert_eq!(finished.status, Some(AcpActivityTerminalStatus::Completed));
        assert_eq!(
            finished.details,
            Some(aiden_json!({
                "kind": "file_line_changes",
                "version": 1,
                "additions": 1,
                "deletions": 1,
                "producedFile": { "relativePath": "notes.txt", "operation": "edited", "bytes": 9 }
            }))
        );
    }
    h.runtime.close().await;
}

/// ts: symlinked roots, multiple writes to the same file, diff-less creations, and failed edits preserve exact producedFile provenance
#[cfg(unix)]
#[tokio::test]
async fn symlinked_roots_multiple_writes_to_the_same_file_diff_less_creations_and_failed_edits_preserve_exact_produced_file_provenance()
 {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let real_ws = h.dir.join("real-workspace");
    let sym_ws = h.dir.join("linked-workspace");
    std::fs::create_dir_all(&real_ws).unwrap();
    std::os::unix::fs::symlink(&real_ws, &sym_ws).unwrap();
    let folder_id = capture_root_identity(&sym_ws).unwrap();
    let clock_val = Arc::new(AtomicU64::new(1_000));
    let timeline = Arc::new(Mutex::new(GenerationTimelineProjector::new(
        "stream-1",
        Box::new(|_| {}),
        Box::new(move || clock_val.fetch_add(1, Ordering::SeqCst) as f64),
    )));
    let live_writes = Arc::new(Mutex::new(Vec::<ProducedFileRecord>::new()));
    let lw_cb = Arc::clone(&live_writes);
    let host = create_acp_generation_host(AcpGenerationHostOptions {
        chat_id: "chat-1".into(),
        stream_id: "stream-1".into(),
        label: "Fake Agent".into(),
        folder_path: Some(sym_ws.to_string_lossy().into_owned()),
        folder_identity: Some(folder_id),
        scratch_dir: h.dir.join("scratch").to_string_lossy().into_owned(),
        permission: Arc::new(|| AcpHostPermission::Full),
        timeline: Arc::clone(&timeline) as Arc<dyn aiden_acp::generation_host::GenerationTimelinePort>,
        stopped_by_user: None,
        approvals: Arc::new(SequenceApprovals(Mutex::new(vec![GenerationToolApprovalOutcome::Allowed]))),
        questions: None,
        on_file_write: Some(Arc::new(move |rec| lw_cb.lock().unwrap().push(rec))),
        clock: None,
    });
    let _reg = h.hosts.register(host);

    let home = sym_ws.join("design").join("home.html").to_string_lossy().into_owned();
    let about = sym_ws.join("design").join("about.html").to_string_lossy().into_owned();
    let draft = sym_ws.join("design").join("draft.html").to_string_lossy().into_owned();
    let route_home = sym_ws.join("src").join("routes").join("home.tsx").to_string_lossy().into_owned();

    let res = run_turn(
        &h,
        vec![tool_script(json!([
            { "write": { "path": home, "content": "<h1>Home</h1>\n" } },
            { "sessionUpdate": "tool_call", "toolCallId": "create-home", "title": "Write home", "kind": "edit", "status": "completed", "locations": [{ "path": home }] },
            { "write": { "path": route_home, "content": "export default function Home() { return null; }\n" } },
            { "sessionUpdate": "tool_call", "toolCallId": "create-route-home", "title": "Write route home", "kind": "edit", "status": "completed", "locations": [{ "path": route_home }] },
            { "sessionUpdate": "tool_call", "toolCallId": "edit-home-1", "title": "Edit home 1", "kind": "edit", "status": "in_progress", "locations": [{ "path": home }] },
            { "sessionUpdate": "tool_call", "toolCallId": "edit-home-2", "title": "Edit home 2", "kind": "edit", "status": "in_progress", "locations": [{ "path": home }] },
            { "write": { "path": home, "content": "<h1>Home v2</h1>\n" } },
            { "write": { "path": home, "content": "<h1>Home v3!</h1>\n" } },
            { "sessionUpdate": "tool_call_update", "toolCallId": "edit-home-1", "status": "completed" },
            { "sessionUpdate": "tool_call_update", "toolCallId": "edit-home-2", "status": "completed" },
            { "sessionUpdate": "tool_call", "toolCallId": "create-about", "title": "Create about", "kind": "edit", "status": "in_progress", "locations": [{ "path": about }] },
            { "write": { "path": about, "content": "<h1>About</h1>\n" } },
            { "sessionUpdate": "tool_call_update", "toolCallId": "create-about", "status": "completed", "content": [{ "type": "diff", "path": about, "newText": "<h1>About</h1>\n" }] },
            { "sessionUpdate": "tool_call", "toolCallId": "fail-draft", "title": "Edit draft", "kind": "edit", "status": "in_progress", "locations": [{ "path": draft }] },
            { "write": { "path": draft, "content": "<h1>Draft</h1>\n" } },
            { "sessionUpdate": "tool_call_update", "toolCallId": "fail-draft", "status": "failed" },
            { "sessionUpdate": "tool_call", "toolCallId": "noop-draft", "title": "No-op draft", "kind": "edit", "status": "completed", "locations": [{ "path": draft }], "content": [{ "type": "diff", "path": draft, "oldText": "a\n", "newText": "b\n" }] }
        ]))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(res.stop_reason, StopReason::Stop);
    assert_eq!(
        *live_writes.lock().unwrap(),
        vec![
            ProducedFileRecord { relative_path: "design/home.html".into(), operation: "written".into(), bytes: 14 },
            ProducedFileRecord { relative_path: "src/routes/home.tsx".into(), operation: "written".into(), bytes: 48 },
            ProducedFileRecord { relative_path: "design/home.html".into(), operation: "edited".into(), bytes: 17 },
            ProducedFileRecord { relative_path: "design/home.html".into(), operation: "edited".into(), bytes: 18 },
            ProducedFileRecord { relative_path: "design/about.html".into(), operation: "written".into(), bytes: 15 },
            ProducedFileRecord { relative_path: "design/draft.html".into(), operation: "written".into(), bytes: 15 },
        ]
    );
    let finished = timeline.lock().unwrap().finish("completed", None);
    let steps: Vec<(&str, &str, aiden_json::Value)> = finished
        .get("steps")
        .and_then(aiden_json::Value::as_array)
        .unwrap()
        .iter()
        .filter(|s| s.get("kind").and_then(aiden_json::Value::as_str) == Some("tool"))
        .map(|s| {
            (
                s.get("toolName").and_then(aiden_json::Value::as_str).unwrap(),
                s.get("status").and_then(aiden_json::Value::as_str).unwrap(),
                s.get("producedFile").cloned().unwrap_or(aiden_json::Value::Null),
            )
        })
        .collect();
    assert_eq!(
        steps,
        vec![
            (
                "write_file",
                "completed",
                aiden_json!({ "relativePath": "design/home.html", "operation": "written", "bytes": 14 })
            ),
            (
                "write_file",
                "completed",
                aiden_json!({ "relativePath": "src/routes/home.tsx", "operation": "written", "bytes": 48 })
            ),
            (
                "edit_file",
                "completed",
                aiden_json!({ "relativePath": "design/home.html", "operation": "edited", "bytes": 17 })
            ),
            (
                "edit_file",
                "completed",
                aiden_json!({ "relativePath": "design/home.html", "operation": "edited", "bytes": 18 })
            ),
            (
                "edit_file",
                "completed",
                aiden_json!({ "relativePath": "design/about.html", "operation": "edited", "bytes": 15 })
            ),
            ("edit_file", "failed", aiden_json::Value::Null),
            ("edit_file", "completed", aiden_json::Value::Null),
        ]
    );
    let messages = vec![aiden_json!({ "timeline": finished })];
    assert_eq!(
        pages_written_in_chat(&messages, |relative_path| relative_path.starts_with("src/routes/")),
        vec!["src/routes/home.tsx".to_owned()]
    );
    assert_eq!(pages_written_in_chat(&messages, |_| true), vec!["src/routes/home.tsx".to_owned()]);
    h.runtime.close().await;
}

/// ts: a failed edit forgets only its own write, so a later edit to the same page keeps its provenance
#[tokio::test]
async fn a_failed_edit_forgets_only_its_own_write_so_a_later_edit_to_the_same_page_keeps_its_provenance() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let ws = h.dir.join("workspace");
    std::fs::create_dir_all(ws.join("design")).unwrap();
    let clock_val = Arc::new(AtomicU64::new(1_000));
    let timeline = Arc::new(Mutex::new(GenerationTimelineProjector::new(
        "stream-1",
        Box::new(|_| {}),
        Box::new(move || clock_val.fetch_add(1, Ordering::SeqCst) as f64),
    )));
    let host = create_acp_generation_host(AcpGenerationHostOptions {
        chat_id: "chat-1".into(),
        stream_id: "stream-1".into(),
        label: "Fake Agent".into(),
        folder_path: Some(ws.to_string_lossy().into_owned()),
        folder_identity: Some(capture_root_identity(&ws).unwrap()),
        scratch_dir: h.dir.join("scratch").to_string_lossy().into_owned(),
        permission: Arc::new(|| AcpHostPermission::Full),
        timeline: Arc::clone(&timeline) as Arc<dyn aiden_acp::generation_host::GenerationTimelinePort>,
        stopped_by_user: None,
        approvals: Arc::new(SequenceApprovals(Mutex::new(vec![GenerationToolApprovalOutcome::Allowed]))),
        questions: None,
        on_file_write: None,
        clock: None,
    });
    let _reg = h.hosts.register(host);
    let page = ws.join("design").join("page.html").to_string_lossy().into_owned();
    let res = run_turn(
        &h,
        vec![tool_script(json!([
            { "sessionUpdate": "tool_call", "toolCallId": "edit-a", "title": "Edit A", "kind": "edit", "status": "in_progress", "locations": [{ "path": page }] },
            { "sessionUpdate": "tool_call", "toolCallId": "edit-b", "title": "Edit B", "kind": "edit", "status": "in_progress", "locations": [{ "path": page }] },
            { "write": { "path": page, "content": "<h1>A</h1>\n" } },
            { "write": { "path": page, "content": "<h1>Page B</h1>\n" } },
            { "sessionUpdate": "tool_call_update", "toolCallId": "edit-a", "status": "failed" },
            { "sessionUpdate": "tool_call_update", "toolCallId": "edit-b", "status": "completed" }
        ]))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(res.stop_reason, StopReason::Stop);
    let finished = timeline.lock().unwrap().finish("completed", None);
    let steps: Vec<(&str, aiden_json::Value)> = finished
        .get("steps")
        .and_then(aiden_json::Value::as_array)
        .unwrap()
        .iter()
        .filter(|s| s.get("kind").and_then(aiden_json::Value::as_str) == Some("tool"))
        .map(|s| {
            (
                s.get("status").and_then(aiden_json::Value::as_str).unwrap(),
                s.get("producedFile").cloned().unwrap_or(aiden_json::Value::Null),
            )
        })
        .collect();
    assert_eq!(
        steps,
        vec![
            ("failed", aiden_json::Value::Null),
            ("completed", aiden_json!({ "relativePath": "design/page.html", "operation": "edited", "bytes": 16 })),
        ]
    );
    h.runtime.close().await;
}

/// ts: a refused edit claims no later write, so the next allowed edit to the same page keeps its provenance
#[tokio::test]
async fn a_refused_edit_claims_no_later_write_so_the_next_allowed_edit_to_the_same_page_keeps_its_provenance() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let ws = h.dir.join("workspace");
    std::fs::create_dir_all(ws.join("design")).unwrap();
    let clock_val = Arc::new(AtomicU64::new(1_000));
    let timeline = Arc::new(Mutex::new(GenerationTimelineProjector::new(
        "stream-1",
        Box::new(|_| {}),
        Box::new(move || clock_val.fetch_add(1, Ordering::SeqCst) as f64),
    )));
    let host = create_acp_generation_host(AcpGenerationHostOptions {
        chat_id: "chat-1".into(),
        stream_id: "stream-1".into(),
        label: "Fake Agent".into(),
        folder_path: Some(ws.to_string_lossy().into_owned()),
        folder_identity: Some(capture_root_identity(&ws).unwrap()),
        scratch_dir: h.dir.join("scratch").to_string_lossy().into_owned(),
        permission: Arc::new(|| AcpHostPermission::Ask),
        timeline: Arc::clone(&timeline) as Arc<dyn aiden_acp::generation_host::GenerationTimelinePort>,
        stopped_by_user: None,
        approvals: Arc::new(SequenceApprovals(Mutex::new(vec![
            GenerationToolApprovalOutcome::Denied,
            GenerationToolApprovalOutcome::Allowed,
        ]))),
        questions: None,
        on_file_write: None,
        clock: None,
    });
    let _reg = h.hosts.register(host);
    let page = ws.join("design").join("page.html").to_string_lossy().into_owned();
    let res = run_turn(
        &h,
        vec![tool_script(json!([
            { "permission": { "toolCallId": "refused", "title": "Edit page", "kind": "edit", "locations": [{ "path": page }] } },
            { "sessionUpdate": "tool_call", "toolCallId": "allowed", "title": "Edit page", "kind": "edit", "status": "in_progress", "locations": [{ "path": page }] },
            { "permission": { "toolCallId": "allowed", "title": "Edit page", "kind": "edit", "locations": [{ "path": page }] } },
            { "write": { "path": page, "content": "<h1>Page</h1>\n" } },
            { "sessionUpdate": "tool_call_update", "toolCallId": "allowed", "status": "completed" }
        ]))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(res.stop_reason, StopReason::Stop);
    let finished = timeline.lock().unwrap().finish("completed", None);
    let steps: Vec<(&str, aiden_json::Value)> = finished
        .get("steps")
        .and_then(aiden_json::Value::as_array)
        .unwrap()
        .iter()
        .filter(|s| s.get("kind").and_then(aiden_json::Value::as_str) == Some("tool"))
        .map(|s| {
            (
                s.get("status").and_then(aiden_json::Value::as_str).unwrap(),
                s.get("producedFile").cloned().unwrap_or(aiden_json::Value::Null),
            )
        })
        .collect();
    assert_eq!(
        steps,
        vec![
            ("blocked", aiden_json::Value::Null),
            ("completed", aiden_json!({ "relativePath": "design/page.html", "operation": "edited", "bytes": 14 })),
        ]
    );
    h.runtime.close().await;
}

/// ts: a denied approval leaves the file untouched and marks the activity blocked
#[tokio::test]
async fn a_denied_approval_leaves_the_file_untouched_and_marks_the_activity_blocked() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let file = h.dir.join("notes.txt");
    std::fs::write(&file, "old line\n").unwrap();
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    *host.approval_answer.lock().unwrap() = AcpApprovalOutcome::Reject;
    let _reg = h.hosts.register(host.clone());
    let res = run_turn(
        &h,
        vec![user_message(&format!("edit:{}", file.display()))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&res), "edit denied");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old line\n");
    assert!(
        host.activities
            .lock()
            .unwrap()
            .iter()
            .any(|a| a.event == "finished" && a.status == Some(AcpActivityTerminalStatus::Blocked))
    );
    h.runtime.close().await;
}

/// ts: read-only chats refuse native commands without asking
#[tokio::test]
async fn read_only_chats_refuse_native_commands_without_asking() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    *host.current_permission.lock().unwrap() = AcpHostPermission::ReadOnly;
    let _reg = h.hosts.register(host.clone());
    let res = run_turn(&h, vec![user_message("exec")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(assistant_text(&res), "command denied");
    assert_eq!(host.approvals.lock().unwrap().len(), 0);
    h.runtime.close().await;
}

/// ts: file callbacks are confined to the chat's folder
#[tokio::test]
async fn file_callbacks_are_confined_to_the_chats_folder() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let out = tempfile::tempdir().unwrap();
    let outside = out.path().join("secret.txt");
    std::fs::write(&outside, "secret").unwrap();
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let res = run_turn(
        &h,
        vec![user_message(&format!("read:{}", outside.display()))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert!(assistant_text(&res).starts_with("read refused:"));
    h.runtime.close().await;
}

/// ts: agent questions delivered as permission requests reach Aiden's question prompt
#[tokio::test]
async fn agent_questions_delivered_as_permission_requests_reach_aidens_question_prompt() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let res = run_turn(&h, vec![user_message("question")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(assistant_text(&res), "answer:blue");
    assert_eq!(host.questions.lock().unwrap()[0].title, "Which color?");
    assert_eq!(
        host.questions.lock().unwrap()[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        vec!["Red", "Blue"]
    );
    assert_eq!(host.approvals.lock().unwrap().len(), 0);
    h.runtime.close().await;
}

/// ts: bridged Aiden tools run through the Pi tool loop and the same ACP prompt resumes
#[tokio::test]
async fn bridged_aiden_tools_run_through_the_pi_tool_loop_and_the_same_acp_prompt_resumes() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let tools = lookup_tools();
    let first =
        run_turn(&h, vec![user_message("bridge:aiden_lookup")], "chat-1", None, None, tools.clone(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let call = first
        .content
        .iter()
        .find_map(|b| match b {
            Content::ToolCall(tc) => Some(tc),
            _ => None,
        })
        .unwrap();
    assert_eq!(call.name, "lookup");
    assert_eq!(call.arguments.get("value"), Some(&aiden_json!("hello")));
    assert_eq!(host.activities.lock().unwrap().len(), 0);

    let tr = tool_result_for(&first, "found it");
    let second = run_turn(
        &h,
        vec![user_message("bridge:aiden_lookup"), Message::Assistant(first), tr],
        "chat-1",
        None,
        None,
        tools,
        None,
        None,
    )
    .await;
    assert_eq!(second.stop_reason, StopReason::Stop);
    assert_eq!(assistant_text(&second), "bridge:found it");
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "prompt").count(), 1);
    let listed = h.shared.entries().into_iter().find(|e| e["method"] == "bridgeTools").unwrap();
    assert_eq!(listed["names"], json!(["aiden_lookup"]));
    h.runtime.close().await;
}

/// ts: a host instruction refresh during a bridged tool rebuilds before its result reaches ACP
#[tokio::test]
async fn a_host_instruction_refresh_during_a_bridged_tool_rebuilds_before_its_result_reaches_acp() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let first = run_turn(
        &h,
        vec![user_message("bridge:aiden_lookup")],
        "chat-1",
        None,
        None,
        lookup_tools(),
        Some("INSTRUCTION_A"),
        None,
    )
    .await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let tr = tool_result_for(&first, "found it");
    let res = run_turn(
        &h,
        vec![user_message("bridge:aiden_lookup"), Message::Assistant(first), tr],
        "chat-1",
        None,
        None,
        lookup_tools(),
        Some("INSTRUCTION_B"),
        None,
    )
    .await;
    assert_eq!(res.stop_reason, StopReason::Stop);
    let prompts: Vec<Value> = h.shared.entries().into_iter().filter(|e| e["method"] == "prompt").collect();
    assert_eq!(prompts.len(), 2);
    assert_ne!(prompts[0]["sessionId"], prompts[1]["sessionId"]);
    assert!(prompts[1]["contextText"].as_str().unwrap().starts_with(&host_instructions("INSTRUCTION_B")));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "newSession").count(), 2);
    h.runtime.close().await;
}

/// ts: Stop cancels the agent's turn and reports an aborted message
#[tokio::test]
async fn stop_cancels_the_agents_turn_and_reports_an_aborted_message() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let rt = Arc::clone(&h.runtime);
    let pending = tokio::spawn(async move {
        let ctx = make_transcript(vec![user_message("slow")], Some("Be helpful."), Vec::new());
        let opts = SimpleStreamOptions { session_id: Some("chat-1".into()), ..Default::default() };
        let stream = rt.stream(&fake_flash(), ctx, opts, Some(c2));
        tokio::task::spawn_blocking(move || stream.result().unwrap()).await.unwrap()
    });
    h.shared.wait_for(|e| e["method"] == "prompt" && e["text"] == "slow").await;
    cancel.cancel();
    let res = pending.await.unwrap();
    assert_eq!(res.stop_reason, StopReason::Aborted);
    h.shared.wait_for(|e| e["method"] == "cancel").await;
    h.runtime.close().await;
}

/// ts: a crashed agent fails the turn, and the next turn starts a new process
#[tokio::test]
async fn a_crashed_agent_fails_the_turn_and_the_next_turn_starts_a_new_process() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let crashed = run_turn(&h, vec![user_message("crash")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(crashed.stop_reason, StopReason::Error);
    assert!(crashed.error_message.unwrap_or_default().contains("stopped unexpectedly"));
    let next = run_turn(&h, vec![user_message("echo:again")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(assistant_text(&next), "again");
    assert_eq!(h.launcher.launches.lock().unwrap().iter().filter(|(p, _)| *p == AcpLaunchPurpose::Chat).count(), 2);
    h.runtime.close().await;
}

/// ts: after a restart the chat resumes its saved agent session instead of rebuilding
#[tokio::test]
async fn after_a_restart_the_chat_resumes_its_saved_agent_session_instead_of_rebuilding() {
    let dir_td = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir_td.path()).unwrap();
    let shared = FakeAgentShared::new();
    let first = make_harness(Some(dir.clone()), Some(shared.clone()), AcpRuntimeOptions::default(), None);
    let _r1 = first.hosts.register(RecordingHost::new("chat-1", &dir.to_string_lossy()));
    let reply = run_turn(&first, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), None, None).await;
    first.runtime.close().await;

    let second = make_harness(Some(dir.clone()), Some(shared.clone()), AcpRuntimeOptions::default(), None);
    let host2 = RecordingHost::new("chat-1", &dir.to_string_lossy());
    let _r2 = second.hosts.register(host2.clone());
    let res = run_turn(
        &second,
        vec![user_message("echo:one"), Message::Assistant(reply), user_message("history")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&res), "prompts:2");
    assert!(shared.entries().iter().any(|e| e["method"] == "resumeSession" && e["known"] == true));
    assert_eq!(host2.notices.lock().unwrap().len(), 0);
    second.runtime.close().await;
}

/// ts: sessions closed mid-turn are not resumed, so the interrupted prompt is never sent to them again
#[tokio::test]
async fn sessions_closed_mid_turn_are_not_resumed_so_the_interrupted_prompt_is_never_sent_to_them_again() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let reply = run_turn(&h, vec![user_message("echo:one")], "chat-1", None, None, Vec::new(), None, None).await;
    assert!(h.store.get("chat-1").is_some());

    let rt = Arc::clone(&h.runtime);
    let reply_c = reply.clone();
    let interrupted = tokio::spawn(async move {
        let ctx = make_transcript(
            vec![user_message("echo:one"), Message::Assistant(reply_c), user_message("slow")],
            Some("Be helpful."),
            Vec::new(),
        );
        let opts = SimpleStreamOptions { session_id: Some("chat-1".into()), ..Default::default() };
        let stream = rt.stream(&fake_flash(), ctx, opts, None);
        tokio::task::spawn_blocking(move || stream.result().unwrap()).await.unwrap()
    });
    h.shared.wait_for(|e| e["method"] == "prompt" && e["text"] == "slow").await;
    h.runtime.close_sessions().await;
    assert_ne!(interrupted.await.unwrap().stop_reason, StopReason::Stop);
    assert!(h.store.get("chat-1").is_none());

    let _ = run_turn(
        &h,
        vec![user_message("echo:one"), Message::Assistant(reply), user_message("slow"), user_message("history")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    let entries = h.shared.entries();
    let slow = entries.iter().find(|e| e["method"] == "prompt" && e["text"] == "slow").unwrap();
    let prompts: Vec<&Value> = entries.iter().filter(|e| e["method"] == "prompt").collect();
    assert_eq!(entries.iter().filter(|e| e["method"] == "resumeSession").count(), 0);
    assert_ne!(prompts.last().unwrap()["sessionId"], slow["sessionId"]);
    h.runtime.close().await;
}

/// ts: at most the configured number of idle sessions stay alive
#[tokio::test]
async fn at_most_the_configured_number_of_idle_sessions_stay_alive() {
    let h = make_harness(None, None, AcpRuntimeOptions { max_live_sessions: 1, ..Default::default() }, None);
    let _ra = h.hosts.register(RecordingHost::new("chat-a", &h.dir.to_string_lossy()));
    let _rb = h.hosts.register(RecordingHost::new("chat-b", &h.dir.to_string_lossy()));
    let _ = run_turn(&h, vec![user_message("echo:a")], "chat-a", None, None, Vec::new(), None, None).await;
    let _ = run_turn(&h, vec![user_message("echo:b")], "chat-b", None, None, Vec::new(), None, None).await;
    assert_eq!(h.runtime.live_count(), 1);
    assert_eq!(h.launcher.processes.lock().unwrap().iter().filter(|p| p.alive()).count(), 1);
    h.runtime.close().await;
}

/// ts: a message sent mid-turn is answered in the same turn, then not repeated
#[tokio::test]
async fn a_message_sent_mid_turn_is_answered_in_the_same_turn_then_not_repeated() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let first =
        run_turn(&h, vec![user_message("bridge:aiden_lookup")], "chat-1", None, None, lookup_tools(), None, None).await;
    let tr = tool_result_for(&first, "found it");
    let steer = user_message("echo:steer this way");
    let second = run_turn(
        &h,
        vec![user_message("bridge:aiden_lookup"), Message::Assistant(first.clone()), tr.clone(), steer.clone()],
        "chat-1",
        None,
        None,
        lookup_tools(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&second), "bridge:found itsteer this way");
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "prompt").count(), 2);

    let third = run_turn(
        &h,
        vec![
            user_message("bridge:aiden_lookup"),
            Message::Assistant(first),
            tr,
            steer,
            Message::Assistant(second),
            user_message("prompt-dump"),
        ],
        "chat-1",
        None,
        None,
        lookup_tools(),
        None,
        None,
    )
    .await;
    assert!(!assistant_text(&third).contains("steer this way"));
    h.runtime.close().await;
}

/// ts: a continuation stops when the folder's permission can no longer be enforced natively
#[tokio::test]
async fn a_continuation_stops_when_the_folders_permission_can_no_longer_be_enforced_natively() {
    let def = FakeDefinition {
        native_mode_override: Some(Arc::new(|perm| {
            Some(if perm == AcpHostPermission::Full { "yolo" } else { "unsupported-mode" }.to_owned())
        })),
        ..Default::default()
    };
    let h = make_harness(None, None, AcpRuntimeOptions::default(), Some(def));
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    *host.current_permission.lock().unwrap() = AcpHostPermission::Full;
    let _reg = h.hosts.register(host.clone());
    let first =
        run_turn(&h, vec![user_message("bridge:aiden_lookup")], "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    *host.current_permission.lock().unwrap() = AcpHostPermission::Ask;
    let tr = tool_result_for(&first, "x");
    let second = run_turn(
        &h,
        vec![user_message("bridge:aiden_lookup"), Message::Assistant(first), tr],
        "chat-1",
        None,
        None,
        lookup_tools(),
        None,
        None,
    )
    .await;
    assert_eq!(second.stop_reason, StopReason::Error);
    assert!(second.error_message.unwrap_or_default().contains("approval mode"));
    h.shared.wait_for(|e| e["method"] == "cancel").await;
    h.runtime.close().await;
}

/// ts: a bridged call that arrives after the stream ended is shown on the next stream
#[tokio::test]
async fn a_bridged_call_that_arrives_after_the_stream_ended_is_shown_on_the_next_stream() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let mut messages = vec![user_message("bridge-late:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    let tr1 = tool_result_for(&first, "one");
    messages.push(Message::Assistant(first));
    messages.push(tr1);
    let second = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::ToolUse);
    let tr2 = tool_result_for(&second, "two");
    messages.push(Message::Assistant(second));
    messages.push(tr2);
    let third = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(assistant_text(&third), "bridge-late:one,two");
    assert_eq!(h.launcher.launches.lock().unwrap().len(), 1);
    h.runtime.close().await;
}

/// ts: a tool result arriving after the agent gave up does not hang the next stream
#[tokio::test]
async fn a_tool_result_arriving_after_the_agent_gave_up_does_not_hang_the_next_stream() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let mut messages = vec![user_message("bridge-abandon:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let tr = tool_result_for(&first, "late");
    messages.push(Message::Assistant(first));
    messages.push(tr);
    let second = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::Stop);
    h.runtime.close().await;
}

/// ts: after a clean Stop the same agent session continues
#[tokio::test]
async fn after_a_clean_stop_the_same_agent_session_continues() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let rt = Arc::clone(&h.runtime);
    let pending = tokio::spawn(async move {
        let ctx = make_transcript(vec![user_message("slow")], Some("Be helpful."), Vec::new());
        let opts = SimpleStreamOptions { session_id: Some("chat-1".into()), ..Default::default() };
        let stream = rt.stream(&fake_flash(), ctx, opts, Some(c2));
        tokio::task::spawn_blocking(move || stream.result().unwrap()).await.unwrap()
    });
    h.shared.wait_for(|e| e["method"] == "prompt" && e["text"] == "slow").await;
    cancel.cancel();
    let stopped = pending.await.unwrap();
    assert_eq!(stopped.stop_reason, StopReason::Aborted);
    let next = run_turn(
        &h,
        vec![user_message("slow"), Message::Assistant(stopped), user_message("history")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&next), "prompts:2");
    assert_eq!(h.launcher.launches.lock().unwrap().len(), 1);
    h.runtime.close().await;
}

/// ts: sessions started at the same time evict an idle one instead of exceeding the limit
#[tokio::test]
async fn sessions_started_at_the_same_time_evict_an_idle_one_instead_of_exceeding_the_limit() {
    let h = make_harness(None, None, AcpRuntimeOptions { max_live_sessions: 2, ..Default::default() }, None);
    let _ra = h.hosts.register(RecordingHost::new("chat-a", &h.dir.to_string_lossy()));
    let _rb = h.hosts.register(RecordingHost::new("chat-b", &h.dir.to_string_lossy()));
    let _rc = h.hosts.register(RecordingHost::new("chat-c", &h.dir.to_string_lossy()));
    let _ = run_turn(&h, vec![user_message("echo:a")], "chat-a", None, None, Vec::new(), None, None).await;
    let (_, _) = tokio::join!(
        run_turn(&h, vec![user_message("echo:b")], "chat-b", None, None, Vec::new(), None, None),
        run_turn(&h, vec![user_message("echo:c")], "chat-c", None, None, Vec::new(), None, None)
    );
    assert_eq!(h.runtime.live_count(), 2);
    assert_eq!(h.launcher.processes.lock().unwrap().iter().filter(|p| p.alive()).count(), 2);
    h.runtime.close().await;
}

/// ts: eviction never closes a session that is mid-turn
#[tokio::test]
async fn eviction_never_closes_a_session_that_is_mid_turn() {
    let h = make_harness(None, None, AcpRuntimeOptions { max_live_sessions: 1, ..Default::default() }, None);
    let _ra = h.hosts.register(RecordingHost::new("chat-a", &h.dir.to_string_lossy()));
    let _rb = h.hosts.register(RecordingHost::new("chat-b", &h.dir.to_string_lossy()));
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let rt = Arc::clone(&h.runtime);
    let busy = tokio::spawn(async move {
        let ctx = make_transcript(vec![user_message("slow")], Some("Be helpful."), Vec::new());
        let opts = SimpleStreamOptions { session_id: Some("chat-a".into()), ..Default::default() };
        let stream = rt.stream(&fake_flash(), ctx, opts, Some(c2));
        tokio::task::spawn_blocking(move || stream.result().unwrap()).await.unwrap()
    });
    h.shared.wait_for(|e| e["method"] == "prompt" && e["text"] == "slow").await;
    let _ = run_turn(&h, vec![user_message("echo:b")], "chat-b", None, None, Vec::new(), None, None).await;
    assert_eq!(h.runtime.live_count(), 2);
    cancel.cancel();
    assert_eq!(busy.await.unwrap().stop_reason, StopReason::Aborted);
    h.runtime.close().await;
}

/// ts: writes the user did not approve are refused in Ask, and every write is refused when read-only
#[tokio::test]
async fn writes_the_user_did_not_approve_are_refused_in_ask_and_every_write_is_refused_when_read_only() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let file = h.dir.join("notes.txt");
    std::fs::write(&file, "old line\n").unwrap();
    let host = RecordingHost::new("chat-1", &h.dir.to_string_lossy());
    let _reg = h.hosts.register(host.clone());
    let w_cmd = format!("write:{}", file.display());
    let asked = run_turn(&h, vec![user_message(&w_cmd)], "chat-1", None, None, Vec::new(), None, None).await;
    assert!(assistant_text(&asked).starts_with("write refused:"));
    *host.current_permission.lock().unwrap() = AcpHostPermission::ReadOnly;
    let ro = run_turn(
        &h,
        vec![user_message(&w_cmd), Message::Assistant(asked.clone()), user_message(&w_cmd)],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert!(assistant_text(&ro).starts_with("write refused:"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old line\n");
    *host.current_permission.lock().unwrap() = AcpHostPermission::Full;
    let full = run_turn(
        &h,
        vec![
            user_message(&w_cmd),
            Message::Assistant(asked),
            user_message(&w_cmd),
            Message::Assistant(ro),
            user_message(&w_cmd),
        ],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&full), "wrote");
    h.runtime.close().await;
}

/// ts: a message sent mid-turn stays owed across further tool calls and is answered
#[tokio::test]
async fn a_message_sent_mid_turn_stays_owed_across_further_tool_calls_and_is_answered() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let mut messages = vec![user_message("bridge-late:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    let tr1 = tool_result_for(&first, "one");
    messages.push(Message::Assistant(first));
    messages.push(tr1);
    messages.push(user_message("echo:STEER"));
    let second = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::ToolUse);
    let tr2 = tool_result_for(&second, "two");
    messages.push(Message::Assistant(second));
    messages.push(tr2);
    let third = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert!(assistant_text(&third).ends_with("STEER"));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "prompt").count(), 2);
    h.runtime.close().await;
}

/// ts: text the agent streams after Stop never appears in the next reply
#[tokio::test]
async fn text_the_agent_streams_after_stop_never_appears_in_the_next_reply() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let rt = Arc::clone(&h.runtime);
    let pending = tokio::spawn(async move {
        let ctx = make_transcript(vec![user_message("slow")], Some("Be helpful."), Vec::new());
        let opts = SimpleStreamOptions { session_id: Some("chat-1".into()), ..Default::default() };
        let stream = rt.stream(&fake_flash(), ctx, opts, Some(c2));
        tokio::task::spawn_blocking(move || stream.result().unwrap()).await.unwrap()
    });
    h.shared.wait_for(|e| e["method"] == "prompt" && e["text"] == "slow").await;
    cancel.cancel();
    let stopped = pending.await.unwrap();
    let next = run_turn(
        &h,
        vec![user_message("slow"), Message::Assistant(stopped), user_message("echo:fresh")],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&next), "fresh");
    h.runtime.close().await;
}

/// ts: a message owed when the turn is stopped is delivered exactly once by the next turn
#[tokio::test]
async fn a_message_owed_when_the_turn_is_stopped_is_delivered_exactly_once_by_the_next_turn() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let mut messages = vec![user_message("bridge-late:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    let tr1 = tool_result_for(&first, "one");
    messages.push(Message::Assistant(first));
    messages.push(tr1);
    messages.push(user_message("echo:STEER"));
    let second = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::ToolUse);
    messages.push(Message::Assistant(second));
    messages.push(user_message("prompt-dump"));
    let third = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    let body = assistant_text(&third);
    assert_eq!(body.matches("STEER").count(), 1, "{body}");
    h.runtime.close().await;
}

/// ts: signing out stops every agent process and refuses new ones until it finishes
#[tokio::test]
async fn signing_out_stops_every_agent_process_and_refuses_new_ones_until_it_finishes() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let _ = run_turn(&h, vec![user_message("echo:before")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(h.runtime.live_count(), 1);
    let guard = h.runtime.close_admission().await;
    assert_eq!(h.runtime.live_count(), 0);
    assert!(h.launcher.processes.lock().unwrap().iter().all(|p| !p.alive()));
    let refused = run_turn(&h, vec![user_message("echo:during")], "chat-1", None, None, Vec::new(), None, None).await;
    assert!(refused.error_message.unwrap_or_default().contains("signing out"));
    assert!(
        h.runtime.discover_models(&h.dir.to_string_lossy(), None).await.unwrap_err().message.contains("signing out")
    );
    guard.reopen();
    let after = run_turn(&h, vec![user_message("echo:after")], "chat-1", None, None, Vec::new(), None, None).await;
    assert_eq!(assistant_text(&after), "after");
    h.runtime.close().await;
}

/// ts: a bridged tool that outlives its timeout ends the agent's turn cleanly; its late result starts a fresh prompt
#[tokio::test]
async fn a_bridged_tool_that_outlives_its_timeout_ends_the_agents_turn_cleanly_its_late_result_starts_a_fresh_prompt() {
    let h = make_harness(None, None, AcpRuntimeOptions { tool_timeout_ms: 200, ..Default::default() }, None);
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let mut messages = vec![user_message("bridge:aiden_lookup")];
    let first = run_turn(&h, messages.clone(), "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(first.stop_reason, StopReason::ToolUse);
    h.shared.wait_for(|e| e["method"] == "cancel").await;
    let tr = tool_result_for(&first, "late result");
    messages.push(Message::Assistant(first));
    messages.push(tr);
    let second = run_turn(&h, messages, "chat-1", None, None, lookup_tools(), None, None).await;
    assert_eq!(second.stop_reason, StopReason::Stop);
    assert!(!assistant_text(&second).contains("did not finish in time"));
    assert_eq!(h.shared.entries().iter().filter(|e| e["method"] == "prompt").count(), 2);
    h.runtime.close().await;
}

/// ts: sign-out waits for a catalog launch that was still starting and stops it
#[tokio::test]
async fn sign_out_waits_for_a_catalog_launch_that_was_still_starting_and_stops_it() {
    let dir_td = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir_td.path()).unwrap();
    let gate = Arc::new(Notify::new());
    let mut launcher = FakeLauncher::new(FakeAgentShared::new());
    launcher.launch_gate = Some(Arc::clone(&gate));
    let launcher = Arc::new(launcher);
    let runtime = AcpHarnessRuntime::new(
        Arc::new(FakeDefinition::default()),
        Arc::clone(&launcher) as Arc<dyn aiden_acp::launcher::AcpProcessLauncher>,
        AcpHostRegistry::new(),
        Arc::new(AcpSessionStore::new(dir.join("s.json"), None)),
        AcpRuntimeOptions::default(),
    );
    let rt_disc = Arc::clone(&runtime);
    let dir_s = dir.to_string_lossy().into_owned();
    let discovery = tokio::spawn(async move { rt_disc.discover_models(&dir_s, None).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let rt_close = Arc::clone(&runtime);
    let closing = tokio::spawn(async move {
        let guard = rt_close.close_admission().await;
        guard.reopen();
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    gate.notify_waiters();
    closing.await.unwrap();
    assert!(launcher.processes.lock().unwrap().len() <= 1);
    assert!(launcher.processes.lock().unwrap().iter().all(|p| !p.alive()));
    assert!(discovery.await.unwrap().unwrap_err().message.contains("signing out"));
    runtime.close().await;
}

/// ts: closing the runtime at quit stops a catalog run whose agent never answers
#[tokio::test]
async fn closing_the_runtime_at_quit_stops_a_catalog_run_whose_agent_never_answers() {
    let dir_td = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir_td.path()).unwrap();
    let mut launcher = FakeLauncher::new(FakeAgentShared::new());
    launcher.silent = true;
    let launcher = Arc::new(launcher);
    let runtime = AcpHarnessRuntime::new(
        Arc::new(FakeDefinition::default()),
        Arc::clone(&launcher) as Arc<dyn aiden_acp::launcher::AcpProcessLauncher>,
        AcpHostRegistry::new(),
        Arc::new(AcpSessionStore::new(dir.join("s.json"), None)),
        AcpRuntimeOptions::default(),
    );
    let rt_disc = Arc::clone(&runtime);
    let dir_s = dir.to_string_lossy().into_owned();
    let discovery = tokio::spawn(async move { rt_disc.discover_models(&dir_s, None).await });
    tokio::time::sleep(Duration::from_millis(80)).await;
    runtime.close().await;
    assert_eq!(launcher.processes.lock().unwrap().len(), 1);
    assert!(!launcher.processes.lock().unwrap()[0].alive());
    let settled = tokio::time::timeout(Duration::from_secs(3), discovery).await.expect("settled").unwrap();
    assert!(settled.is_err());
}

/// ts: an idle agent between turns cannot read the chat's files
#[tokio::test]
async fn an_idle_agent_between_turns_cannot_read_the_chats_files() {
    let h = make_harness(None, None, AcpRuntimeOptions::default(), None);
    let file = h.dir.join("notes.txt");
    std::fs::write(&file, "private").unwrap();
    let _reg = h.hosts.register(RecordingHost::new("chat-1", &h.dir.to_string_lossy()));
    let reply = run_turn(
        &h,
        vec![user_message(&format!("read-later:{}", file.display()))],
        "chat-1",
        None,
        None,
        Vec::new(),
        None,
        None,
    )
    .await;
    assert_eq!(assistant_text(&reply), "scheduled");
    h.shared.wait_for(|e| e["method"] == "lateRead").await;
    let entry = h.shared.entries().into_iter().find(|e| e["method"] == "lateRead").unwrap();
    assert_eq!(entry["ok"], false);
    h.runtime.close().await;
}

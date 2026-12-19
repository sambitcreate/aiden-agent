//! port-of: packages/cli/tests/daemon-turns.test.mjs

use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::types::{Context, Message, MessageContent, Model, SimpleStreamOptions, StopReason, UserMessage};
use aiden_server::daemon_turns::{
    CliAgentSession, CliModelRuntime, DaemonApprovalDecision, DaemonSessionWarming, ProviderAuthPort,
    ScheduledInferenceTask, SessionPipelinePort, WorkspaceAccess, access_for, access_for_workspace,
    assert_canonical_directory_identity, atomic_json, capture_canonical_directory_identity, daemon_settings_manager,
    run_scheduled_inference, run_subagent_worker, subagent_worker_settings_manager, workspace_command,
};

type AuthResolveFn = Arc<dyn Fn(&str, Option<&str>) -> Result<Option<String>, String> + Send + Sync>;
type AdvisorPayloadFn = Arc<dyn Fn(&Value, &Model) -> Option<Value> + Send + Sync>;

struct ClosureAuthPort(AuthResolveFn);
impl ProviderAuthPort for ClosureAuthPort {
    fn resolve_api_key(&self, provider_id: &str, configured_key: Option<&str>) -> Result<Option<String>, String> {
        (self.0)(provider_id, configured_key)
    }
}

#[derive(Default)]
struct TestSessionPipeline {
    on_convert: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    on_before_req: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    on_advisor_payload: Option<AdvisorPayloadFn>,
    compact_called: Option<Arc<AtomicBool>>,
}

impl SessionPipelinePort for TestSessionPipeline {
    fn convert_to_llm(&self, messages: &[Message]) -> Result<Vec<Message>, String> {
        if let Some(cb) = &self.on_convert {
            cb()?;
        }
        Ok(messages.to_vec())
    }
    fn before_provider_request(&self, _payload: &Value, _model: &Model) -> Result<Option<Value>, String> {
        if let Some(cb) = &self.on_before_req {
            cb()?;
        }
        Ok(None)
    }
    fn advisor_on_payload(&self, payload: &Value, model: &Model) -> Option<Value> {
        self.on_advisor_payload.as_ref().and_then(|cb| cb(payload, model))
    }
    fn before_compact(&self) -> Result<(), String> {
        if let Some(flag) = &self.compact_called {
            flag.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

use super::support::{
    BeginTurnOpts, SeparatedFixture, anthropic_reply, anthropic_reply_at_context, begin_turn, call_tool, reply,
    reply_at_context,
};

/// ts: none workspaces omit workspace AGENTS.md, keep global AGENTS.md, block list_dir across symlink relocation, and run when deleted
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn none_workspaces_omit_workspace_agents_md_keep_global_block_list_dir_and_run_when_deleted() {
    let f = SeparatedFixture::new(false, None);
    let canary = "DOTENV_CANARY_NONE_WORKSPACE_9812";
    std::fs::write(f.ws_dir.join(".env"), format!("API_KEY={canary}\n")).unwrap();
    std::fs::write(f.ws_dir.join("visible.txt"), "workspace-secret-listing").unwrap();
    symlink(".env", f.ws_dir.join("AGENTS.md")).unwrap();
    std::fs::write(f.agent_dir.join("AGENTS.md"), "Global rule: stay concise.").unwrap();

    let ws_str = f.ws_dir.to_string_lossy().into_owned();
    let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
    workspace_command(&f.agent_dir, &["access", &workspace.id, "none"]).unwrap();
    assert_eq!(access_for(&f.agent_dir, &f.ws_dir), WorkspaceAccess::None);
    assert_eq!(access_for_workspace(&f.agent_dir, &workspace.id), WorkspaceAccess::None);

    f.server.push_step(reply("First answer"));
    let first =
        begin_turn(&f.daemon, &workspace, &f.provider_id, "none-turn-1", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("none-turn-1").await;
    assert_eq!(first.owner.of("chat:error").len(), 0);
    assert_eq!(first.owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("First answer"));
    let first_payload = aiden_json::to_string(&f.server.request_bodies()[0]);
    assert!(!first_payload.contains(canary));
    assert!(first_payload.contains("Global rule: stay concise."));

    std::fs::rename(&f.ws_dir, &f.relocated_dir).unwrap();
    symlink(&f.relocated_dir, &f.ws_dir).unwrap();
    assert_eq!(access_for(&f.agent_dir, &f.ws_dir), WorkspaceAccess::None);
    assert_eq!(access_for_workspace(&f.agent_dir, &workspace.id), WorkspaceAccess::None);

    f.server.push_step(call_tool("list_dir", json!({ "path": "." })));
    f.server.push_step(reply("Second answer"));
    let second =
        begin_turn(&f.daemon, &workspace, &f.provider_id, "none-turn-2", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("none-turn-2").await;
    assert_eq!(second.owner.of("chat:approval").len(), 0);
    assert_eq!(second.owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("Second answer"));
    let all_payloads = aiden_json::to_string(&Value::Array(f.server.request_bodies()));
    assert!(!all_payloads.contains(canary));
    assert!(!all_payloads.contains("workspace-secret-listing"));

    std::fs::remove_file(&f.ws_dir).unwrap();
    std::fs::remove_dir_all(&f.relocated_dir).unwrap();
    assert_eq!(access_for(&f.agent_dir, &f.ws_dir), WorkspaceAccess::None);

    f.server.push_step(reply("Deleted folder answer"));
    let third =
        begin_turn(&f.daemon, &workspace, &f.provider_id, "none-turn-deleted", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("none-turn-deleted").await;
    assert_eq!(third.owner.of("chat:error").len(), 0);
    assert_eq!(third.owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("Deleted folder answer"));
    f.daemon.stop().await;
}

/// ts: symlinked and hard-linked AGENTS.md fail closed in ask, full, and runScheduledInference while regular AGENTS.md loads
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn symlinked_and_hard_linked_agents_md_fail_closed_while_regular_agents_md_loads() {
    let f = SeparatedFixture::new(false, None);
    let canary = "DOTENV_CANARY_LINKED_AGENTS_7731";
    std::fs::write(f.ws_dir.join(".env"), format!("TOKEN={canary}\n")).unwrap();
    symlink(".env", f.ws_dir.join("AGENTS.md")).unwrap();

    let ws_str = f.ws_dir.to_string_lossy().into_owned();
    let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
    let task = ScheduledInferenceTask {
        id: "sched-agents".to_owned(),
        prompt: "Summarize status".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        ..ScheduledInferenceTask::default()
    };

    for tier in ["ask", "full"] {
        workspace_command(&f.agent_dir, &["access", &workspace.id, tier]).unwrap();
        let cid = format!("symlink-{tier}");
        let turn = begin_turn(&f.daemon, &workspace, &f.provider_id, &cid, BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle(&cid).await;
        assert_eq!(turn.owner.of("chat:done").len(), 0);
        assert_eq!(turn.owner.of("chat:error").len(), 1);
        let errs = turn.owner.of("chat:error");
        let msg = errs[0].get("message").and_then(Value::as_str).unwrap();
        assert!(msg.contains("regular file with exactly one link"), "{msg}");
        assert_eq!(f.server.request_count(), 0);
    }

    let sched_err = run_scheduled_inference(&f.agent_dir, &f.ws_dir, &task).await.unwrap_err();
    assert!(sched_err.contains("regular file with exactly one link"), "{sched_err}");
    assert_eq!(f.server.request_count(), 0);

    std::fs::remove_file(f.ws_dir.join("AGENTS.md")).unwrap();
    std::fs::hard_link(f.ws_dir.join(".env"), f.ws_dir.join("AGENTS.md")).unwrap();
    let hard =
        begin_turn(&f.daemon, &workspace, &f.provider_id, "hardlink-full", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("hardlink-full").await;
    assert_eq!(hard.owner.of("chat:error").len(), 1);
    assert!(
        hard.owner.of("chat:error")[0]
            .get("message")
            .and_then(Value::as_str)
            .unwrap()
            .contains("regular file with exactly one link")
    );
    let sched_hard_err = run_scheduled_inference(&f.agent_dir, &f.ws_dir, &task).await.unwrap_err();
    assert!(sched_hard_err.contains("regular file with exactly one link"), "{sched_hard_err}");
    assert_eq!(f.server.request_count(), 0);

    std::fs::remove_file(f.ws_dir.join("AGENTS.md")).unwrap();
    std::fs::write(f.ws_dir.join("AGENTS.md"), "Workspace rule: prefer pure functions.").unwrap();
    std::fs::write(f.agent_dir.join("AGENTS.md"), "Global rule: verify edge cases.").unwrap();

    for tier in ["ask", "full"] {
        workspace_command(&f.agent_dir, &["access", &workspace.id, tier]).unwrap();
        f.server.push_step(reply(&format!("Loaded {tier}")));
        let cid = format!("regular-{tier}");
        let turn = begin_turn(&f.daemon, &workspace, &f.provider_id, &cid, BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle(&cid).await;
        assert_eq!(turn.owner.of("chat:error").len(), 0);
        assert_eq!(
            turn.owner.of("chat:done")[0].get("content").and_then(Value::as_str),
            Some(format!("Loaded {tier}").as_str())
        );
        let payload = aiden_json::to_string(f.server.request_bodies().last().unwrap());
        assert!(payload.contains("Workspace rule: prefer pure functions."));
        assert!(payload.contains("Global rule: verify edge cases."));
        assert!(!payload.contains(canary));
    }

    f.server.push_step(reply("Scheduled regular answer"));
    let sched_out = run_scheduled_inference(&f.agent_dir, &f.ws_dir, &task).await.unwrap();
    assert_eq!(sched_out, "Scheduled regular answer");
    let sched_payload = aiden_json::to_string(f.server.request_bodies().last().unwrap());
    assert!(sched_payload.contains("Workspace rule: prefer pure functions."));
    assert!(sched_payload.contains("Global rule: verify edge cases."));
    assert!(!sched_payload.contains(canary));
    f.daemon.stop().await;
}

/// ts: workspace .aiden settings stay untrusted and subagent-worker ignores workspace AGENTS.md and .aiden prompts
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_aiden_settings_stay_untrusted_and_subagent_worker_ignores_workspace_prompts() {
    let f = SeparatedFixture::new(false, None);
    let dotenv_canary = "SUBAGENT_DOTENV_CANARY_4419";
    let system_canary = "UNTRUSTED_PROJECT_SYSTEM_CANARY_4419";
    let append_canary = "UNTRUSTED_PROJECT_APPEND_CANARY_4419";

    std::fs::create_dir_all(f.ws_dir.join(".aiden")).unwrap();
    std::fs::write(
        f.ws_dir.join(".aiden").join("settings.json"),
        aiden_json::to_string(&json!({ "packages": ["npm:untrusted-workspace-pkg"] })),
    )
    .unwrap();
    std::fs::write(f.ws_dir.join(".aiden").join("SYSTEM.md"), system_canary).unwrap();
    std::fs::write(f.ws_dir.join(".aiden").join("APPEND_SYSTEM.md"), append_canary).unwrap();
    std::fs::write(f.ws_dir.join("AGENTS.md"), "Regular workspace instruction.").unwrap();

    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    assert!(
        daemon_settings_manager(
            &f.ws_dir,
            &f.agent_dir,
            DaemonSessionWarming { attended: true, long_retention: false },
            &env
        )
        .get_packages()
        .is_empty()
    );
    assert!(subagent_worker_settings_manager(&f.ws_dir, &f.agent_dir, &env).get_packages().is_empty());

    let ws_str = f.ws_dir.to_string_lossy().into_owned();
    let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
    workspace_command(&f.agent_dir, &["access", &workspace.id, "full"]).unwrap();
    f.server.push_step(reply("Checked"));
    let turn =
        begin_turn(&f.daemon, &workspace, &f.provider_id, "untrusted-project-settings", BeginTurnOpts::default())
            .await
            .unwrap();
    f.daemon.wait_for_chat_idle("untrusted-project-settings").await;
    assert_eq!(turn.owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("Checked"));
    let chat_payload = aiden_json::to_string(f.server.request_bodies().last().unwrap());
    assert!(!chat_payload.contains(system_canary));
    assert!(!chat_payload.contains(append_canary));

    std::fs::remove_file(f.ws_dir.join("AGENTS.md")).unwrap();
    std::fs::write(f.ws_dir.join(".env"), format!("SECRET={dotenv_canary}\n")).unwrap();
    symlink(".env", f.ws_dir.join("AGENTS.md")).unwrap();

    f.server.push_step(reply("Child finished"));
    let child_out = run_subagent_worker(
        &f.agent_dir,
        &f.ws_dir,
        "cli-test",
        "test",
        "Inspect",
        "Trusted parent system prompt.",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(child_out, "Child finished");
    let worker_payload = aiden_json::to_string(f.server.request_bodies().last().unwrap());
    assert!(worker_payload.contains("Trusted parent system prompt."));
    assert!(!worker_payload.contains(dotenv_canary));
    assert!(!worker_payload.contains(system_canary));
    assert!(!worker_payload.contains(append_canary));
    f.daemon.stop().await;
}

/// ts: relocating an active workspace behind a symlink mid-turn blocks tools and aborts before the next provider request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relocating_an_active_workspace_behind_a_symlink_mid_turn_blocks_tools_and_aborts() {
    let f = SeparatedFixture::new(false, None);
    std::fs::write(f.ws_dir.join("visible.txt"), "do-not-expose").unwrap();
    let ws_str = f.ws_dir.to_string_lossy().into_owned();
    let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
    workspace_command(&f.agent_dir, &["access", &workspace.id, "ask"]).unwrap();

    f.server.push_step(call_tool("list_dir", json!({ "path": "." })));
    f.server.push_step(reply("Unreached"));
    let turn =
        begin_turn(&f.daemon, &workspace, &f.provider_id, "mid-turn-relocate", BeginTurnOpts::default()).await.unwrap();
    let approval = turn.owner.next("chat:approval").await;
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap().to_owned();

    std::fs::rename(&f.ws_dir, &f.relocated_dir).unwrap();
    symlink(&f.relocated_dir, &f.ws_dir).unwrap();
    assert_eq!(access_for(&f.agent_dir, &f.ws_dir), WorkspaceAccess::None);
    assert_eq!(access_for_workspace(&f.agent_dir, &workspace.id), WorkspaceAccess::None);

    assert!(f.daemon.approve(&approval_id, DaemonApprovalDecision::Allow, &turn.owner.document_id));
    f.daemon.wait_for_chat_idle("mid-turn-relocate").await;
    assert_eq!(
        turn.owner
            .of("chat:tool")
            .into_iter()
            .filter(|e| e.get("phase").and_then(Value::as_str) == Some("result"))
            .count(),
        0
    );
    assert_eq!(f.server.request_count(), 1);
    assert_eq!(turn.owner.of("chat:error").len(), 1);
    assert!(!aiden_json::to_string(&Value::Array(f.server.request_bodies())).contains("do-not-expose"));
    f.daemon.stop().await;
}

/// ts: relocating a workspace after transformContext during request preparation blocks provider dispatch
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relocating_a_workspace_after_transform_context_during_request_preparation_blocks_provider_dispatch() {
    for stage in ["convertToLlm", "getAuth", "onPayload"] {
        let f = SeparatedFixture::new(false, None);
        let runtime = CliModelRuntime::open(&f.agent_dir).unwrap();
        let (model, api_key) = runtime.get_model("cli-test", "test").unwrap();
        let pinned = capture_canonical_directory_identity(&f.ws_dir, true).unwrap();
        let pinned_c = pinned.clone();
        let authority = Arc::new(move || assert_canonical_directory_identity(&pinned_c));

        let relocated = Arc::new(AtomicBool::new(false));
        let rel_flag = Arc::clone(&relocated);
        let ws_p = f.ws_dir.clone();
        let rel_p = f.relocated_dir.clone();
        let relocate: Arc<dyn Fn() -> Result<(), String> + Send + Sync> = Arc::new(move || -> Result<(), String> {
            if !rel_flag.swap(true, Ordering::SeqCst) {
                std::fs::rename(&ws_p, &rel_p).map_err(|e| e.to_string())?;
                symlink(&rel_p, &ws_p).map_err(|e| e.to_string())?;
            }
            Ok(())
        });

        let mut pipeline = TestSessionPipeline::default();
        match stage {
            "convertToLlm" => pipeline.on_convert = Some(Arc::clone(&relocate)),
            "getAuth" => {
                let rel_auth = Arc::clone(&relocate);
                runtime.set_auth_port(Arc::new(ClosureAuthPort(Arc::new(move |_, key| {
                    rel_auth()?;
                    Ok(key.map(str::to_owned))
                }))));
            }
            "onPayload" => pipeline.on_before_req = Some(Arc::clone(&relocate)),
            _ => unreachable!(),
        }
        let mut session =
            CliAgentSession::with_pipeline(runtime.clone(), model, api_key, Some(authority), Arc::new(pipeline));

        session.prompt("Hello").await;
        assert!(relocated.load(Ordering::SeqCst), "stage={stage}");
        assert_eq!(f.server.request_count(), 0, "stage={stage}");
        let last = session.assistant_messages.last().unwrap();
        assert_eq!(last.stop_reason, StopReason::Error, "stage={stage}");
        let err = last.error_message.as_deref().unwrap_or("");
        assert!(
            err.contains("Workspace folder identity changed") || err.contains("AGENTS instruction root changed"),
            "stage={stage}: {err}"
        );
        f.daemon.stop().await;
    }
}

/// ts: relocating a workspace before daemon compaction cancels both cached-prefix and isolated compaction with no provider request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relocating_a_workspace_before_daemon_compaction_cancels_both_cached_prefix_and_isolated_compaction() {
    // 1. cached-prefix compaction path
    {
        let f = SeparatedFixture::new(true, Some(json!({ "name": "claude-test" })));
        atomic_json(&f.agent_dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
        let ws_str = f.ws_dir.to_string_lossy().into_owned();
        let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
        workspace_command(&f.agent_dir, &["access", &workspace.id, "full"]).unwrap();

        f.server.push_step(anthropic_reply("Hello."));
        let _ = begin_turn(&f.daemon, &workspace, &f.provider_id, "relocate-cached", BeginTurnOpts::default())
            .await
            .unwrap();
        f.daemon.wait_for_chat_idle("relocate-cached").await;

        let before = f.server.request_count();
        let ws_p = f.ws_dir.clone();
        let rel_p = f.relocated_dir.clone();
        f.server.push_step(Box::new(move |stream, body, headers| {
            std::fs::rename(&ws_p, &rel_p).unwrap();
            symlink(&rel_p, &ws_p).unwrap();
            anthropic_reply_at_context("Plenty.", 20_000)(stream, body, headers);
        }));
        f.server.push_step(anthropic_reply("## Goal\nUnreached summary."));
        let _ = begin_turn(
            &f.daemon,
            &workspace,
            &f.provider_id,
            "relocate-cached",
            BeginTurnOpts {
                stream_id: Some("stream-relocate-cached-2".to_owned()),
                text: "And again.".to_owned(),
                create: false,
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("relocate-cached").await;

        assert_eq!(f.server.request_count(), before + 1);
        assert!(f.daemon.compaction_summaries("relocate-cached").is_empty());
        f.daemon.stop().await;
    }

    // 2. isolated compaction path
    {
        let f = SeparatedFixture::new(false, None);
        atomic_json(&f.agent_dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
        let ws_str = f.ws_dir.to_string_lossy().into_owned();
        let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
        workspace_command(&f.agent_dir, &["access", &workspace.id, "full"]).unwrap();

        f.server.push_step(reply("Hello."));
        let _ = begin_turn(&f.daemon, &workspace, &f.provider_id, "relocate-isolated", BeginTurnOpts::default())
            .await
            .unwrap();
        f.daemon.wait_for_chat_idle("relocate-isolated").await;

        let before = f.server.request_count();
        let ws_p = f.ws_dir.clone();
        let rel_p = f.relocated_dir.clone();
        f.server.push_step(Box::new(move |stream, body, headers| {
            std::fs::rename(&ws_p, &rel_p).unwrap();
            symlink(&rel_p, &ws_p).unwrap();
            reply_at_context("Plenty.", 30_000)(stream, body, headers);
        }));
        f.server.push_step(reply("## Goal\nUnreached summary."));
        let _ = begin_turn(
            &f.daemon,
            &workspace,
            &f.provider_id,
            "relocate-isolated",
            BeginTurnOpts {
                stream_id: Some("stream-relocate-isolated-2".to_owned()),
                text: "And again.".to_owned(),
                create: false,
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("relocate-isolated").await;

        assert_eq!(f.server.request_count(), before + 1);
        assert!(f.daemon.compaction_summaries("relocate-isolated").is_empty());
        f.daemon.stop().await;
    }

    // 3. stream-dispatch guard blocks compaction during getAuth even without compactWithoutMemoryFacts assertAuthority
    {
        let f = SeparatedFixture::new(false, None);
        atomic_json(&f.agent_dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
        let runtime = CliModelRuntime::open(&f.agent_dir).unwrap();
        let (model, api_key) = runtime.get_model("cli-test", "test").unwrap();
        let pinned = capture_canonical_directory_identity(&f.ws_dir, true).unwrap();
        let authority = Arc::new(move || assert_canonical_directory_identity(&pinned));
        let compact_called = Arc::new(AtomicBool::new(false));
        let pipeline =
            Arc::new(TestSessionPipeline { compact_called: Some(Arc::clone(&compact_called)), ..Default::default() });
        let mut session = CliAgentSession::with_pipeline(runtime.clone(), model, api_key, Some(authority), pipeline);

        f.server.push_step(reply("First reply"));
        f.server.push_step(reply("Second reply"));
        session.prompt("First message").await;
        session.prompt("Second message").await;
        let before = f.server.request_count();

        let relocated_during_auth = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&relocated_during_auth);
        let ws_p = f.ws_dir.clone();
        let rel_p = f.relocated_dir.clone();
        runtime.set_auth_port(Arc::new(ClosureAuthPort(Arc::new(move |_, key| {
            if !flag.swap(true, Ordering::SeqCst) {
                std::fs::rename(&ws_p, &rel_p).map_err(|e| e.to_string())?;
                symlink(&rel_p, &ws_p).map_err(|e| e.to_string())?;
            }
            Ok(key.map(str::to_owned))
        }))));

        let err = session.compact().await.unwrap_err();
        assert!(err.contains("Compaction cancelled"), "{err}");
        assert!(compact_called.load(Ordering::SeqCst));
        assert!(relocated_during_auth.load(Ordering::SeqCst));
        assert_eq!(f.server.request_count(), before);
        f.daemon.stop().await;
    }
}

/// ts: relocating or revoking a workspace during Advisor request preparation blocks consultation dispatch
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relocating_or_revoking_a_workspace_during_advisor_request_preparation_blocks_consultation_dispatch() {
    // 1. Advisor control / getAuth / onPayload
    for mode in ["control", "getAuth", "onPayload"] {
        let f = SeparatedFixture::new(false, None);
        let runtime = CliModelRuntime::open(&f.agent_dir).unwrap();
        let (model, api_key) = runtime.get_model("cli-test", "test").unwrap();
        let pinned = capture_canonical_directory_identity(&f.ws_dir, true).unwrap();
        let authority = Arc::new(move || assert_canonical_directory_identity(&pinned));

        let relocated = Arc::new(AtomicBool::new(false));
        let rel_c = Arc::clone(&relocated);
        let ws_p = f.ws_dir.clone();
        let rel_p = f.relocated_dir.clone();
        let relocate = Arc::new(move || {
            if !rel_c.swap(true, Ordering::SeqCst) {
                std::fs::rename(&ws_p, &rel_p).unwrap();
                symlink(&rel_p, &ws_p).unwrap();
            }
        });

        let get_auth_calls = Arc::new(AtomicUsize::new(0));
        if mode == "getAuth" {
            let calls_c = Arc::clone(&get_auth_calls);
            let rel_fn = Arc::clone(&relocate);
            runtime.set_auth_port(Arc::new(ClosureAuthPort(Arc::new(move |_, key| {
                let n = calls_c.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 2 {
                    rel_fn();
                }
                Ok(key.map(str::to_owned))
            }))));
        }
        let advisor_payload_ran = Arc::new(AtomicBool::new(false));
        let mut pipeline = TestSessionPipeline::default();
        if mode == "onPayload" {
            let ran_c = Arc::clone(&advisor_payload_ran);
            let rel_fn = Arc::clone(&relocate);
            pipeline.on_advisor_payload = Some(Arc::new(move |_payload, _model| {
                ran_c.store(true, Ordering::SeqCst);
                rel_fn();
                None
            }));
        }
        let mut session =
            CliAgentSession::with_pipeline(runtime.clone(), model, api_key, Some(authority), Arc::new(pipeline))
                .with_advisor(true);

        f.server.push_step(call_tool("advisor", json!({ "providerId": "cli-test", "modelId": "test" })));
        f.server.push_step(reply("Advisor guidance: stay the course."));
        f.server.push_step(reply("Final answer after advisor review."));
        session.prompt("Please consult cli-test/test before answering.").await;

        if mode == "control" {
            assert_eq!(f.server.request_count(), 3);
            assert!(aiden_json::to_string(&f.server.request_bodies()[1]).contains("tool-free advisor"));
            f.daemon.stop().await;
            continue;
        }

        assert!(relocated.load(Ordering::SeqCst), "mode={mode}");
        if mode == "getAuth" {
            assert!(get_auth_calls.load(Ordering::SeqCst) >= 2);
        }
        if mode == "onPayload" {
            assert!(advisor_payload_ran.load(Ordering::SeqCst));
        }
        assert_eq!(f.server.request_count(), 1, "mode={mode}");
        assert!(!aiden_json::to_string(&Value::Array(f.server.request_bodies())).contains("tool-free advisor"));
        let last = session.assistant_messages.last().unwrap();
        assert_eq!(last.stop_reason, StopReason::Error);
        let err = last.error_message.as_deref().unwrap_or("");
        assert!(
            err.contains("Workspace folder identity changed") || err.contains("AGENTS instruction root changed"),
            "{err}"
        );
        f.daemon.stop().await;
    }

    // 2. extension runtime resolved via resolveRuntimeFromContext blocks caller transformHeaders and onPayload revocation
    for stage in ["transformHeaders", "onPayload"] {
        let f = SeparatedFixture::new(false, None);
        let runtime = CliModelRuntime::open(&f.agent_dir).unwrap();
        let pinned = capture_canonical_directory_identity(&f.ws_dir, true).unwrap();
        runtime.bind_authority(Arc::new(move || assert_canonical_directory_identity(&pinned)));
        let resolved = runtime.resolve_runtime_from_context("cli-test", "test").unwrap();

        let relocated = Arc::new(AtomicBool::new(false));
        let rel_c = Arc::clone(&relocated);
        let ws_p = f.ws_dir.clone();
        let rel_p = f.relocated_dir.clone();
        let relocate = Arc::new(move || {
            if !rel_c.swap(true, Ordering::SeqCst) {
                std::fs::rename(&ws_p, &rel_p).unwrap();
                symlink(&rel_p, &ws_p).unwrap();
            }
        });

        let context = Context {
            system_prompt: Some("tool-free advisor".to_owned()),
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Text("Review this.".to_owned()),
                timestamp: 1.0,
            })],
            tools: None,
        };
        let opts = SimpleStreamOptions { api_key: resolved.api_key.clone(), ..SimpleStreamOptions::default() };
        let res = if stage == "transformHeaders" {
            let rel_fn = Arc::clone(&relocate);
            resolved.stream_simple(
                &context,
                &opts,
                AbortHandle::new(),
                Some(&move |h| {
                    rel_fn();
                    Ok(h)
                }),
                None,
            )
        } else {
            let rel_fn = Arc::clone(&relocate);
            resolved.stream_simple(
                &context,
                &opts,
                AbortHandle::new(),
                None,
                Some(&move |_p, _m| {
                    rel_fn();
                    None
                }),
            )
        };
        assert!(relocated.load(Ordering::SeqCst), "stage={stage}");
        assert_eq!(f.server.request_count(), 0, "stage={stage}");
        let err = res.unwrap_err();
        assert!(err.contains("Workspace folder identity changed"), "stage={stage}: {err}");
        f.daemon.stop().await;
    }

    // 3. revoking workspace access during a daemon chat blocks Advisor consultation
    {
        let f = SeparatedFixture::new(false, None);
        let ws_str = f.ws_dir.to_string_lossy().into_owned();
        let workspace = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
        workspace_command(&f.agent_dir, &["access", &workspace.id, "full"]).unwrap();

        let agent_dir_c = f.agent_dir.clone();
        let ws_id_c = workspace.id.clone();
        f.server.push_step(Box::new(move |stream, body, headers| {
            workspace_command(&agent_dir_c, &["access", &ws_id_c, "none"]).unwrap();
            call_tool("advisor", json!({ "providerId": "cli-test", "modelId": "test" }))(stream, body, headers);
        }));
        f.server.push_step(reply("Unreached advisor consultation"));
        f.server.push_step(reply("Unreached follow-up"));

        let turn = begin_turn(
            &f.daemon,
            &workspace,
            &f.provider_id,
            "advisor-revoke-daemon",
            BeginTurnOpts { text: "Consult cli-test/test".to_owned(), ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle("advisor-revoke-daemon").await;

        assert_eq!(f.server.request_count(), 1);
        assert!(!aiden_json::to_string(&Value::Array(f.server.request_bodies())).contains("tool-free advisor"));
        assert_eq!(turn.owner.of("chat:error").len(), 1);
        f.daemon.stop().await;
    }
}

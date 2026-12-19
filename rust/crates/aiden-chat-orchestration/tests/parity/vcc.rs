//! port-of: main/services/pi-vcc/vcc.test.ts
//!
//! It lives here, not in aiden-compaction, to run with the credential sanitizer the app passes in.

use std::sync::Arc;

use aiden_agent_core::{
    AgentMessage, AgentTool, AgentToolResultMessage, CancelSignal, ReplayPolicy, ToolFailure, ToolUpdates,
};
use aiden_agent_runtime::{
    CompactionAppend, CompactionCheck, CompactionPort, EntryKind, MemorySession, SessionEntry, SessionPort,
};
use aiden_agent_testkit::{FauxModel, TEST_EPOCH_MS, clock, error_reply, ids, memory_session, reply, tool_reply, user};
use aiden_compaction::engine::{CompactionResult, estimate_tokens, prepare_compaction};
use aiden_compaction::vcc::{
    LocalCompileInput, LocalCompiler, RecallInput, RecallTool, VccFailureCode, compile, local_compiler, recall,
};
use aiden_compaction::{CompactionSettings, Coordinator, CoordinatorOptions, PiCompactionSessionStore, ProviderRetry};
use aiden_design_core::credential_redaction::sanitize_credential_text as sanitize;
use aiden_generation_core::compaction::CompactionEngine;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::faux::faux_model;
use aiden_pi_ai::{Content, ImageContent, MessageContent, Model, StopReason, ThinkingContent, UserMessage};
use pretty_assertions::assert_eq;

const SETTINGS: CompactionSettings =
    CompactionSettings { enabled: true, reserve_tokens: 1_000.0, keep_recent_tokens: 300.0 };

fn said(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::user_text(text, timestamp)
}

fn model() -> Model {
    Model { context_window: 16_000.0, max_tokens: 2_000.0, ..faux_model() }
}

fn input_of(branch: Vec<SessionEntry>, context_window: f64) -> LocalCompileInput {
    let preparation = prepare_compaction(&branch, SETTINGS).expect("a compressible branch");
    LocalCompileInput { branch, preparation, context_window }
}

fn history() -> Vec<AgentMessage> {
    let filler = "Explain the existing implementation carefully. ".repeat(160);
    let goal = |i| format!("Goal {i}: preserve database v2. Always keep user preferences. {filler}");
    let mut messages: Vec<_> = (0..14).map(|i| said(&goal(i), f64::from(i) + 1.0)).collect();
    messages.push(said("Now update documentation", 50.0));
    messages
}

async fn fixture() -> (Arc<MemorySession>, LocalCompileInput) {
    let session = memory_session("vcc-test");
    for message in history() {
        session.append_message(&message).await.unwrap();
    }
    let input = input_of(session.branch().await.unwrap(), 16_000.0);
    (session, input)
}

/// A coordinator for `session`; `faux` answers nothing unless told to.
fn coordinator(session: Arc<dyn SessionPort>, faux: &FauxModel, engine: CompactionEngine) -> Coordinator {
    Coordinator::new(CoordinatorOptions {
        session,
        runtime: Arc::new(faux.clone()),
        model: faux.model(),
        thinking_level: Some("off".to_owned()),
        settings: SETTINGS,
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        ids: Arc::new(aiden_testkit::ids(10_000)),
        on_event: None,
    })
    .unwrap()
    .with_engine(engine)
    .with_local_compiler(local_compiler(sanitize))
}

fn silent() -> FauxModel {
    FauxModel::with_model(model(), Vec::new())
}

/// Compacts with the local engine, which must never ask the model.
async fn compact_locally(session: &Arc<MemorySession>, compiler: Option<LocalCompiler>) -> CompactionCheck {
    let faux = silent();
    let mut coordinator = coordinator(session.clone(), &faux, CompactionEngine::Vcc);
    if let Some(compiler) = compiler {
        coordinator = coordinator.with_local_compiler(compiler);
    }
    let result = coordinator.compact_now(None).await.unwrap();
    assert!(faux.completions().is_empty() && faux.requests().is_empty(), "no model was asked");
    result
}

fn checkpoint(id: &str, result: CompactionResult) -> CompactionAppend {
    CompactionAppend {
        id: id.to_owned(),
        summary: result.summary,
        retained_tail: result.retained_tail,
        tokens_before: result.tokens_before,
        details: Some(result.details),
        usage: result.usage,
    }
}

fn imported(id: &str, summary: &str) -> CompactionAppend {
    CompactionAppend {
        id: id.to_owned(),
        summary: summary.to_owned(),
        retained_tail: Vec::new(),
        tokens_before: 40_000.0,
        details: None,
        usage: None,
    }
}

async fn checkpoints(session: &dyn SessionPort) -> usize {
    let branch = session.branch().await.unwrap();
    branch.iter().filter(|entry| matches!(entry.kind, EntryKind::Compaction { .. })).count()
}

fn search(branch: Vec<SessionEntry>, query: Option<&str>, reference: Option<&str>) -> Result<String, VccFailureCode> {
    let (query, reference) = (query.map(str::to_owned), reference.map(str::to_owned));
    recall(&RecallInput { branch, query, reference }, sanitize)
}

/// How recall quotes one message: the projection the compiler reads too.
async fn projected(message: AgentMessage) -> String {
    let session = memory_session("projection");
    let id = session.append_message(&message).await.unwrap();
    search(session.branch().await.unwrap(), None, Some(&id)).unwrap()
}

fn tool_result(call: &str, text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: call.to_owned(),
        tool_name: "run_command".to_owned(),
        content: vec![Content::text(text)],
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp,
    })
}

/// ts: ranked compiler is deterministic, keeps Pi's exact tail, and reduces full context
#[tokio::test]
async fn the_ranked_compiler_is_deterministic_and_keeps_the_tail() {
    let (_, input) = fixture().await;
    let result = compile(&input, sanitize).unwrap();
    assert_eq!(compile(&input, sanitize).unwrap(), result);
    assert_eq!(result.retained_tail, input.preparation.retained_tail);
    assert!(result.summary.contains("database v2"));
    assert!(result.summary.len() < 15_000);
    assert_eq!(result.details.get("engine").and_then(Value::as_str), Some("vcc"));
    assert_eq!(result.usage, None);
}

/// ts: worker produces the same checkpoint and honors pre-cancellation
#[tokio::test]
async fn the_worker_produces_the_same_checkpoint_and_honors_cancellation() {
    let (_, input) = fixture().await;
    let worker = local_compiler(sanitize);
    assert_eq!(worker(input.clone(), CancelSignal::new()).await, compile(&input, sanitize));
    let cancelled = CancelSignal::new();
    cancelled.cancel();
    assert_eq!(worker(input.clone(), cancelled).await, Err(VccFailureCode::Cancelled));
    let running = CancelSignal::new();
    let pending = tokio::spawn(worker(input, running.clone()));
    running.cancel();
    assert_eq!(pending.await.unwrap(), Err(VccFailureCode::Cancelled));
}

/// ts: coordinator VCC commits without using provider streams; worker failure preserves leaf
#[tokio::test]
async fn a_local_compaction_asks_no_provider_and_a_failure_preserves_the_leaf() {
    let (session, _) = fixture().await;
    let leaf = session.leaf_id().await.unwrap();
    let failing: LocalCompiler = Arc::new(|_, _| Box::pin(async { Err(VccFailureCode::WorkerFailed) }));
    assert!(!compact_locally(&session, Some(failing)).await.compacted);
    assert_eq!(session.leaf_id().await.unwrap(), leaf);
    let done = compact_locally(&session, None).await;
    assert!(done.compacted && !done.should_retry);
    assert!(matches!(done.messages.unwrap()[0], AgentMessage::CompactionSummary(_)));
}

/// ts: active worker cancellation cannot append a checkpoint
#[tokio::test]
async fn cancelling_an_active_worker_appends_no_checkpoint() {
    let (session, _) = fixture().await;
    let leaf = session.leaf_id().await.unwrap();
    let signal = CancelSignal::new();
    let stop = signal.clone();
    let compiler: LocalCompiler = Arc::new(move |input, _| {
        stop.cancel();
        Box::pin(async move { compile(&input, sanitize) })
    });
    let faux = silent();
    let result = coordinator(session.clone(), &faux, CompactionEngine::Vcc)
        .with_signal(signal)
        .with_local_compiler(compiler)
        .compact_now(None)
        .await;
    assert!(!result.is_ok_and(|result| result.compacted));
    assert_eq!(session.leaf_id().await.unwrap(), leaf);
}

/// ts: LLM → VCC rebuilds original history; repeated VCC avoids duplicate retained messages
#[tokio::test]
async fn switching_engines_rebuilds_history_without_duplicates() {
    let (session, input) = fixture().await;
    let retained_tail = input.preparation.retained_tail;
    assert!(!retained_tail.is_empty());
    let summary = CompactionAppend { retained_tail, ..imported("old-llm", "## Goal\nPreserve database v2.") };
    session.append_compaction(summary).await.unwrap();
    for (text, timestamp) in [("Next change ", 60.0), ("Another change ", 61.0)] {
        session.append_message(&said(&text.repeat(700), timestamp)).await.unwrap();
        assert!(compact_locally(&session, None).await.compacted);
    }
    let branch = session.branch().await.unwrap();
    // Each message is in the archive once, however many checkpoints retained it.
    for unique in ["5:", "13:", "documentation", "next", "another"] {
        let found = search(branch.clone(), Some(unique), None).unwrap();
        assert_eq!(found.matches("[ref:").count(), 1, "{unique}");
    }
    assert!(search(branch, Some("database v2"), None).unwrap().contains("database v2"));
}

/// ts: imported summary-only gaps survive VCC without using its LLM-summary parser
#[tokio::test]
async fn imported_summary_only_gaps_survive() {
    let (session, input) = fixture().await;
    session.move_to(None).await.unwrap();
    let summary = "## Goal\nPreserve database schema v2.\n## Progress\nMigration was already completed.";
    session.append_compaction(imported("imported", summary)).await.unwrap();
    for entry in &input.branch {
        if let EntryKind::Message { message } = &entry.kind {
            session.append_message(message).await.unwrap();
        }
    }
    let result = compile(&input_of(session.branch().await.unwrap(), 16_000.0), sanitize).unwrap();
    assert!(result.summary.contains("Migration was already completed"));
    assert!(result.summary.contains("Preserve database schema v2"));
}

/// ts: recall references survive checkpoints and exclude sibling branches
#[tokio::test]
async fn recall_references_survive_checkpoints_and_exclude_siblings() {
    let (session, input) = fixture().await;
    let original = input.branch[0].id.clone();
    let leaf = session.leaf_id().await.unwrap();
    session.append_message(&said("sibling-private-value", 90.0)).await.unwrap();
    session.move_to(leaf.as_deref()).await.unwrap();
    session.append_compaction(checkpoint("checkpoint", compile(&input, sanitize).unwrap())).await.unwrap();
    let branch = session.branch().await.unwrap();
    assert!(search(branch.clone(), None, Some(&original)).unwrap().contains("Goal 0"));
    assert!(!search(branch, Some("sibling-private-value"), None).unwrap().contains("sibling-private-value"));

    let tool = RecallTool::new(session, sanitize);
    let Value::Object(arguments) = json!({ "reference": format!("ref:{original}") }) else { panic!("object") };
    let response = tool.execute("recall", arguments, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert!(response.first_text().unwrap().contains("Goal 0"));
    assert_eq!(response.details, None);
    assert_eq!(tool.replay(), Some(ReplayPolicy::Safe));
    let empty = tool.execute("recall", Object::new(), CancelSignal::new(), ToolUpdates::new()).await;
    assert_eq!(empty, Err(ToolFailure("Provide a bounded query or a history reference.".into())));
}

/// ts: projection omits hidden reasoning, signatures, binary data and credentials
#[tokio::test]
async fn the_projection_omits_reasoning_signatures_binary_data_and_credentials() {
    let arguments = json!({ "command": "npm test", "password": "secret-password" });
    let mut message = tool_reply(&[("tool-1", "run_command", arguments)]);
    let thinking = ThinkingContent {
        thinking: "hidden-private-reasoning".into(),
        thinking_signature: Some("secret-signature".into()),
        redacted: None,
    };
    message.content.insert(0, Content::Thinking(thinking));
    message.content.push(Content::text("public"));
    let output = projected(AgentMessage::Assistant(message)).await;
    for hidden in ["hidden-private-reasoning", "secret-signature", "secret-password"] {
        assert!(!output.contains(hidden), "{hidden}");
    }
    assert!(output.contains("npm test") && output.contains("public"));
    let image = ImageContent { data: "private-base64".into(), mime_type: "image/png".into() };
    let content = MessageContent::Blocks(vec![Content::Image(image)]);
    let output = projected(AgentMessage::User(UserMessage { content, timestamp: 1.0 })).await;
    assert!(output.contains("image/png") && !output.contains("private-base64"));
}

/// ts: compaction keeps prose heading blocks and still hides a multi-line secret's first line
#[tokio::test]
async fn prose_headings_stay_and_a_multi_line_secret_is_hidden() {
    let prose = "Findings:\nAuthentication:\n  The login flow uses OAuth.\n  Tests cover it.\nKeyboard:\n  Shortcuts work.\nNext steps.";
    assert!(projected(said(prose, 1.0)).await.ends_with(&format!("]\n{prose}")));
    assert!(!projected(said("PASSWORD:\n  first-hunter2\nDone.", 1.0)).await.contains("first-hunter2"));
}

/// ts: unknown boundaries, tiny windows and unusable summaries fail without truncating the tail
#[tokio::test]
async fn unknown_boundaries_and_tiny_windows_fail() {
    let (_, input) = fixture().await;
    let tiny = LocalCompileInput { context_window: 100.0, ..input.clone() };
    let failed = compile(&tiny, sanitize).unwrap_err();
    assert!(matches!(failed, VccFailureCode::InsufficientReduction | VccFailureCode::EmptySummary), "{failed:?}");
    let mut unknown = input;
    unknown.preparation.retained_tail = vec![said("not in this branch", 1.0)];
    assert_eq!(compile(&unknown, sanitize), Err(VccFailureCode::UnsafeBoundary));
}

/// ts: VCC → LLM remains compatible and recall continues to resolve old references
#[tokio::test]
async fn a_model_summary_after_a_local_one_keeps_old_references() {
    let (session, input) = fixture().await;
    assert!(compact_locally(&session, None).await.compacted);
    session.append_message(&said(&"Continue documentation work ".repeat(300), 70.0)).await.unwrap();
    let summary = "## Goal\nPreserve database v2.\n\n## Constraints & Preferences\n- Keep compatibility\n\n## Progress\n### Done\n- [x] reviewed\n### In Progress\n- [ ] documentation\n### Blocked\n- none\n\n## Key Decisions\n- keep schema\n\n## Next Steps\n1. Finish documentation\n\n## Critical Context\n- database v2";
    let faux = silent();
    faux.set_summaries(vec![reply(summary, StopReason::Stop)]);
    assert!(coordinator(session.clone(), &faux, CompactionEngine::Llm).compact_now(None).await.unwrap().compacted);
    let found = search(session.branch().await.unwrap(), None, Some(&input.branch[0].id)).unwrap();
    assert!(found.contains("Goal 0"));
}

/// ts: a changed journal leaf during compilation cannot receive a stale checkpoint
#[tokio::test]
async fn a_changed_leaf_receives_no_stale_checkpoint() {
    let (session, _) = fixture().await;
    let journal = session.clone();
    let compiler: LocalCompiler = Arc::new(move |input, _| {
        let journal = journal.clone();
        Box::pin(async move {
            journal.append_message(&said("A newer owner wrote this", 100.0)).await.unwrap();
            compile(&input, sanitize)
        })
    });
    assert!(!compact_locally(&session, Some(compiler)).await.compacted);
    assert_eq!(checkpoints(session.as_ref()).await, 0);
}

/// ts: tool-heavy transcripts use stable refs and Aiden run_command commit evidence
#[tokio::test]
async fn tool_heavy_transcripts_use_stable_refs_and_commit_evidence() {
    let (session, _) = fixture().await;
    let commit = json!({ "command": "git commit -m 'Fix refresh tokens'" });
    let mut call = tool_reply(&[("commit", "run_command", commit)]);
    call.timestamp = 70.0;
    let reference = session.append_message(&AgentMessage::Assistant(call)).await.unwrap();
    session.append_message(&tool_result("commit", "[main a1b2c3d] Fix refresh tokens", 71.0)).await.unwrap();
    session.append_message(&said(&"Update documentation ".repeat(600), 72.0)).await.unwrap();
    let summary = compile(&input_of(session.branch().await.unwrap(), 16_000.0), sanitize).unwrap().summary;
    assert!(summary.contains("a1b2c3d: Fix refresh tokens"));
    assert!(summary.contains(&format!("ref:{reference}")));
    let positional = summary.split("(#").skip(1).any(|rest| {
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        end > 0 && rest[end..].starts_with(')')
    });
    assert!(!positional, "no positional references");
}

/// ts: synthetic replay reports semantic retention separately from searchable history
#[tokio::test]
async fn every_fact_of_a_replayed_chat_stays_searchable() {
    let chats = [
        [
            "Repair the authentication refresh flow",
            "Always retain database schema v2",
            "Use refresh tokens with rotation",
            "Pending: regression suite still fails",
            "Completed: migration tests passed",
        ],
        [
            "Plan a community workshop",
            "Prefer vegetarian food for attendees",
            "Use the library meeting room",
            "待办：确认星期六的时间",
            "Completed: invitations drafted",
        ],
    ];
    let settings = CompactionSettings { keep_recent_tokens: 200.0, ..SETTINGS };
    for facts in chats {
        let session = memory_session("replay");
        for (index, fact) in facts.iter().enumerate() {
            session.append_message(&said(fact, index as f64)).await.unwrap();
            let background = said(&"Background discussion. ".repeat(900), index as f64 + 20.0);
            session.append_message(&background).await.unwrap();
        }
        session.append_message(&said("Continue with the remaining work", 100.0)).await.unwrap();
        let tokens = |messages: &[AgentMessage]| messages.iter().map(estimate_tokens).sum::<f64>();
        let before = tokens(&session.build_context().await.unwrap().messages);
        let branch = session.branch().await.unwrap();
        let preparation = prepare_compaction(&branch, settings).unwrap();
        let input = LocalCompileInput { branch, preparation, context_window: 32_000.0 };
        let result = local_compiler(sanitize)(input, CancelSignal::new()).await.unwrap();
        session.append_compaction(checkpoint("checkpoint", result)).await.unwrap();
        assert!(tokens(&session.build_context().await.unwrap().messages) < before);
        for fact in facts {
            assert!(search(session.branch().await.unwrap(), Some(fact), None).unwrap().contains(fact), "{fact}");
        }
    }
}

/// ts: v4 restart preserves the VCC checkpoint and exact recall references; deletion removes its source
#[tokio::test]
async fn a_restart_preserves_the_checkpoint_and_deletion_removes_its_source() {
    let root = tempfile::tempdir().unwrap();
    let open = || PiCompactionSessionStore::new(root.path(), clock(), ids());
    let store = open();
    let session = store.open_chat("vcc-restart").await.unwrap();
    for message in history() {
        session.append_message(&message).await.unwrap();
    }
    let reference = session.branch().await.unwrap()[0].id.clone();
    let faux = silent();
    let done = coordinator(session.clone(), &faux, CompactionEngine::Vcc).compact_now(None).await.unwrap();
    assert!(done.compacted);

    let restarted = open();
    let reopened = restarted.open_chat("vcc-restart").await.unwrap();
    assert_eq!(reopened.build_context().await.unwrap(), session.build_context().await.unwrap());
    assert_eq!(checkpoints(reopened.as_ref()).await, 1);
    let found = search(reopened.branch().await.unwrap(), None, Some(&reference)).unwrap();
    assert!(found.contains("Goal 0"));
    let journal = session.path().to_owned();
    drop((session, reopened));
    restarted.delete_chat("vcc-restart").await.unwrap();
    assert!(!journal.exists());
    assert!(!restarted.has_chat_history("vcc-restart").await.unwrap());
}

/// ts: worker queue cancels waiting work without blocking other chats
#[tokio::test]
async fn the_queue_cancels_waiting_work_without_blocking_others() {
    let (_, input) = fixture().await;
    let worker = local_compiler(sanitize);
    let cancelled = CancelSignal::new();
    let (first, second, queued, ()) = tokio::join!(
        worker(input.clone(), CancelSignal::new()),
        worker(input.clone(), CancelSignal::new()),
        worker(input.clone(), cancelled.clone()),
        async { cancelled.cancel() },
    );
    assert_eq!(queued, Err(VccFailureCode::Cancelled));
    assert!(first.is_ok());
    assert_eq!(first, second);
    assert_eq!(worker(input, CancelSignal::new()).await, first);
}

/// ts: recall locates facts late in large tool results, including exact-ref queries
#[tokio::test]
async fn recall_locates_facts_late_in_large_tool_results() {
    let (session, _) = fixture().await;
    let output = format!("{}Late evidence: deployment finished successfully.", "Unrelated output. ".repeat(6_000));
    let reference = session.append_message(&tool_result("long-output", &output, 80.0)).await.unwrap();
    for exact in [None, Some(reference.as_str())] {
        let found = search(session.branch().await.unwrap(), Some("deployment"), exact).unwrap();
        assert!(found.contains("deployment finished successfully"));
        assert!(found.len() < 7_000);
    }
}

/// ts: VCC overflow recovery retries once without a summary provider call
#[tokio::test]
async fn overflow_recovery_retries_once_without_a_provider_call() {
    let (session, _) = fixture().await;
    let faux = silent();
    let failure = |timestamp: f64| {
        let mut message = error_reply("", "Request exceeds the context window.");
        (message.provider, message.model) = (faux.model().provider, faux.model().id);
        message.timestamp = timestamp;
        message
    };
    let coordinator = coordinator(session.clone(), &faux, CompactionEngine::Vcc);
    let overflow = failure(TEST_EPOCH_MS as f64);
    session.append_message(&AgentMessage::Assistant(overflow.clone())).await.unwrap();
    let first = coordinator.check(&overflow, &[]).await.unwrap();
    assert!(first.compacted && first.should_retry);
    let failed = |m: &AgentMessage| m.as_assistant().is_some_and(|a| a.stop_reason == StopReason::Error);
    assert!(!first.messages.unwrap().iter().any(failed));
    let again = failure(TEST_EPOCH_MS as f64 + 100.0);
    session.append_message(&AgentMessage::Assistant(again.clone())).await.unwrap();
    let second = coordinator.check(&again, &[]).await.unwrap();
    assert!(!second.compacted && !second.should_retry);
    assert_eq!(checkpoints(session.as_ref()).await, 1);
    assert!(faux.completions().is_empty());
}

/// ts: tool arguments and text omit inline binary payloads while keeping attachment markers
#[tokio::test]
async fn tool_arguments_omit_inline_binary_payloads() {
    let arguments = json!({
        "image": { "type": "image", "data": "private-small-binary", "mimeType": "image/png" },
        "dataUrl": "data:image/png;base64,cHJpdmF0ZQ==",
        "bytes": { "type": "Buffer", "data": [12, 34, 56] },
        "caption": "Diagram for the architecture",
    });
    let output = projected(AgentMessage::Assistant(tool_reply(&[("image", "display_image", arguments)]))).await;
    for hidden in ["private-small-binary", "cHJpdmF0ZQ", "12,34,56"] {
        assert!(!output.contains(hidden), "{hidden}");
    }
    assert!(output.contains("attachment omitted") && output.contains("Diagram for the architecture"));
}

/// ts: worker preserves safe compilation failure reasons and gives recall-specific errors
#[tokio::test]
async fn failures_keep_their_reason_and_recall_has_its_own_errors() {
    let (_, input) = fixture().await;
    let worker = local_compiler(sanitize);
    let failure = async |input: LocalCompileInput| worker(input, CancelSignal::new()).await.unwrap_err();
    let mut missing = input.clone();
    missing.preparation.retained_tail = vec![said("missing boundary", -1.0)];
    assert!(failure(missing).await.message().contains("safe history boundary"));

    let gap = memory_session("gap");
    gap.append_compaction(imported("opaque-gap", "An imported decision must survive.")).await.unwrap();
    let mut opaque = LocalCompileInput { context_window: 1.0, ..input.clone() };
    opaque.branch.splice(0..0, gap.branch().await.unwrap());
    assert!(failure(opaque).await.message().contains("could not reduce context enough"));

    let long = vec![input.branch.last().unwrap().clone(); 100_001];
    let over = failure(LocalCompileInput { branch: long.clone(), ..input }).await;
    assert!(over.message().contains("bounded processing limit"));

    let session = memory_session("long");
    let recall_error = |result: Result<String, VccFailureCode>| result.unwrap_err().recall_message();
    assert!(recall_error(search(long, Some("history"), None)).contains("bounded local recall processing limit"));
    let blank = search(session.branch().await.unwrap(), Some(""), None);
    assert_eq!(recall_error(blank), "Missing recall query. Provide keywords or a history reference.");
}

/// ts: unknown worker errors cannot reflect private content or suggest compaction for recall
#[tokio::test]
async fn recall_errors_reflect_no_content_and_never_suggest_compacting() {
    for code in [
        VccFailureCode::HistoryLimit,
        VccFailureCode::UnsafeBoundary,
        VccFailureCode::EmptySummary,
        VccFailureCode::InsufficientReduction,
        VccFailureCode::MissingQuery,
        VccFailureCode::Busy,
        VccFailureCode::Cancelled,
        VccFailureCode::Timeout,
        VccFailureCode::WorkerFailed,
    ] {
        let message = code.recall_message();
        assert!(message.contains("recall"), "{message}");
        assert!(!message.contains("compact-LLM") && !message.contains("larger-context"), "{message}");
    }
    // A compiler that dies mid-history reports a fixed reason, never what it was reading.
    let (session, _) = fixture().await;
    session.append_message(&user("PRIVATE_HISTORY_AND_CREDENTIALS")).await.unwrap();
    fn dies(_: &str) -> String {
        panic!("PRIVATE_HISTORY_AND_CREDENTIALS")
    }
    let arguments = json!({ "query": "private" });
    let Value::Object(arguments) = arguments else { panic!("object") };
    let failed =
        RecallTool::new(session, dies).execute("recall", arguments, CancelSignal::new(), ToolUpdates::new()).await;
    assert_eq!(failed.unwrap_err().0, VccFailureCode::WorkerFailed.recall_message());
}

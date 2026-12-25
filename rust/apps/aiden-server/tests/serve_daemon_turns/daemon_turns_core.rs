//! port-of: packages/cli/tests/daemon-turns.test.mjs

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::coordinator::ApprovalOutcome;
use aiden_approvals::text::utf16_len;
use aiden_chats::store::AppendMeta;
use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_remote_crypto::seal_aes_gcm;
use aiden_remote_host::ports::ModelsPort as _;
use aiden_server::daemon_turns::{
    CliModelRuntime, DaemonApprovalDecision, DaemonApprovalDescriptor, DaemonApprovals, DaemonApprovalsOptions,
    DaemonBotRuntime, DaemonChatCustody, DaemonChatEvent, DaemonChats, DaemonChatsOptions, DaemonCustomTool,
    DaemonGenerationRun, DaemonTurnOwner, DaemonTurnOwnerClient, DaemonTurnStartParams, LeasePreparation, ManagedRun,
    ScheduledInferenceTask, WorkspaceAccess, atomic_json, cli_remote_models, create_daemon_chat,
    project_aiden_remote_chat, run_scheduled_inference, run_subagent_worker, transition_daemon_chat, usage_summary,
    workspace_command,
};
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use super::support::{
    BeginTurnOpts, DaemonFixture, FaultStorage, FixtureOptions, MockProviderServer, SeparatedFixture, anthropic_reply,
    assert_session_released, assistant_messages, begin_turn, call_tool, call_tools, hang_after, large_prompt_reply,
    read_json_file, reject, reply, reply_at_context, tool_result_seen, wait_until,
};

async fn awaiting_approval(
    f: &DaemonFixture,
    chat_id: &str,
    tool: &str,
    args: Value,
    owner: DaemonTurnOwnerClient,
) -> (DaemonTurnOwnerClient, String, Value) {
    f.server.push_step(call_tool(tool, args));
    f.server.push_step(reply("Finished"));
    let started = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        chat_id,
        BeginTurnOpts { owner: Some(owner), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    let approval = started.owner.next("chat:approval").await;
    (started.owner, started.stream_id, approval)
}

fn tool_result_phase(owner: &DaemonTurnOwnerClient) -> Option<String> {
    owner
        .of("chat:tool")
        .into_iter()
        .find(|ev| ev.get("phase").and_then(Value::as_str) != Some("call"))
        .and_then(|ev| ev.get("phase").and_then(Value::as_str).map(str::to_owned))
}

/// ts: a completed turn saves one answer, tells the client, and frees the chat
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completed_turn_saves_one_answer_tells_the_client_and_frees_the_chat() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(reply("Answer"));
    let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "complete", BeginTurnOpts::default()).await.unwrap();
    assert!(turn.started);
    f.daemon.wait_for_chat_idle("complete").await;
    let done = turn.owner.of("chat:done");
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].get("content").and_then(Value::as_str), Some("Answer"));
    assert_eq!(done[0].get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("completed"));
    let msgs: Vec<String> = assistant_messages(&f.daemon, "complete")
        .into_iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(msgs, vec!["Answer"]);
    assert_eq!(turn.owner.of("chat:error").len(), 0);
    assert!(!f.daemon.is_chat_busy("complete"));
    assert!(f.daemon.activity.snapshot().active_chat_ids.is_empty());
    assert_session_released(&f.daemon, "complete");
    f.daemon.stop().await;
}

/// ts: a failing activity listener cannot leave the session lease held after idle
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_activity_listener_cannot_leave_the_session_lease_held_after_idle() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(reply("Answer"));
    let armed = Arc::new(AtomicBool::new(false));
    let armed_c = Arc::clone(&armed);
    let remove = f.daemon.on_activity_change(Arc::new(move |_| {
        if armed_c.load(Ordering::SeqCst) {
            return Err("listener failed".to_owned());
        }
        Ok(())
    }));
    let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "listener", BeginTurnOpts::default()).await.unwrap();
    assert!(turn.started);
    armed.store(true, Ordering::SeqCst);
    f.daemon.wait_for_chat_idle("listener").await;
    armed.store(false, Ordering::SeqCst);
    remove();
    assert_session_released(&f.daemon, "listener");
    assert_eq!(f.daemon.runs.summary("stream-listener").map(|s| s.state.as_str()), Some("done"));
    f.daemon.stop().await;
}

/// ts: a run that cannot register gives the chat back and does not hold shutdown
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_cannot_register_gives_the_chat_back_and_does_not_hold_shutdown() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let armed = Arc::new(AtomicBool::new(true));
    let armed_c = Arc::clone(&armed);
    let remove = f.daemon.on_activity_change(Arc::new(move |_| {
        if armed_c.load(Ordering::SeqCst) {
            return Err("listener failed".to_owned());
        }
        Ok(())
    }));
    let err = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "unregistered", BeginTurnOpts::default())
        .await
        .err()
        .expect("start must reject");
    assert!(err.contains("listener failed"), "{err}");
    armed.store(false, Ordering::SeqCst);
    remove();
    assert!(!f.daemon.is_chat_busy("unregistered"));
    assert_session_released(&f.daemon, "unregistered");
    f.server.push_step(reply("Second try"));
    let turn = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "unregistered",
        BeginTurnOpts { stream_id: Some("again".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    assert!(turn.started);
    f.daemon.wait_for_chat_idle("unregistered").await;
    f.daemon.stop().await;
}

/// ts: a chat holds one turn at a time and the daemon holds three chats
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_holds_one_turn_at_a_time_and_the_daemon_holds_three_chats() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let raw_leases: Vec<_> =
        ["one", "two", "three"].iter().map(|id| f.daemon.begin_chat_turn(id, &format!("s-{id}"), "owner")).collect();
    assert!(raw_leases.iter().all(Option::is_some));
    let leases: Vec<_> = raw_leases.into_iter().map(Option::unwrap).collect();
    assert!(f.daemon.begin_chat_turn("one", "s-again", "other").is_none());
    assert!(f.daemon.begin_chat_turn("four", "s-four", "owner").is_none());
    leases[0].settle_async_work();
    leases[0].release();
    tokio::task::yield_now().await;
    let later = f.daemon.begin_chat_turn("four", "s-four", "owner");
    assert!(later.is_some());
    let later = later.unwrap();
    for lease in [&later, &leases[1], &leases[2]] {
        lease.settle_async_work();
        lease.release();
    }
    f.daemon.stop().await;
}

/// ts: a turn cannot begin on a chat that is being deleted
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_cannot_begin_on_a_chat_that_is_being_deleted() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let release = f.daemon.deletion.begin("deleting").unwrap();
    assert!(f.daemon.begin_chat_turn("deleting", "stream", "owner").is_none());
    release.release();
    let lease = f.daemon.begin_chat_turn("deleting", "stream", "owner");
    assert!(lease.is_some());
    let lease = lease.unwrap();
    lease.settle_async_work();
    lease.release();
    f.daemon.stop().await;
}

/// ts: only the reservation's own settled turn may start a generation
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_reservations_own_settled_turn_may_start_a_generation() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    create_daemon_chat(&f.daemon, "owned", "Owned", &f.workspace.id, None).unwrap();
    let owner = DaemonTurnOwnerClient::new("owner");
    let params = DaemonTurnStartParams {
        chat_id: "owned".to_owned(),
        workspace_id: f.workspace.id.clone(),
        provider_id: f.provider_id.clone(),
        model: "test".to_owned(),
        text: "Hello".to_owned(),
        usage_source: "chat".to_owned(),
        ..DaemonTurnStartParams::default()
    };
    let lease = f.daemon.begin_chat_turn("owned", "stream", &owner.document_id).unwrap();
    assert!(!f.daemon.start("stream", params.clone(), owner.clone()).await.unwrap());
    lease.settle_async_work();
    assert!(!f.daemon.start("other-stream", params.clone(), owner.clone()).await.unwrap());
    assert!(!f.daemon.start("stream", params.clone(), DaemonTurnOwnerClient::new("stranger")).await.unwrap());
    assert_eq!(f.server.request_count(), 0);
    assert_session_released(&f.daemon, "owned");
    lease.release();
    assert!(!f.daemon.start("stream", params, owner.clone()).await.unwrap());
    assert!(owner.all_events().is_empty());
    f.daemon.stop().await;
}

/// ts: a stop before the provider is reached ends the turn with no answer and no request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_before_the_provider_is_reached_ends_the_turn_with_no_answer_and_no_request() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "early-stop", BeginTurnOpts::default()).await.unwrap();
    f.daemon.cancel_chat("early-stop", "user_stop").await;
    f.daemon.wait_for_chat_idle("early-stop").await;
    assert_eq!(f.server.request_count(), 0);
    let errs = turn.owner.of("chat:error");
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].get("cancelled").and_then(Value::as_bool), Some(true));
    assert_eq!(errs[0].get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("cancelled"));
    assert_eq!(
        errs[0].get("timeline").and_then(|t| t.get("cancellationOrigin")).and_then(Value::as_str),
        Some("user_stop")
    );
    assert_eq!(turn.owner.of("chat:done").len(), 0);
    assert!(assistant_messages(&f.daemon, "early-stop").is_empty());
    assert_session_released(&f.daemon, "early-stop");
    f.daemon.stop().await;
}

/// ts: a stop after the first delta keeps the partial answer exactly once
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_after_the_first_delta_keeps_the_partial_answer_exactly_once() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(hang_after("Partial"));
    let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "mid-stop", BeginTurnOpts::default()).await.unwrap();
    let _ = turn.owner.next("chat:delta").await;
    f.daemon.cancel_chat("mid-stop", "user_stop").await;
    f.daemon.cancel_chat("mid-stop", "chat_deletion").await;
    f.daemon.wait_for_chat_idle("mid-stop").await;
    let errs = turn.owner.of("chat:error");
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].get("cancelled").and_then(Value::as_bool), Some(true));
    assert_eq!(
        errs[0].get("timeline").and_then(|t| t.get("cancellationOrigin")).and_then(Value::as_str),
        Some("user_stop")
    );
    let saved: Vec<String> = assistant_messages(&f.daemon, "mid-stop")
        .into_iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(saved, vec!["Partial"]);
    f.daemon.stop().await;
}

/// ts: stops are bound to the owner and stream they name
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stops_are_bound_to_the_owner_and_stream_they_name() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(hang_after("Working"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "scoped-stop", BeginTurnOpts::default()).await.unwrap();
    let _ = turn.owner.next("chat:delta").await;
    assert!(!f.daemon.cancel(&turn.stream_id, "stranger"));
    assert!(!f.daemon.cancel("other-stream", &turn.owner.document_id));
    assert!(!f.daemon.cancel_run("other-stream"));
    tokio::task::yield_now().await;
    assert_eq!(turn.owner.of("chat:error").len(), 0);
    assert!(f.daemon.cancel_run(&turn.stream_id));
    f.daemon.wait_for_chat_idle("scoped-stop").await;
    assert_eq!(
        turn.owner.of("chat:error")[0]
            .get("timeline")
            .and_then(|t| t.get("cancellationOrigin"))
            .and_then(Value::as_str),
        Some("user_stop")
    );
    assert!(!f.daemon.cancel_run(&turn.stream_id));
    f.daemon.stop().await;
}

/// ts: an owner that goes away ends its run and the journal keeps the terminal
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owner_that_goes_away_ends_its_run_and_the_journal_keeps_the_terminal() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(hang_after("Partial"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "owner-gone", BeginTurnOpts::default()).await.unwrap();
    let _ = turn.owner.next("chat:delta").await;
    let before = turn.owner.all_events().len();
    turn.owner.invalidate();
    f.daemon.wait_for_chat_idle("owner-gone").await;
    assert_eq!(turn.owner.all_events().len(), before);
    let saved: Vec<String> = assistant_messages(&f.daemon, "owner-gone")
        .into_iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(saved, vec!["Partial"]);
    let journal = f.daemon.read_run_journal(&turn.stream_id);
    let last = journal.last().unwrap();
    assert_eq!(last.get("type").and_then(Value::as_str), Some("cancelled"));
    assert_eq!(last.get("terminal").and_then(Value::as_bool), Some(true));
    assert_session_released(&f.daemon, "owner-gone");
    f.daemon.stop().await;
}

/// ts: a provider failure is an uncancelled error and a replacement turn is unaffected
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_failure_is_an_uncancelled_error_and_a_replacement_turn_is_unaffected() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(reject());
    let first = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "replaced",
        BeginTurnOpts { stream_id: Some("first".to_owned()), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("replaced").await;
    let err = &first.owner.of("chat:error")[0];
    assert_eq!(err.get("cancelled").and_then(Value::as_bool), Some(false));
    assert_eq!(err.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));

    f.server.push_step(reply("Recovered"));
    let second = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "replaced",
        BeginTurnOpts { stream_id: Some("second".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("replaced").await;
    assert!(!f.daemon.cancel("first", &first.owner.document_id));
    assert_eq!(second.owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("Recovered"));
    assert_eq!(first.owner.of("chat:done").len(), 0);
    f.daemon.stop().await;
}

/// ts: a failed final save reports the error and is retried once as the partial answer
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_final_save_reports_the_error_and_is_retried_once_as_the_partial_answer() {
    let writes = Arc::new(AtomicUsize::new(0));
    let writes_c = Arc::clone(&writes);
    let storage = Arc::new(FaultStorage {
        append: Some(Arc::new(move |store, chat_id, msg, meta| {
            if msg.get("role").and_then(Value::as_str) != Some("assistant") {
                return store.append_message(chat_id, msg, meta).map_err(|e| e.to_string());
            }
            let n = writes_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                return Err("disk full".to_owned());
            }
            store.append_message(chat_id, msg, meta).map_err(|e| e.to_string())
        })),
        remove: None,
    });
    let f = DaemonFixture::new(FixtureOptions { storage: Some(storage), ..FixtureOptions::default() }).await;
    f.server.push_step(reply("Answer"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "save-fault", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("save-fault").await;
    assert_eq!(turn.owner.of("chat:done").len(), 0);
    let err = &turn.owner.of("chat:error")[0];
    assert_eq!(err.get("message").and_then(Value::as_str), Some("disk full"));
    assert_eq!(err.get("cancelled").and_then(Value::as_bool), Some(false));
    assert_eq!(writes.load(Ordering::SeqCst), 2);
    assert_eq!(err.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
    let stored = assistant_messages(&f.daemon, "save-fault");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].get("content").and_then(Value::as_str), Some("Answer"));
    assert_eq!(stored[0].get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
    assert_session_released(&f.daemon, "save-fault");
    f.daemon.stop().await;
}

/// ts: a partial answer that cannot be saved still ends the run and frees the chat
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partial_answer_that_cannot_be_saved_still_ends_the_run_and_frees_the_chat() {
    let storage = Arc::new(FaultStorage {
        append: Some(Arc::new(|store, chat_id, msg, meta| {
            if msg.get("role").and_then(Value::as_str) == Some("assistant") {
                return Err("disk full".to_owned());
            }
            store.append_message(chat_id, msg, meta).map_err(|e| e.to_string())
        })),
        remove: None,
    });
    let f = DaemonFixture::new(FixtureOptions { storage: Some(storage), ..FixtureOptions::default() }).await;
    f.server.push_step(hang_after("Partial"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "lost-partial", BeginTurnOpts::default()).await.unwrap();
    let _ = turn.owner.next("chat:delta").await;
    f.daemon.cancel_chat("lost-partial", "user_stop").await;
    f.daemon.wait_for_chat_idle("lost-partial").await;
    assert_eq!(turn.owner.of("chat:error").len(), 1);
    assert!(!f.daemon.is_chat_busy("lost-partial"));
    assert_session_released(&f.daemon, "lost-partial");
    f.daemon.stop().await;
}

/// ts: shutdown stops running work, keeps its partial answer, and admits nothing more
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_stops_running_work_keeps_its_partial_answer_and_admits_nothing_more() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(hang_after("Partial"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "draining-run", BeginTurnOpts::default()).await.unwrap();
    let _ = turn.owner.next("chat:delta").await;
    let daemon_c = Arc::clone(&f.daemon);
    let stopping = tokio::spawn(async move { daemon_c.stop().await });
    wait_until(|| !f.daemon.turns.accepting(), "intake closed").await;
    assert!(f.daemon.begin_chat_turn("late", "stream", "owner").is_none());
    stopping.await.unwrap();
    assert_eq!(
        turn.owner.of("chat:error")[0]
            .get("timeline")
            .and_then(|t| t.get("cancellationOrigin"))
            .and_then(Value::as_str),
        Some("application_shutdown")
    );
    let saved: Vec<String> = assistant_messages(&f.daemon, "draining-run")
        .into_iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(saved, vec!["Partial"]);
    assert!(f.daemon.activity.snapshot().active_chat_ids.is_empty());
    assert_session_released(&f.daemon, "draining-run");
}

/// ts: a reservation that shutdown revoked cannot start afterwards
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reservation_that_shutdown_revoked_cannot_start_afterwards() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    create_daemon_chat(&f.daemon, "revoked", "Revoked", &f.workspace.id, None).unwrap();
    let owner = DaemonTurnOwnerClient::new("owner");
    let lease = f.daemon.begin_chat_turn("revoked", "stream", &owner.document_id).unwrap();
    lease.settle_async_work();
    f.daemon.stop().await;
    let started = f
        .daemon
        .start(
            "stream",
            DaemonTurnStartParams {
                chat_id: "revoked".to_owned(),
                workspace_id: f.workspace.id.clone(),
                provider_id: f.provider_id.clone(),
                model: "test".to_owned(),
                text: "Hello".to_owned(),
                usage_source: "chat".to_owned(),
                ..DaemonTurnStartParams::default()
            },
            owner.clone(),
        )
        .await
        .unwrap();
    assert!(!started);
    assert_eq!(f.server.request_count(), 0);
    assert!(owner.all_events().is_empty());
}

/// ts: idle waiters see work through a reservation handing off to its generation
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_waiters_see_work_through_a_reservation_handing_off_to_its_generation() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    create_daemon_chat(&f.daemon, "handoff", "Handoff", &f.workspace.id, None).unwrap();
    f.server.push_step(hang_after("Working"));
    let owner = DaemonTurnOwnerClient::new("owner");
    let lease = f.daemon.begin_chat_turn("handoff", "stream", &owner.document_id).unwrap();
    let idle = Arc::new(AtomicBool::new(false));
    let idle_c = Arc::clone(&idle);
    let daemon_c = Arc::clone(&f.daemon);
    let waiting = tokio::spawn(async move {
        daemon_c.wait_for_chat_idle("handoff").await;
        idle_c.store(true, Ordering::SeqCst);
    });
    f.daemon
        .chat_store
        .append_message("handoff", &json!({ "role": "user", "content": "Hello" }), AppendMeta::default())
        .unwrap();
    lease.settle_async_work();
    assert!(
        f.daemon
            .start(
                "stream",
                DaemonTurnStartParams {
                    chat_id: "handoff".to_owned(),
                    workspace_id: f.workspace.id.clone(),
                    provider_id: f.provider_id.clone(),
                    model: "test".to_owned(),
                    text: "Hello".to_owned(),
                    usage_source: "chat".to_owned(),
                    ..DaemonTurnStartParams::default()
                },
                owner.clone(),
            )
            .await
            .unwrap()
    );
    let _ = owner.next("chat:delta").await;
    tokio::task::yield_now().await;
    assert!(!idle.load(Ordering::SeqCst));
    assert!(f.daemon.is_chat_busy("handoff"));
    f.daemon.cancel_chat("handoff", "user_stop").await;
    waiting.await.unwrap();
    assert!(!f.daemon.is_chat_busy("handoff"));
    f.daemon.stop().await;
}

/// ts: every raised approval reports one decision, and it matches the outcome
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_raised_approval_reports_one_decision_and_it_matches_the_outcome() {
    async fn run_case(
        raised_err: bool,
        publish: impl Fn(&Arc<DaemonApprovals>, &aiden_approvals::coordinator::ToolApprovalPrompt) -> Result<(), String>
        + Send
        + Sync
        + 'static,
    ) -> (ApprovalOutcome, Vec<DaemonApprovalDecision>) {
        let decisions = Arc::new(Mutex::new(Vec::new()));
        let dec_c = Arc::clone(&decisions);
        let approvals = Arc::new(DaemonApprovals::new(DaemonApprovalsOptions {
            raised: Arc::new(move |_| if raised_err { Err("attention failed".to_owned()) } else { Ok(()) }),
            resolved: Arc::new(move |_, d| dec_c.lock().unwrap().push(d)),
            expiry_ms: 30_000,
        }));
        let app_c = Arc::clone(&approvals);
        let outcome = approvals
            .request(
                DaemonApprovalDescriptor {
                    stream_id: "stream".to_owned(),
                    tool_call_id: "call".to_owned(),
                    tool_name: "list_dir".to_owned(),
                    summary: "List".to_owned(),
                },
                CancellationToken::new(),
                "owner",
                move |prompt| publish(&app_c, prompt),
            )
            .await;
        let out = decisions.lock().unwrap().clone();
        (outcome, out)
    }

    assert_eq!(
        run_case(false, |a, p| {
            assert!(a.approve(&p.approval_id, DaemonApprovalDecision::Allow, "owner"));
            Ok(())
        })
        .await,
        (ApprovalOutcome::Allowed, vec![DaemonApprovalDecision::Allow])
    );

    assert_eq!(
        run_case(false, |a, p| {
            assert!(a.approve(&p.approval_id, DaemonApprovalDecision::Allow, "owner"));
            Err("send failed".to_owned())
        })
        .await,
        (ApprovalOutcome::Allowed, vec![DaemonApprovalDecision::Allow])
    );

    assert_eq!(
        run_case(false, |_, _| Err("send failed".to_owned())).await,
        (ApprovalOutcome::Unavailable, vec![DaemonApprovalDecision::Cancelled])
    );

    assert_eq!(
        run_case(true, |_, _| panic!("never delivered")).await,
        (ApprovalOutcome::Unavailable, vec![DaemonApprovalDecision::Cancelled])
    );

    assert_eq!(
        run_case(false, |a, p| {
            let a = Arc::clone(a);
            let id = p.approval_id.clone();
            tokio::spawn(async move {
                a.approve(&id, DaemonApprovalDecision::Deny, "owner");
            });
            Ok(())
        })
        .await,
        (ApprovalOutcome::Denied, vec![DaemonApprovalDecision::Deny])
    );
}

/// ts: an allowed tool call runs once, and only the owner or a host may answer
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowed_tool_call_runs_once_and_only_the_owner_or_a_host_may_answer() {
    let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Ask), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    let (owner, _, approval) =
        awaiting_approval(&f, "allow", "list_dir", json!({ "path": "." }), DaemonTurnOwnerClient::new("owner")).await;
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(approval.get("toolName").and_then(Value::as_str), Some("list_dir"));
    assert_eq!(approval.get("summary").and_then(Value::as_str), Some("List folder: ."));
    assert_eq!(f.daemon.activity.snapshot().approval_chat_ids, vec!["allow"]);
    assert!(!f.daemon.approve(&approval_id, DaemonApprovalDecision::Allow, "stranger"));
    assert!(!f.daemon.approve("approval_unknown", DaemonApprovalDecision::Allow, &owner.document_id));
    assert!(f.daemon.approve(&approval_id, DaemonApprovalDecision::Allow, &owner.document_id));
    assert!(!f.daemon.approve(&approval_id, DaemonApprovalDecision::Deny, &owner.document_id));
    assert!(!f.daemon.approve_as_host(&approval_id, DaemonApprovalDecision::Deny));
    f.daemon.wait_for_chat_idle("allow").await;
    assert_eq!(tool_result_phase(&owner).as_deref(), Some("result"));
    assert!(tool_result_seen(&f.server.request_bodies()[1]).contains("visible.txt"));
    assert_eq!(owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("Finished"));
    f.daemon.stop().await;
}

/// ts: a denied tool call never runs and the model hears the refusal
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_tool_call_never_runs_and_the_model_hears_the_refusal() {
    let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Ask), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    let (_, stream_id, approval) =
        awaiting_approval(&f, "deny", "list_dir", json!({ "path": "." }), DaemonTurnOwnerClient::new("owner")).await;
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap().to_owned();
    assert!(f.daemon.approve_as_host(&approval_id, DaemonApprovalDecision::Deny));
    f.daemon.wait_for_chat_idle("deny").await;
    let seen = tool_result_seen(&f.server.request_bodies()[1]);
    assert!(!seen.contains("visible.txt"));
    assert!(seen.contains("denied, changed or expired"));
    let res = f.daemon.runs.resolution(&approval_id).unwrap();
    assert_eq!(
        match res.resolution {
            aiden_chat_orchestration::host_runs::HostRunPromptResolution::Approval { decision } => decision,
            _ => "",
        },
        "deny"
    );
    assert!(f.daemon.runs.summary(&stream_id).is_some());
    f.daemon.stop().await;
}

/// ts: a stop during an approval wait cancels the prompt and the tool never runs
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_an_approval_wait_cancels_the_prompt_and_the_tool_never_runs() {
    let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Ask), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    let (owner, _, approval) =
        awaiting_approval(&f, "stop-approval", "list_dir", json!({ "path": "." }), DaemonTurnOwnerClient::new("owner"))
            .await;
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap().to_owned();
    f.daemon.cancel_chat("stop-approval", "user_stop").await;
    f.daemon.wait_for_chat_idle("stop-approval").await;
    assert!(!f.daemon.approve(&approval_id, DaemonApprovalDecision::Allow, &owner.document_id));
    let res = f.daemon.runs.resolution(&approval_id).unwrap();
    assert_eq!(
        match res.resolution {
            aiden_chat_orchestration::host_runs::HostRunPromptResolution::Approval { decision } => decision,
            _ => "",
        },
        "cancelled"
    );
    assert_eq!(f.server.request_count(), 1);
    assert_eq!(
        owner.of("chat:tool").into_iter().filter(|e| e.get("phase").and_then(Value::as_str) == Some("result")).count(),
        0
    );
    assert_eq!(owner.of("chat:error")[0].get("cancelled").and_then(Value::as_bool), Some(true));
    f.daemon.stop().await;
}

/// ts: access revoked during an approval wait wins over a later allow
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn access_revoked_during_an_approval_wait_wins_over_a_later_allow() {
    let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Ask), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    let (owner, _, approval) = awaiting_approval(
        &f,
        "revoke-approval",
        "list_dir",
        json!({ "path": "." }),
        DaemonTurnOwnerClient::new("owner"),
    )
    .await;
    let approval_id = approval.get("approvalId").and_then(Value::as_str).unwrap().to_owned();
    workspace_command(&f.dir, &["access", &f.workspace.id, "none"]).unwrap();
    assert!(f.daemon.approve(&approval_id, DaemonApprovalDecision::Allow, &owner.document_id));
    f.daemon.wait_for_chat_idle("revoke-approval").await;
    assert_eq!(
        owner.of("chat:tool").into_iter().filter(|e| e.get("phase").and_then(Value::as_str) == Some("result")).count(),
        0
    );
    assert_eq!(f.server.request_count(), 1);
    assert_eq!(owner.of("chat:error").len(), 1);
    f.daemon.stop().await;
}

/// ts: a tool request too large for the phone is refused without a prompt
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_request_too_large_for_the_phone_is_refused_without_a_prompt() {
    let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Ask), ..Default::default() }).await;
    f.server.push_step(call_tool("list_dir", json!({ "path": "x".repeat(2_000) })));
    f.server.push_step(reply("Finished"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "oversized", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("oversized").await;
    assert_eq!(turn.owner.of("chat:approval").len(), 0);
    assert!(tool_result_seen(&f.server.request_bodies()[1]).contains("approval display budget"));
    f.daemon.stop().await;
}

/// ts: a tool in a full-access workspace needs no prompt and one in a disabled workspace never runs
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_in_a_full_access_workspace_needs_no_prompt_and_one_in_a_disabled_workspace_never_runs() {
    let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Full), ..Default::default() }).await;
    std::fs::write(f.dir.join("visible.txt"), "x").unwrap();
    f.server.push_step(call_tool("list_dir", json!({ "path": "." })));
    f.server.push_step(reply("Finished"));
    let open =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "full-access", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("full-access").await;
    assert_eq!(open.owner.of("chat:approval").len(), 0);
    assert!(tool_result_seen(&f.server.request_bodies()[1]).contains("visible.txt"));

    workspace_command(&f.dir, &["access", &f.workspace.id, "none"]).unwrap();
    f.server.push_step(call_tool("list_dir", json!({ "path": "." })));
    f.server.push_step(reply("Finished"));
    let closed =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "no-access", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("no-access").await;
    assert_eq!(closed.owner.of("chat:approval").len(), 0);
    let last = f.server.request_bodies().pop().unwrap();
    assert!(!tool_result_seen(&last).contains("visible.txt"));
    f.daemon.stop().await;
}

/// ts: a native visual on a served chat is saved on the reply and reaches the phone as its text, as Aiden was told
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_visual_on_a_served_chat_is_saved_on_the_reply_and_reaches_the_phone_as_its_text() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let markup = r#"<Visual title="Revenue"><Data name="months">[{"month":"Jan","revenue":1200}]</Data><Chart kind="bar" data={$months} x="month" y="revenue" label="By month" /></Visual>"#;
    f.server.push_step(call_tool("render_ui", json!({ "title": "Revenue", "markup": markup })));
    f.server.push_step(reply("Here is revenue."));
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "visual", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("visual").await;
    let seen = tool_result_seen(&f.server.request_bodies()[1]);
    assert!(
        seen.contains(r#"Shown as text: phones and Macs paired to this server show \"Revenue\" as the text below"#),
        "{seen}"
    );
    let msgs = assistant_messages(&f.daemon, "visual");
    assert_eq!(msgs[0].get("content").and_then(Value::as_str), Some("Here is revenue."));
    let visual = &msgs[0].get("uiVisuals").and_then(Value::as_array).unwrap()[0];
    let visual_tool_call_id = visual.get("toolCallId").and_then(Value::as_str).unwrap();
    let steps = msgs[0].get("timeline").and_then(|t| t.get("steps")).and_then(Value::as_array).unwrap();
    assert!(steps.iter().any(|s| s.get("toolCallId").and_then(Value::as_str) == Some(visual_tool_call_id)));

    let chat_obj = f.daemon.chat_store.get("visual").unwrap().unwrap();
    let projected = project_aiden_remote_chat(&chat_obj).unwrap();
    let proj_asst = projected
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .unwrap();
    let proj_visuals = proj_asst.get("visuals").and_then(Value::as_array).unwrap();
    assert_eq!(proj_visuals.len(), 1);
    let fallback = proj_visuals[0].get("fallbackText").and_then(Value::as_str).unwrap();
    assert_eq!(fallback, "By month (bar chart, 1 points)\nmonth: Jan · revenue: 1,200");
    f.daemon.stop().await;
}

/// ts: shutdown waits for a cancelled reservation whose append is still in flight
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_waits_for_a_cancelled_reservation_whose_append_is_still_in_flight() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let lease = f.daemon.begin_chat_turn("cancelled-append", "stream", "owner");
    assert!(lease.is_some());
    let lease = lease.unwrap();
    lease.reserve_append_payload(100.0).unwrap();
    f.daemon.cancel_chat("cancelled-append", "chat_deletion").await;
    assert!(f.daemon.is_chat_busy("cancelled-append"));
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_c = Arc::clone(&stopped);
    let daemon_c = Arc::clone(&f.daemon);
    let stopping = tokio::spawn(async move {
        daemon_c.stop().await;
        stopped_c.store(true, Ordering::SeqCst);
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!stopped.load(Ordering::SeqCst));
    assert!(!f.daemon.turns.accepting());
    assert!(f.daemon.begin_chat_turn("other", "stream-2", "owner").is_none());
    lease.settle_async_work();
    stopping.await.unwrap();
    assert!(!f.daemon.is_chat_busy("cancelled-append"));
}

/// ts: a stop during any Bot authority check before the prompt keeps the provider request from going out
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_any_bot_authority_check_before_the_prompt_keeps_the_provider_request_from_going_out() {
    for stop_at in [1usize, 2, 3] {
        let f = DaemonFixture::new(FixtureOptions::default()).await;
        let chat_id = format!("bot-{stop_at}");
        let checks = Arc::new(AtomicUsize::new(0));
        let daemon_c = Arc::clone(&f.daemon);
        let chat_c = chat_id.clone();
        f.daemon.set_bots(DaemonBotRuntime {
            managed_workspace_id: "bot-workspace".to_owned(),
            instructions: Arc::new(|_| Box::pin(async { Ok("Be brief.".to_owned()) })),
            working_directory: Arc::new(|_| Box::pin(async { Err("no hooks here".to_owned()) })),
            tools: Vec::new(),
            revalidate_before_effect: Arc::new(move |_| {
                let c = checks.fetch_add(1, Ordering::SeqCst) + 1;
                let d = Arc::clone(&daemon_c);
                let cid = chat_c.clone();
                Box::pin(async move {
                    if c == stop_at {
                        d.cancel_chat(&cid, "user_stop").await;
                    }
                    Ok(())
                })
            }),
        });
        let owner = DaemonTurnOwnerClient::new("owner");
        let _ = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            &chat_id,
            BeginTurnOpts {
                owner: Some(owner.clone()),
                bot_audience_id: Some("audience".to_owned()),
                ..BeginTurnOpts::default()
            },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle(&chat_id).await;
        assert_eq!(f.server.request_count(), 0, "stop_at={stop_at}");
        assert_eq!(owner.of("chat:error")[0].get("cancelled").and_then(Value::as_bool), Some(true));
        assert_eq!(
            owner.of("chat:error")[0].get("timeline").and_then(|t| t.get("cancellationOrigin")).and_then(Value::as_str),
            Some("user_stop")
        );
        f.daemon.stop().await;
    }
}

/// ts: a stop during a Bot tool's authority check keeps the tool from running
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_a_bot_tools_authority_check_keeps_the_tool_from_running() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let stopping = Arc::new(AtomicBool::new(false));
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_c = Arc::clone(&ran);
    let probe = DaemonCustomTool {
        name: "probe".to_owned(),
        description: "Probe".to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        sequential: false,
        execute: Arc::new(move |_, _, _| {
            ran_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("ran".to_owned()) })
        }),
    };
    let stopping_c = Arc::clone(&stopping);
    let daemon_c = Arc::clone(&f.daemon);
    f.daemon.set_bots(DaemonBotRuntime {
        managed_workspace_id: "bot-workspace".to_owned(),
        instructions: Arc::new(|_| Box::pin(async { Ok("Be brief.".to_owned()) })),
        working_directory: Arc::new(|_| Box::pin(async { Err("no hooks here".to_owned()) })),
        tools: vec![probe],
        revalidate_before_effect: Arc::new(move |_| {
            let s = stopping_c.load(Ordering::SeqCst);
            let d = Arc::clone(&daemon_c);
            Box::pin(async move {
                if s {
                    d.cancel_chat("bot-tool", "user_stop").await;
                }
                Ok(())
            })
        }),
    });
    let stopping_step = Arc::clone(&stopping);
    f.server.push_step(Box::new(move |stream, body, headers| {
        stopping_step.store(true, Ordering::SeqCst);
        call_tool("probe", json!({}))(stream, body, headers);
    }));
    f.server.push_step(reply("Finished"));
    let owner = DaemonTurnOwnerClient::new("owner");
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "bot-tool",
        BeginTurnOpts {
            owner: Some(owner.clone()),
            bot_audience_id: Some("audience".to_owned()),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("bot-tool").await;
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    assert_eq!(owner.of("chat:error")[0].get("cancelled").and_then(Value::as_bool), Some(true));
    f.daemon.stop().await;
}

/// ts: a stop during a tool batch shows each unfinished call as stopped and the later call never runs
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_a_tool_batch_shows_each_unfinished_call_as_stopped_and_the_later_call_never_runs() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let after_ran = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(tokio::sync::Notify::new());
    let started_flag = Arc::new(AtomicBool::new(false));
    let started_c = Arc::clone(&started);
    let started_f = Arc::clone(&started_flag);
    let slow = DaemonCustomTool {
        name: "slow".to_owned(),
        description: "Slow".to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        sequential: true,
        execute: Arc::new(move |_, _, cancel| {
            started_f.store(true, Ordering::SeqCst);
            started_c.notify_waiters();
            Box::pin(async move {
                cancel.cancelled().await;
                Err("aborted".to_owned())
            })
        }),
    };
    let after_c = Arc::clone(&after_ran);
    let after = DaemonCustomTool {
        name: "after".to_owned(),
        description: "After".to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        sequential: true,
        execute: Arc::new(move |_, _, _| {
            after_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("ran".to_owned()) })
        }),
    };
    f.daemon.set_bots(DaemonBotRuntime {
        managed_workspace_id: "bot-workspace".to_owned(),
        instructions: Arc::new(|_| Box::pin(async { Ok("Be brief.".to_owned()) })),
        working_directory: Arc::new(|_| Box::pin(async { Err("no hooks here".to_owned()) })),
        tools: vec![slow, after],
        revalidate_before_effect: Arc::new(|_| Box::pin(async { Ok(()) })),
    });
    f.server.push_step(call_tools(vec![("slow".to_owned(), json!({})), ("after".to_owned(), json!({}))]));
    f.server.push_step(reply("Finished"));
    let owner = DaemonTurnOwnerClient::new("owner");
    let _ = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "batch-stop",
        BeginTurnOpts {
            owner: Some(owner.clone()),
            bot_audience_id: Some("audience".to_owned()),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    wait_until(|| started_flag.load(Ordering::SeqCst), "slow tool started").await;
    f.daemon.cancel_chat("batch-stop", "user_stop").await;
    f.daemon.wait_for_chat_idle("batch-stop").await;
    assert_eq!(after_ran.load(Ordering::SeqCst), 0);
    assert_eq!(f.server.request_count(), 1);
    let ended = &owner.of("chat:error")[0];
    assert_eq!(ended.get("cancelled").and_then(Value::as_bool), Some(true));
    let tool_steps: Vec<(String, String, bool)> = ended
        .get("timeline")
        .and_then(|t| t.get("steps"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|s| s.get("kind").and_then(Value::as_str) == Some("tool"))
        .map(|s| {
            (
                s.get("toolName").and_then(Value::as_str).unwrap_or("").to_owned(),
                s.get("status").and_then(Value::as_str).unwrap_or("").to_owned(),
                s.get("stoppedByUser").and_then(Value::as_bool).unwrap_or(false),
            )
        })
        .collect();
    assert_eq!(
        tool_steps,
        vec![("slow".to_owned(), "cancelled".to_owned(), true), ("after".to_owned(), "cancelled".to_owned(), true)]
    );
    f.daemon.stop().await;
}

/// ts: a run whose session lease cannot be removed still reports idle
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_whose_session_lease_cannot_be_removed_still_reports_idle() {
    if rustix::process::getuid().as_raw() == 0 {
        return;
    }
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(hang_after("Partial"));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "stuck-release", BeginTurnOpts::default()).await.unwrap();
    let _ = turn.owner.next("chat:delta").await;
    let journals = f.dir.join("daemon-chats").join("journals");
    std::fs::set_permissions(&journals, std::fs::Permissions::from_mode(0o500)).unwrap();
    let wait_res = tokio::time::timeout(Duration::from_secs(5), async {
        f.daemon.cancel_chat("stuck-release", "user_stop").await;
        f.daemon.wait_for_chat_idle("stuck-release").await;
    })
    .await;
    std::fs::set_permissions(&journals, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(wait_res.is_ok(), "the idle waiter never woke");
    assert!(!f.daemon.is_chat_busy("stuck-release"));
    f.daemon.stop().await;
}

/// ts: an interrupted chat deletion blocks new turns and finishes when the server starts without Remote
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_chat_deletion_blocks_new_turns_and_finishes_when_the_server_starts_without_remote() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    std::fs::set_permissions(&f.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    create_daemon_chat(&f.daemon, "half-deleted", "Half deleted", &f.workspace.id, None).unwrap();
    create_daemon_chat(&f.daemon, "kept", "Kept", &f.workspace.id, None).unwrap();
    let sp = f.daemon.session_path("half-deleted");
    std::fs::create_dir_all(sp.parent().unwrap()).unwrap();
    std::fs::write(&sp, "{}\n").unwrap();
    atomic_json(&f.dir.join("daemon-chat-deletions.json"), &json!(["half-deleted"])).unwrap();

    let restarted = DaemonChats::new(&f.dir);
    assert!(restarted.begin_chat_turn("half-deleted", "stream", "owner").is_none());
    restarted.stop().await;

    let shutdown = CancellationToken::new();
    let shutdown_on_ready = shutdown.clone();
    let home_dir = f.dir.parent().unwrap_or_else(|| std::path::Path::new("/tmp"));
    let env = EnvSnapshot::from_pairs([("HOME", home_dir.to_string_lossy().as_ref())]);
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&f.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let stderr_ready = Arc::new(AtomicBool::new(false));
    let stderr_ready_c = Arc::clone(&stderr_ready);
    let serve_args: Vec<String> = vec!["--no-remote".to_owned(), "--no-pair".to_owned()];
    aiden_server::serve_startup::serve_command(
        &f.dir,
        &serve_args,
        aiden_server::serve_startup::ServeCommandContext {
            shutdown,
            stderr: Arc::new(move |line: &str| {
                if line.contains("Aiden scheduler listening at") {
                    stderr_ready_c.store(true, Ordering::SeqCst);
                    shutdown_on_ready.cancel();
                }
            }),
            ..aiden_server::serve_startup::ServeCommandContext::default()
        },
        &env,
    )
    .await
    .unwrap();
    assert!(stderr_ready.load(Ordering::SeqCst), "serve_command should have reached serving readiness");

    let after = DaemonChats::new(&f.dir);
    assert!(after.chat_store.get("half-deleted").unwrap().is_none());
    assert!(!after.session_path("half-deleted").exists());
    assert_eq!(read_json_file(&f.dir.join("daemon-chat-deletions.json")), json!([]));
    assert!(after.chat_store.get("kept").unwrap().is_some());
    let lease = after.begin_chat_turn("kept", "stream", "owner").unwrap();
    lease.settle_async_work();
    lease.release();
    after.stop().await;
    f.daemon.stop().await;
}

/// ts: a deletion record that is ${name} closes every chat and refuses to start
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deletion_record_that_is_corrupt_closes_every_chat_and_refuses_to_start() {
    for (name, record) in [("malformed", "{ not json"), ("a non-list", "{}"), ("a list of non-ids", "[123]")] {
        let dir = tempfile::tempdir().unwrap();
        let home_dir = dir.path().join("home");
        let agent_dir = dir.path().join("agent");
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::set_permissions(&agent_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(agent_dir.join("daemon-chat-deletions.json"), record).unwrap();
        let daemon = DaemonChats::new(&agent_dir);
        assert!(
            daemon.begin_chat_turn("maybe-deleted", "stream", "owner").is_none(),
            "{name}: every chat must stay closed"
        );
        let err = daemon.recover_chat_deletions().await.unwrap_err();
        assert!(err.contains("deletion"), "{name}: {err}");
        let env = EnvSnapshot::from_pairs([("HOME", home_dir.to_string_lossy().as_ref())]);
        let serve_args: Vec<String> = vec!["--no-remote".to_owned(), "--no-pair".to_owned()];
        let serve_err = aiden_server::serve_startup::serve_command(
            &agent_dir,
            &serve_args,
            aiden_server::serve_startup::ServeCommandContext::default(),
            &env,
        )
        .await
        .expect_err("serve_command must fail");
        assert!(serve_err.contains("deletion"), "{name}: {serve_err}");
        assert!(!agent_dir.join("serve.lock").exists());
        daemon.stop().await;
    }
}

/// ts: a deletion that cannot finish keeps its chat closed without stopping the rest of the daemon
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deletion_that_cannot_finish_keeps_its_chat_closed_without_stopping_the_rest_of_the_daemon() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    create_daemon_chat(&f.daemon, "stuck", "Stuck", &f.workspace.id, None).unwrap();
    atomic_json(&f.dir.join("daemon-chat-deletions.json"), &json!(["stuck"])).unwrap();
    let fail_remove = Arc::new(AtomicBool::new(true));
    let fail_c = Arc::clone(&fail_remove);
    let stuck_path = f.daemon.session_path("stuck");
    let storage = Arc::new(FaultStorage {
        append: None,
        remove: Some(Arc::new(move |p| {
            if fail_c.load(Ordering::SeqCst) && p == stuck_path {
                return Err("disk fault".to_owned());
            }
            if p.exists() {
                std::fs::remove_file(p).map_err(|e| e.to_string())?;
            }
            Ok(())
        })),
    });
    let restarted = DaemonChats::with_options(&f.dir, DaemonChatsOptions { storage, ..DaemonChatsOptions::default() });
    let err = restarted.recover_chat_deletions().await.unwrap_err();
    assert!(err.contains("disk fault"), "{err}");
    assert!(restarted.begin_chat_turn("stuck", "stream", "owner").is_none());
    assert_eq!(read_json_file(&f.dir.join("daemon-chat-deletions.json")), json!(["stuck"]));

    fail_remove.store(false, Ordering::SeqCst);
    restarted.recover_chat_deletions().await.unwrap();
    assert!(restarted.chat_store.get("stuck").unwrap().is_none());
    let lease = restarted.begin_chat_turn("stuck", "stream", "owner").unwrap();
    lease.settle_async_work();
    lease.release();
    restarted.stop().await;
    f.daemon.stop().await;
}

/// ts: an unanswered approval expires, is journaled as expired, and cannot be answered late
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_approval_expires_is_journaled_as_expired_and_cannot_be_answered_late() {
    let resolved = Arc::new(Mutex::new(Vec::<(String, DaemonApprovalDecision)>::new()));
    let res_c = Arc::clone(&resolved);
    let approvals = DaemonApprovals::new(DaemonApprovalsOptions {
        raised: Arc::new(|_| Ok(())),
        resolved: Arc::new(move |id, d| res_c.lock().unwrap().push((id.to_owned(), d))),
        expiry_ms: 15,
    });
    let published = Arc::new(Mutex::new(String::new()));
    let pub_c = Arc::clone(&published);
    let outcome = approvals
        .request(
            DaemonApprovalDescriptor {
                stream_id: "stream".to_owned(),
                tool_call_id: "call".to_owned(),
                tool_name: "list_dir".to_owned(),
                summary: "List".to_owned(),
            },
            CancellationToken::new(),
            "owner",
            move |p| {
                *pub_c.lock().unwrap() = p.approval_id.clone();
                Ok(())
            },
        )
        .await;
    let id = published.lock().unwrap().clone();
    assert_ne!(outcome, ApprovalOutcome::Allowed);
    assert_eq!(*resolved.lock().unwrap(), vec![(id.clone(), DaemonApprovalDecision::Expired)]);
    assert!(!approvals.approve(&id, DaemonApprovalDecision::Allow, "owner"));
}

/// ts: an approval is never published to a run that is already stopping, and a failed publish fails closed
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_is_never_published_to_a_run_that_is_already_stopping_and_a_failed_publish_fails_closed() {
    let raised = Arc::new(Mutex::new(Vec::<String>::new()));
    let resolved = Arc::new(Mutex::new(Vec::<String>::new()));
    let r_c = Arc::clone(&raised);
    let res_c = Arc::clone(&resolved);
    let stopped_approvals = DaemonApprovals::new(DaemonApprovalsOptions {
        raised: Arc::new(move |p| {
            r_c.lock().unwrap().push(p.approval_id.clone());
            Ok(())
        }),
        resolved: Arc::new(move |id, _| res_c.lock().unwrap().push(id.to_owned())),
        expiry_ms: 30_000,
    });
    let token = CancellationToken::new();
    token.cancel();
    let outcome = stopped_approvals
        .request(
            DaemonApprovalDescriptor {
                stream_id: "stream".to_owned(),
                tool_call_id: "call".to_owned(),
                tool_name: "list_dir".to_owned(),
                summary: "List".to_owned(),
            },
            token,
            "owner",
            |_| panic!("must not publish to already-stopping run"),
        )
        .await;
    assert_ne!(outcome, ApprovalOutcome::Allowed);
    assert!(raised.lock().unwrap().is_empty());
    assert!(resolved.lock().unwrap().is_empty());

    let b_raised = Arc::new(Mutex::new(Vec::<String>::new()));
    let b_resolved = Arc::new(Mutex::new(Vec::<String>::new()));
    let br_c = Arc::clone(&b_raised);
    let bres_c = Arc::clone(&b_resolved);
    let broken = DaemonApprovals::new(DaemonApprovalsOptions {
        raised: Arc::new(move |p| {
            br_c.lock().unwrap().push(p.approval_id.clone());
            Ok(())
        }),
        resolved: Arc::new(move |id, _| bres_c.lock().unwrap().push(id.to_owned())),
        expiry_ms: 30_000,
    });
    let outcome2 = broken
        .request(
            DaemonApprovalDescriptor {
                stream_id: "stream".to_owned(),
                tool_call_id: "call".to_owned(),
                tool_name: "list_dir".to_owned(),
                summary: "List".to_owned(),
            },
            CancellationToken::new(),
            "owner",
            |_| Err("owner gone".to_owned()),
        )
        .await;
    assert_ne!(outcome2, ApprovalOutcome::Allowed);
    assert_eq!(*b_resolved.lock().unwrap(), *b_raised.lock().unwrap());
}

/// ts: the journal records how a published approval really ended
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_journal_records_how_a_published_approval_really_ended() {
    let resolved = Arc::new(Mutex::new(Vec::<(String, DaemonApprovalDecision)>::new()));
    let res_c = Arc::clone(&resolved);
    let approvals = Arc::new(DaemonApprovals::new(DaemonApprovalsOptions {
        raised: Arc::new(|_| Ok(())),
        resolved: Arc::new(move |id, d| res_c.lock().unwrap().push((id.to_owned(), d))),
        expiry_ms: 30_000,
    }));
    let token = CancellationToken::new();
    let answered = Arc::new(Mutex::new(Vec::<String>::new()));

    let mut handles = Vec::new();
    for i in 0..3 {
        let app = Arc::clone(&approvals);
        let tok = token.clone();
        let ans = Arc::clone(&answered);
        handles.push(tokio::spawn(async move {
            app.request(
                DaemonApprovalDescriptor {
                    stream_id: "stream".to_owned(),
                    tool_call_id: "call".to_owned(),
                    tool_name: "list_dir".to_owned(),
                    summary: "List".to_owned(),
                },
                tok,
                "owner",
                move |p| {
                    ans.lock().unwrap().push(p.approval_id.clone());
                    Ok(())
                },
            )
            .await
        }));
        wait_until(|| answered.lock().unwrap().len() == i + 1, "approval raised in order").await;
    }
    let ids = answered.lock().unwrap().clone();
    assert!(approvals.approve(&ids[0], DaemonApprovalDecision::Allow, "owner"));
    assert!(approvals.approve_as_host(&ids[1], DaemonApprovalDecision::Deny));
    token.cancel();

    let o0 = handles.remove(0).await.unwrap();
    let o1 = handles.remove(0).await.unwrap();
    let o2 = handles.remove(0).await.unwrap();
    assert_eq!(o0, ApprovalOutcome::Allowed);
    assert_eq!(o1, ApprovalOutcome::Denied);
    assert_ne!(o2, ApprovalOutcome::Allowed);
    let mut got = resolved.lock().unwrap().clone();
    got.sort_by_key(|(id, _)| ids.iter().position(|x| x == id).unwrap_or(99));
    assert_eq!(
        got,
        vec![
            (ids[0].clone(), DaemonApprovalDecision::Allow),
            (ids[1].clone(), DaemonApprovalDecision::Deny),
            (ids[2].clone(), DaemonApprovalDecision::Cancelled),
        ]
    );
}

/// ts: custody follows the reservation to its one holder and ignores events that do not apply
#[test]
fn custody_follows_the_reservation_to_its_one_holder_and_ignores_events_that_do_not_apply() {
    let reserved = transition_daemon_chat(None, DaemonChatEvent::Reserved);
    let settled = transition_daemon_chat(reserved, DaemonChatEvent::PreparationSettled);
    assert_eq!(reserved, Some(DaemonChatCustody::Lease { preparation: LeasePreparation::Pending }));
    assert_eq!(transition_daemon_chat(settled, DaemonChatEvent::LeaseRevoked), None);
    assert_eq!(transition_daemon_chat(reserved, DaemonChatEvent::LeaseRevoked), Some(DaemonChatCustody::Settling));
    assert_eq!(
        transition_daemon_chat(
            transition_daemon_chat(reserved, DaemonChatEvent::LeaseRevoked),
            DaemonChatEvent::PreparationSettled
        ),
        None
    );
    assert_eq!(transition_daemon_chat(reserved, DaemonChatEvent::GenerationRegistered), reserved);
    let running = transition_daemon_chat(settled, DaemonChatEvent::GenerationRegistered);
    assert_eq!(running, Some(DaemonChatCustody::Generation));
    for ev in [
        DaemonChatEvent::Reserved,
        DaemonChatEvent::PreparationSettled,
        DaemonChatEvent::LeaseRevoked,
        DaemonChatEvent::GenerationRegistered,
    ] {
        assert_eq!(transition_daemon_chat(running, ev), running);
    }
    assert_eq!(transition_daemon_chat(running, DaemonChatEvent::GenerationReleased), None);
    for ev in [
        DaemonChatEvent::PreparationSettled,
        DaemonChatEvent::LeaseRevoked,
        DaemonChatEvent::GenerationRegistered,
        DaemonChatEvent::GenerationReleased,
    ] {
        assert_eq!(transition_daemon_chat(None, ev), None);
    }
}

/// ts: a lease that lost its chat cannot move the turn that replaced it
#[test]
fn a_lease_that_lost_its_chat_cannot_move_the_turn_that_replaced_it() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = DaemonChats::new(dir.path());
    let owner = DaemonTurnOwner::<DaemonGenerationRun>::new(daemon.admission.clone(), Arc::new(|_| false), Some(3));
    let first = owner.begin("chat", "first", "owner").unwrap();
    first.settle_async_work();
    first.release();
    let second = owner.begin("chat", "second", "owner").unwrap();
    first.release();
    first.settle_async_work();
    assert!(owner.is_busy("chat"));
    second.settle_async_work();
    let run = DaemonGenerationRun::new("second", "owner", None);
    assert!(owner.handoff("chat", "second", "owner", Arc::clone(&run), || Ok::<(), String>(())).unwrap());
    first.release();
    assert_eq!(owner.run("chat").unwrap().instance_id(), run.instance_id());
    let stale = DaemonGenerationRun::new("stale", "owner", None);
    assert!(!owner.release("chat", &stale));
    assert_eq!(owner.run("chat").unwrap().instance_id(), run.instance_id());
    assert!(owner.release("chat", &run));
    assert!(!owner.is_busy("chat"));
}

/// ts: a handoff that fails leaves the turn to its reservation
#[test]
fn a_handoff_that_fails_leaves_the_turn_to_its_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = DaemonChats::new(dir.path());
    let owner = DaemonTurnOwner::<DaemonGenerationRun>::new(daemon.admission.clone(), Arc::new(|_| false), Some(3));
    let lease = owner.begin("chat", "turn", "owner").unwrap();
    let run1 = DaemonGenerationRun::new("turn", "owner", None);
    assert!(!owner.handoff("chat", "turn", "owner", run1, || -> Result<(), String> { panic!("not settled") }).unwrap());
    lease.settle_async_work();
    let run2 = DaemonGenerationRun::new("other", "owner", None);
    assert!(
        !owner.handoff("chat", "other", "owner", run2, || -> Result<(), String> { panic!("another turn") }).unwrap()
    );
    assert!(owner.run("chat").is_none());
    assert!(owner.is_busy("chat"));
    lease.release();
    assert!(!owner.is_busy("chat"));
}

/// ts: generated event orders keep one holder per chat, capacity, and honest idle answers
#[tokio::test(flavor = "current_thread")]
async fn generated_event_orders_keep_one_holder_per_chat_capacity_and_honest_idle_answers() {
    fn next_rand(state: &mut u32, limit: usize) -> usize {
        *state = state.wrapping_add(0x6d2b_79f5);
        let mut v = (*state ^ (*state >> 15)).wrapping_mul(1 | *state);
        v = v.wrapping_add((v ^ (v >> 7)).wrapping_mul(61 | v)) ^ v;
        ((v ^ (v >> 14)) as usize) % limit
    }

    struct LeaseModel {
        lease: aiden_server::daemon_turns::DaemonTurnLease,
        turn: String,
        live: bool,
        settled: bool,
    }

    let dir = tempfile::tempdir().unwrap();
    let chats = ["a", "b", "c", "d", "e"];
    for seed in 1u32..=40 {
        let daemon = DaemonChats::new(dir.path());
        let owner = Arc::new(DaemonTurnOwner::<DaemonGenerationRun>::new(
            daemon.admission.clone(),
            Arc::new(|_| false),
            Some(3),
        ));
        let mut rng = seed;
        let mut leases: HashMap<&str, LeaseModel> = HashMap::new();
        let mut runs: HashMap<&str, Arc<DaemonGenerationRun>> = HashMap::new();
        let mut idle_flags: HashMap<&str, Arc<AtomicBool>> = HashMap::new();

        for step in 0..300 {
            let chat = chats[next_rand(&mut rng, chats.len())];
            let action = next_rand(&mut rng, 6);
            match action {
                0 => {
                    let mut live_chats: HashSet<&str> = runs.keys().copied().collect();
                    for (&cid, l) in &leases {
                        if l.live {
                            live_chats.insert(cid);
                        }
                    }
                    let blocked = leases.contains_key(chat) || runs.contains_key(chat) || live_chats.len() >= 3;
                    let turn_id = format!("turn-{step}");
                    let begun = owner.begin(chat, &turn_id, "owner");
                    assert_eq!(begun.is_none(), blocked, "seed={seed} step={step} chat={chat}");
                    if let Some(lease) = begun {
                        leases.insert(chat, LeaseModel { lease, turn: turn_id, live: true, settled: false });
                    }
                }
                1 => {
                    if let Some(l) = leases.get_mut(chat) {
                        l.lease.settle_async_work();
                        l.settled = true;
                        if !l.live {
                            leases.remove(chat);
                        }
                    }
                }
                2 => {
                    if let Some(l) = leases.get_mut(chat)
                        && l.live
                    {
                        l.lease.release();
                        l.live = false;
                        if l.settled {
                            leases.remove(chat);
                        }
                    }
                }
                3 => {
                    if leases.get(chat).is_some_and(|l| l.live && l.settled) {
                        let l = leases.remove(chat).unwrap();
                        let run = DaemonGenerationRun::new(&l.turn, "owner", None);
                        assert!(
                            owner.handoff(chat, &l.turn, "owner", Arc::clone(&run), || Ok::<(), String>(())).unwrap()
                        );
                        runs.insert(chat, run);
                    }
                }
                4 => {
                    if let Some(run) = runs.remove(chat) {
                        assert!(owner.release(chat, &run));
                        run.mark_released();
                    }
                }
                5 if !idle_flags.contains_key(chat) && (leases.contains_key(chat) || runs.contains_key(chat)) => {
                    let flag = Arc::new(AtomicBool::new(false));
                    let flag_c = Arc::clone(&flag);
                    let owner_c = Arc::clone(&owner);
                    let cid = chat.to_owned();
                    tokio::spawn(async move {
                        owner_c.wait_for_idle(&cid).await;
                        flag_c.store(true, Ordering::SeqCst);
                    });
                    idle_flags.insert(chat, flag);
                }
                _ => {}
            }
            for &id in &chats {
                assert_eq!(
                    owner.is_busy(id),
                    leases.contains_key(id) || runs.contains_key(id),
                    "seed={seed} step={step} id={id}"
                );
            }
            tokio::task::yield_now().await;
            let done_idle: Vec<&str> =
                idle_flags.iter().filter(|(_, flag)| flag.load(Ordering::SeqCst)).map(|(&id, _)| id).collect();
            for id in done_idle {
                assert!(!owner.is_busy(id), "seed={seed}: idle waiter woke while {id} held");
                idle_flags.remove(id);
            }
        }
        let remaining: HashSet<String> = owner.close_intake().into_iter().collect();
        let expected: HashSet<String> = leases.keys().chain(runs.keys()).map(|s| (*s).to_owned()).collect();
        assert_eq!(remaining, expected, "seed={seed}");
        assert!(owner.begin("z", "late", "owner").is_none());
        for (cid, l) in leases {
            l.lease.settle_async_work();
            l.lease.release();
            assert!(!owner.is_busy(cid));
        }
        for (cid, run) in runs {
            owner.release(cid, &run);
            run.mark_released();
        }
    }
}

/// Blocker 2: `list_dir` refuses absolute paths outside the workspace, `..` traversal, outside
/// symlinks, `.env`, and protected credential paths while allowing valid workspace subdirectories.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_dir_enforces_workspace_containment_and_secret_path_policy() {
    let f = SeparatedFixture::new(false, None);
    let outside = f.root.join("outside-secret");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret-file.txt"), "top-secret").unwrap();
    std::fs::create_dir_all(f.ws_dir.join("allowed")).unwrap();
    std::fs::write(f.ws_dir.join("allowed/ok.txt"), "ok").unwrap();
    std::fs::write(f.ws_dir.join(".env"), "API_KEY=secret\n").unwrap();
    std::fs::create_dir_all(f.ws_dir.join(".ssh")).unwrap();
    std::fs::write(f.ws_dir.join(".ssh/id_rsa"), "private-key").unwrap();
    std::os::unix::fs::symlink(&outside, f.ws_dir.join("escape-link")).unwrap();

    let ws_str = f.ws_dir.to_string_lossy().into_owned();
    let ws = workspace_command(&f.agent_dir, &["add", &ws_str]).unwrap();
    let ws = workspace_command(&f.agent_dir, &["access", &ws.id, "full"]).unwrap();

    let outside_abs = outside.to_string_lossy().into_owned();
    f.server.push_step(call_tools(vec![
        ("list_dir".to_owned(), json!({ "path": outside_abs })),
        ("list_dir".to_owned(), json!({ "path": "../outside-secret" })),
        ("list_dir".to_owned(), json!({ "path": "escape-link" })),
        ("list_dir".to_owned(), json!({ "path": ".env" })),
        ("list_dir".to_owned(), json!({ "path": ".ssh" })),
        ("list_dir".to_owned(), json!({ "path": "allowed" })),
    ]));
    f.server.push_step(reply("Checked."));

    let turn = begin_turn(&f.daemon, &ws, &f.provider_id, "containment", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("containment").await;
    assert_eq!(turn.owner.of("chat:done").len(), 1);

    let reqs = f.server.request_bodies();
    assert!(reqs.len() >= 2, "expected follow-up request with tool results");
    let tool_msgs: Vec<String> = reqs[1]
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(tool_msgs.len(), 6, "expected 6 tool results: {tool_msgs:?}");
    for (idx, msg) in tool_msgs.iter().take(3).enumerate() {
        assert!(msg.contains("outside the workspace"), "escape #{idx} was not blocked: {msg}");
        assert!(!msg.contains("secret-file.txt"), "escape #{idx} leaked outside contents: {msg}");
    }
    assert!(tool_msgs[3].contains(".env"), "expected .env refusal: {}", tool_msgs[3]);
    assert!(
        tool_msgs[4].contains("credential") || tool_msgs[4].contains("blocked") || tool_msgs[4].contains("refuse"),
        "expected .ssh credential refusal: {}",
        tool_msgs[4]
    );
    assert!(!tool_msgs[4].contains("id_rsa"), ".ssh leaked contents: {}", tool_msgs[4]);
    assert!(tool_msgs[5].contains("ok.txt"), "valid workspace subdir should list ok.txt: {}", tool_msgs[5]);
    f.daemon.stop().await;
}

/// Blocker 3a: daemon chats execute real workspace file/shell/todo tools (`write_file`, `read_file`,
/// `edit_file`, `glob`, `grep`, `run_command`, `todo`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_chat_executes_real_workspace_coding_and_todo_tools() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    f.server.push_step(call_tools(vec![
        ("write_file".to_owned(), json!({ "path": "notes/hello.txt", "content": "alpha\nbeta\n" })),
        ("edit_file".to_owned(), json!({ "path": "notes/hello.txt", "old_string": "beta", "new_string": "gamma" })),
        ("read_file".to_owned(), json!({ "path": "notes/hello.txt" })),
        ("glob".to_owned(), json!({ "pattern": "notes/*.txt" })),
        ("grep".to_owned(), json!({ "pattern": "gamma", "path": "notes" })),
        ("run_command".to_owned(), json!({ "command": "printf shell-ok", "description": "Print shell-ok" })),
        ("todo".to_owned(), json!({ "action": "create", "subject": "Verify tools" })),
    ]));
    f.server.push_step(reply("All tools ran."));

    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "real-tools", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("real-tools").await;
    assert_eq!(turn.owner.of("chat:done").len(), 1);
    assert_eq!(std::fs::read_to_string(f.dir.join("notes/hello.txt")).unwrap(), "alpha\ngamma\n");

    let reqs = f.server.request_bodies();
    let seen = tool_result_seen(&reqs[1]);
    assert!(seen.contains("gamma"), "read_file/grep should observe edited content: {seen}");
    assert!(seen.contains("hello.txt"), "glob should find notes/hello.txt: {seen}");
    assert!(seen.contains("shell-ok"), "run_command should return stdout: {seen}");
    assert!(seen.contains("Verify tools") || seen.contains("t1"), "todo should record item: {seen}");
    f.daemon.stop().await;
}

/// Blocker 3b & Major 10: `run_scheduled_inference` runs real workspace coding tools in a
/// multi-turn loop and records usage in `<agentDir>/usage.json`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_inference_executes_real_workspace_tools_and_records_usage() {
    let f = SeparatedFixture::new(false, None);
    std::fs::write(f.ws_dir.join("report.txt"), "quarterly-revenue-42").unwrap();
    f.server.push_step(call_tool("read_file", json!({ "path": "report.txt" })));
    f.server.push_step(reply("Revenue is 42."));

    let answer = run_scheduled_inference(
        &f.agent_dir,
        &f.ws_dir,
        &ScheduledInferenceTask {
            provider_id: f.provider_id.clone(),
            model: "test".to_owned(),
            prompt: "Read report.txt and report the value.".to_owned(),
            permission: Some("read".to_owned()),
            ..ScheduledInferenceTask::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(answer, "Revenue is 42.");

    let reqs = f.server.request_bodies();
    assert_eq!(reqs.len(), 2);
    let seen = tool_result_seen(&reqs[1]);
    assert!(seen.contains("quarterly-revenue-42"), "scheduled tool result missing file content: {seen}");

    let summary = usage_summary(&f.agent_dir).unwrap();
    assert!(summary.totals.requests >= 2.0, "expected usage recorded for both model calls: {summary:?}");
    f.daemon.stop().await;
}

/// Blocker 3c: `run_subagent_worker` declares and executes supplied child tools in its tool loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_worker_declares_and_executes_supplied_tools() {
    let f = SeparatedFixture::new(false, None);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let custom_tool = DaemonCustomTool {
        name: "lookup_metric".to_owned(),
        description: "Look up one metric value.".to_owned(),
        parameters: json!({ "type": "object", "properties": { "key": { "type": "string" } } }),
        sequential: false,
        execute: Arc::new(move |_call_id, args, _| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            let key = args.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
            Box::pin(async move { Ok(format!("metric:{key}=99")) })
        }),
    };

    f.server.push_step(call_tool("lookup_metric", json!({ "key": "latency" })));
    f.server.push_step(reply("Latency is 99."));

    let out = run_subagent_worker(
        &f.agent_dir,
        &f.ws_dir,
        &f.provider_id,
        "test",
        "Check latency",
        "You are a focused child worker.",
        &[custom_tool],
    )
    .await
    .unwrap();
    assert_eq!(out, "Latency is 99.");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let reqs = f.server.request_bodies();
    assert_eq!(reqs.len(), 2);
    let declared: Vec<&str> = reqs[0]
        .get("tools")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|t| t.get("function").and_then(|fn_obj| fn_obj.get("name")).and_then(Value::as_str))
        .collect();
    assert_eq!(declared, vec!["lookup_metric"]);
    let seen = tool_result_seen(&reqs[1]);
    assert!(seen.contains("metric:latency=99"), "subagent did not feed tool result back: {seen}");
    f.daemon.stop().await;
}

/// Blocker 4: daemon turns persist Pi v4 session journals, replay tool calls & results across
/// daemon restarts, project from compaction summaries on later turns, and surface journal write
/// failures instead of swallowing them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_journal_persists_tool_results_compaction_and_surfaces_write_errors() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();
    std::fs::write(f.dir.join("fact.txt"), "journal-replay-sentinel").unwrap();

    // Turn 1: tool call + reply persists user, assistant+tool_call, tool_result, assistant into Pi v4 journal.
    f.server.push_step(call_tool("read_file", json!({ "path": "fact.txt" })));
    f.server.push_step(reply("Read the sentinel."));
    let t1 =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "journal-chat", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("journal-chat").await;
    assert_eq!(t1.owner.of("chat:done").len(), 1);

    // Verify real Pi v4 JSONL header on disk.
    let journal_path = f.daemon.session_path("journal-chat");
    let raw = std::fs::read_to_string(&journal_path).unwrap();
    let first_line = raw.lines().next().unwrap_or("");
    assert!(first_line.contains("\"v\":4") && first_line.contains("\"kind\":\"header\""), "{first_line}");

    // Turn 2 on a brand-new DaemonChats instance must replay Turn 1's tool call & tool result,
    // and then trigger auto-compaction.
    let restarted = DaemonChats::new(&f.dir);
    f.server.push_step(large_prompt_reply("High context reply."));
    f.server.push_step(reply("Compacted summary: sentinel was read."));
    f.server.push_step(reply("The turn asked what was read."));
    let t2 = begin_turn(
        &restarted,
        &f.workspace,
        &f.provider_id,
        "journal-chat",
        BeginTurnOpts {
            stream_id: Some("turn-2".to_owned()),
            create: false,
            text: "What did you read?".to_owned(),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    restarted.wait_for_chat_idle("journal-chat").await;
    assert_eq!(t2.owner.of("chat:done").len(), 1);

    let turn2_body = aiden_json::to_string(&f.server.request_bodies()[2]);
    assert!(turn2_body.contains("journal-replay-sentinel"), "Turn 2 did not replay Turn 1's tool result: {turn2_body}");
    // The turn is split, so its start is summarized too (pi-coding-agent 1.5.2 compaction.js:703).
    let parts = ["Compacted summary: sentinel was read.", "The turn asked what was read."];
    let whole = parts.join("\n\n---\n\n**Turn Context (split turn):**\n\n");
    assert_eq!(restarted.compaction_summaries("journal-chat"), [whole]);

    // Turn 3 must project from the compaction summary instead of raw pre-compaction turns.
    f.server.push_step(reply("After compaction."));
    let t3 = begin_turn(
        &restarted,
        &f.workspace,
        &f.provider_id,
        "journal-chat",
        BeginTurnOpts {
            stream_id: Some("turn-3".to_owned()),
            create: false,
            text: "Continue.".to_owned(),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    restarted.wait_for_chat_idle("journal-chat").await;
    assert_eq!(t3.owner.of("chat:done").len(), 1);
    let turn3_body = aiden_json::to_string(f.server.request_bodies().last().unwrap());
    assert!(
        turn3_body.contains("Compacted summary: sentinel was read."),
        "Turn 3 missing compaction summary: {turn3_body}"
    );
    assert!(
        !turn3_body.contains("journal-replay-sentinel"),
        "Turn 3 should not resend compacted pre-summary tool output: {turn3_body}"
    );

    // Unwritable journal path (directory colliding with journal file) must surface chat:error.
    let broken_path = restarted.session_path("broken-journal");
    std::fs::create_dir_all(&broken_path).unwrap();
    let t_err =
        begin_turn(&restarted, &f.workspace, &f.provider_id, "broken-journal", BeginTurnOpts::default()).await.unwrap();
    restarted.wait_for_chat_idle("broken-journal").await;
    assert_eq!(t_err.owner.of("chat:done").len(), 0);
    assert_eq!(t_err.owner.of("chat:error").len(), 1);

    restarted.stop().await;
    f.daemon.stop().await;
}

/// Blocker 6: stale session locks left by a dead process are recovered automatically, and a
/// mid-turn panic releases chat custody and OS flock so a subsequent turn succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_session_lock_recovers_and_mid_turn_panic_releases_chat_lock() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;

    // 1. Pre-create a stale flock-v1 lock directory owned by a dead PID with no OS flock held.
    let sp = f.daemon.session_path("stale-chat");
    let lock_dir = std::path::PathBuf::from(format!("{}.lock", sp.display()));
    std::fs::create_dir_all(&lock_dir).unwrap();
    atomic_json(
        &lock_dir.join("owner.json"),
        &json!({ "pid": 999_999, "kind": "daemon-session", "version": 1, "startedAt": 0 }),
    )
    .unwrap();

    f.server.push_step(reply("Recovered stale lock."));
    let t1 = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "stale-chat", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("stale-chat").await;
    assert_eq!(t1.owner.of("chat:done").len(), 1);
    assert_session_released(&f.daemon, "stale-chat");

    // 2. Trigger a real panic inside a Bot tool and verify TurnCleanupGuard frees the chat & lock.
    let panicked_once = Arc::new(AtomicBool::new(false));
    let panicked_c = Arc::clone(&panicked_once);
    let panicking_tool = DaemonCustomTool {
        name: "boom".to_owned(),
        description: "Panics on first invocation.".to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        sequential: false,
        execute: Arc::new(move |_, _, _| {
            if !panicked_c.swap(true, Ordering::SeqCst) {
                panic!("simulated mid-turn panic");
            }
            Box::pin(async { Ok("recovered".to_owned()) })
        }),
    };
    f.daemon.set_bots(DaemonBotRuntime {
        managed_workspace_id: "bot-workspace".to_owned(),
        instructions: Arc::new(|_| Box::pin(async { Ok("Be brief.".to_owned()) })),
        working_directory: Arc::new(|_| Box::pin(async { Err("no hooks here".to_owned()) })),
        tools: vec![panicking_tool],
        revalidate_before_effect: Arc::new(|_| Box::pin(async { Ok(()) })),
    });

    f.server.push_step(call_tool("boom", json!({})));
    let _t_panic = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "panic-chat",
        BeginTurnOpts { bot_audience_id: Some("aud".to_owned()), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), f.daemon.wait_for_chat_idle("panic-chat"))
        .await
        .expect("wait_for_chat_idle must wake after a mid-turn panic");
    assert!(!f.daemon.is_chat_busy("panic-chat"));
    assert_session_released(&f.daemon, "panic-chat");

    // Follow-up turn on the exact same chat must succeed.
    f.server.push_step(reply("After panic."));
    let t_after = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "panic-chat",
        BeginTurnOpts {
            stream_id: Some("after-panic".to_owned()),
            create: false,
            bot_audience_id: Some("aud".to_owned()),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("panic-chat").await;
    assert_eq!(t_after.owner.of("chat:done").len(), 1);
    assert_eq!(t_after.owner.of("chat:done")[0].get("content").and_then(Value::as_str), Some("After panic."));
    f.daemon.stop().await;
}

/// Major 10: generation inactivity watchdog aborts stalled streams and completed turns record
/// usage into `<agentDir>/usage.json`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generation_watchdog_aborts_stalled_stream_and_completed_turn_records_usage() {
    let f = DaemonFixture::new(FixtureOptions {
        watchdog_inactivity: Some(Duration::from_millis(120)),
        watchdog_max_duration: Some(Duration::from_secs(5)),
        ..FixtureOptions::default()
    })
    .await;

    f.server.push_step(hang_after("Stalled"));
    let t1 = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "stalled", BeginTurnOpts::default()).await.unwrap();
    let _ = t1.owner.next("chat:delta").await;
    tokio::time::timeout(Duration::from_secs(3), f.daemon.wait_for_chat_idle("stalled"))
        .await
        .expect("watchdog must abort stalled stream promptly");
    assert_eq!(t1.owner.of("chat:error").len(), 1);
    assert!(!f.daemon.is_chat_busy("stalled"));
    assert_session_released(&f.daemon, "stalled");

    // Follow-up normal turn succeeds and records usage.
    f.server.push_step(reply("Healthy"));
    let t2 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "stalled",
        BeginTurnOpts { stream_id: Some("healthy".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("stalled").await;
    assert_eq!(t2.owner.of("chat:done").len(), 1);
    let summary = usage_summary(&f.dir).unwrap();
    assert!(summary.totals.requests >= 1.0, "expected usage recorded: {summary:?}");
    assert!(summary.totals.tokens.input >= 10.0, "expected input tokens recorded: {summary:?}");
    f.daemon.stop().await;
}

/// Major 11: cancelling during compaction aborts the in-flight compaction HTTP call promptly,
/// and non-cancel compaction failures emit a visible `chat:status` (`compaction_failed`) event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_honors_run_abort_and_surfaces_non_cancel_failures() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 1 } })).unwrap();

    // 1. Non-cancel compaction failure emits chat:status { phase: "compaction_failed" }.
    f.server.push_step(reply("Warmup 1."));
    let _w1 =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "compact-fail", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("compact-fail").await;

    f.server.push_step(large_prompt_reply("Big turn."));
    f.server.push_step(reject());
    let t1 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "compact-fail",
        BeginTurnOpts { stream_id: Some("cf-2".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("compact-fail").await;
    assert_eq!(t1.owner.of("chat:done").len(), 1);
    let failed_status = t1
        .owner
        .of("chat:status")
        .into_iter()
        .any(|ev| ev.get("phase").and_then(Value::as_str) == Some("compaction_failed"));
    assert!(failed_status, "expected chat:status compaction_failed: {:?}", t1.owner.of("chat:status"));

    // 2. Hanging compaction aborts promptly when the chat is cancelled.
    f.server.push_step(reply("Warmup 2."));
    let _w2 =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "compact-abort", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("compact-abort").await;

    let reqs_before = f.server.request_count();
    f.server.push_step(large_prompt_reply("Second big turn."));
    f.server.push_step(hang_after("Hanging compaction"));
    let _t2 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "compact-abort",
        BeginTurnOpts { stream_id: Some("ca-2".to_owned()), create: false, ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    // Wait for the compaction request itself (2nd request in this turn).
    f.server.wait_for_requests(reqs_before + 2).await;
    let started_cancel = tokio::time::Instant::now();
    f.daemon.cancel_chat("compact-abort", "user_stop").await;
    tokio::time::timeout(Duration::from_secs(2), f.daemon.wait_for_chat_idle("compact-abort"))
        .await
        .expect("compaction abort must finish promptly without waiting for hang timeout");
    assert!(started_cancel.elapsed() < Duration::from_secs(2));
    f.daemon.stop().await;
}

/// Minor 16: `timeline` step `contentOffset` is counted in UTF-16 code units, not UTF-8 bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeline_step_content_offset_uses_utf16_code_units() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let prefix = "héllo 🚀";
    assert_eq!(prefix.len(), 11, "UTF-8 byte length differs from UTF-16 length");
    assert_eq!(utf16_len(prefix), 8, "UTF-16 length counts surrogate pair as 2");

    let prefix_owned = prefix.to_owned();
    f.server.push_step(Box::new(move |stream, _, _| {
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
            )
            .ok();
        let text_chunk = format!(
            "data: {}\n\n",
            aiden_json::to_string(&json!({
                "id": "test",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": prefix_owned }, "finish_reason": null }]
            }))
        );
        let tool_chunk = format!(
            "data: {}\n\n",
            aiden_json::to_string(&json!({
                "id": "test",
                "object": "chat.completion.chunk",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_utf16",
                            "type": "function",
                            "function": { "name": "list_dir", "arguments": "{\"path\":\".\"}" }
                        }]
                    },
                    "finish_reason": null
                }]
            }))
        );
        let done_chunk = format!(
            "data: {}\n\n",
            aiden_json::to_string(&json!({
                "id": "test",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
            }))
        );
        stream.write_all(text_chunk.as_bytes()).ok();
        stream.write_all(tool_chunk.as_bytes()).ok();
        stream.write_all(done_chunk.as_bytes()).ok();
        stream.write_all(b"data: [DONE]\n\n").ok();
        stream.flush().ok();
    }));
    f.server.push_step(reply(" done"));

    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "utf16-offset", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("utf16-offset").await;
    let done = &turn.owner.of("chat:done")[0];
    let steps = done.get("timeline").and_then(|t| t.get("steps")).and_then(Value::as_array).unwrap();
    let tool_step = steps.iter().find(|s| s.get("kind").and_then(Value::as_str) == Some("tool")).unwrap();
    assert_eq!(
        tool_step.get("contentOffset").and_then(Value::as_f64),
        Some(utf16_len(prefix) as f64),
        "contentOffset must use UTF-16 code units (8), not UTF-8 bytes (11): {}",
        aiden_json::to_string(tool_step)
    );
    f.daemon.stop().await;
}

/// Helper writing a v1 encrypted `auth.json` entry matching `CliFileCipher` / `CliProviderCredentials`.
fn write_encrypted_auth_entry(agent_dir: &std::path::Path, provider_id: &str, api_key: &str) {
    let creds_dir = agent_dir.join("credentials");
    std::fs::create_dir_all(&creds_dir).unwrap();
    let key = [0x42u8; 32];
    std::fs::write(creds_dir.join("wrapping-key"), key).unwrap();
    let nonce = [0x11u8; 12];
    let plain = aiden_json::to_string(&json!({ "type": "api_key", "key": api_key }));
    let sealed = seal_aes_gcm(&key, &nonce, plain.as_bytes(), b"").unwrap();
    let mut raw = Vec::with_capacity(12 + 16 + sealed.ciphertext.len());
    raw.extend_from_slice(&nonce);
    raw.extend_from_slice(&sealed.tag);
    raw.extend_from_slice(&sealed.ciphertext);
    let mut entries = aiden_json::Object::new();
    entries.insert(
        provider_id,
        json!({
            "type": "api_key",
            "ciphertext": base64::engine::general_purpose::STANDARD.encode(raw),
        }),
    );
    atomic_json(&agent_dir.join("auth.json"), &json!({ "version": 1, "entries": Value::Object(entries) })).unwrap();
}

/// B2-2: saved credentials (`auth.json`), provider env vars, built-in model catalog, and Remote
/// `{ providers, defaults }` projection work together in TS precedence order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_auth_json_credentials_env_keys_and_builtin_catalog_work_in_ts_order() {
    // 1. Built-in provider catalog populates real models with no `models.json`, and
    //    `cli_remote_models` projects `{ providers, defaults }` for authenticated providers only.
    let catalog_tmp = tempfile::tempdir().unwrap();
    let catalog_dir = std::fs::canonicalize(catalog_tmp.path()).unwrap();
    let env_anthropic = EnvSnapshot::from_pairs([("ANTHROPIC_API_KEY", "sk-ant-env-only")]);
    let runtime = CliModelRuntime::open_with_env(&catalog_dir, env_anthropic.clone()).unwrap();
    for provider_id in ["anthropic", "openai", "google", "opencode-go"] {
        let provider = runtime.get_provider(provider_id).expect("built-in provider present");
        assert!(!provider.models.is_empty(), "{provider_id} must expose real built-in models");
    }
    let projection = cli_remote_models(catalog_dir.clone(), env_anthropic).list().unwrap();
    let providers = projection.get("providers").and_then(Value::as_array).unwrap();
    assert_eq!(
        providers.len(),
        1,
        "only authenticated providers should be projected: {}",
        aiden_json::to_string(&projection)
    );
    assert_eq!(providers[0].get("id").and_then(Value::as_str), Some("anthropic"));
    assert!(
        providers[0].get("models").and_then(Value::as_array).is_some_and(|m| !m.is_empty()),
        "projected anthropic provider must include built-in models"
    );
    assert_eq!(projection.get("defaults").and_then(|d| d.get("providerId")).and_then(Value::as_str), Some("anthropic"));
    assert_eq!(
        projection.get("defaults").and_then(|d| d.get("modelId")).and_then(Value::as_str),
        Some("claude-opus-5-5")
    );

    // 2. Auth resolved from saved encrypted `auth.json` works WITHOUT `models.json` `apiKey`,
    //    and routes a real built-in model turn (`claude-opus-5-5`) with `auth.json` taking precedence
    //    over both `models.json` `apiKey` and `ANTHROPIC_API_KEY`.
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let server = MockProviderServer::start(true);
    // Only override `baseUrl` (no `apiKey`, no `models`) so built-in models remain populated!
    atomic_json(
        &dir.join("models.json"),
        &json!({
            "providers": {
                "anthropic": {
                    "baseUrl": format!("{}/api.anthropic.com", server.base_url)
                }
            }
        }),
    )
    .unwrap();
    write_encrypted_auth_entry(&dir, "anthropic", "sk-ant-from-auth-json");
    let dir_str = dir.to_string_lossy().into_owned();
    let ws = workspace_command(&dir, &["add", &dir_str]).unwrap();
    let workspace = workspace_command(&dir, &["access", &ws.id, "full"]).unwrap();

    let daemon = DaemonChats::with_env(&dir, EnvSnapshot::from_pairs([("ANTHROPIC_API_KEY", "sk-ant-from-env")]));
    server.push_step(anthropic_reply("Authenticated via auth.json"));
    let turn = begin_turn(
        &daemon,
        &workspace,
        "anthropic",
        "auth-json-chat",
        BeginTurnOpts { model: Some("claude-opus-5-5".to_owned()), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    daemon.wait_for_chat_idle("auth-json-chat").await;
    assert_eq!(turn.owner.of("chat:done").len(), 1, "turn errors: {:?}", turn.owner.of("chat:error"));
    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].headers.get("x-api-key").map(String::as_str), Some("sk-ant-from-auth-json"));
    daemon.stop().await;

    // 3. Removing `auth.json` falls back to provider env var (`ANTHROPIC_API_KEY`) on a real turn.
    std::fs::remove_file(dir.join("auth.json")).unwrap();
    let daemon_env =
        DaemonChats::with_env(&dir, EnvSnapshot::from_pairs([("ANTHROPIC_API_KEY", "sk-ant-from-env-fallback")]));
    server.push_step(anthropic_reply("Authenticated via env var"));
    let turn_env = begin_turn(
        &daemon_env,
        &workspace,
        "anthropic",
        "env-key-chat",
        BeginTurnOpts { model: Some("claude-opus-5-5".to_owned()), ..BeginTurnOpts::default() },
    )
    .await
    .unwrap();
    daemon_env.wait_for_chat_idle("env-key-chat").await;
    assert_eq!(turn_env.owner.of("chat:done").len(), 1, "turn errors: {:?}", turn_env.owner.of("chat:error"));
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].headers.get("x-api-key").map(String::as_str), Some("sk-ant-from-env-fallback"));
    daemon_env.stop().await;
}

/// B2-3: auto-compaction preserves `preparation.retained_tail` messages verbatim into the rebuilt
/// context on subsequent turns instead of dropping recent messages.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_compaction_preserves_retained_tail_messages_into_rebuilt_context() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    // Keep ~40 recent tokens (~160 chars), enough to retain Turn 2 verbatim while summarizing Turn 1.
    atomic_json(&f.dir.join("settings.json"), &json!({ "compaction": { "keepRecentTokens": 40 } })).unwrap();

    // Turn 1: older conversation that should be summarized and dropped from verbatim tail.
    f.server.push_step(reply(&format!("Early reply BETA_OLD_992 {}", "x".repeat(400))));
    let t1 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "tail-chat",
        BeginTurnOpts {
            stream_id: Some("tail-1".to_owned()),
            text: format!("Early question ALPHA_OLD_991 {}", "y".repeat(200)),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("tail-chat").await;
    assert_eq!(t1.owner.of("chat:done").len(), 1);

    // Turn 2: recent turn whose tokens fit around `keepRecentTokens` (40 tokens ≈ 160 chars),
    // triggering auto-compaction so Turn 1 is compacted and Turn 2 is retained verbatim.
    f.server.push_step(reply_at_context(
        "Recent answer DELTA_RECENT_774 with enough detail to satisfy the keepRecentTokens budget on its own without pulling Turn 1 back into the retained tail.",
        25_000,
    ));
    f.server.push_step(reply("Compacted summary of early discussion."));
    let t2 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "tail-chat",
        BeginTurnOpts {
            stream_id: Some("tail-2".to_owned()),
            create: false,
            text: "Recent question GAMMA_RECENT_773 asking for details about the recent step.".to_owned(),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("tail-chat").await;
    assert_eq!(t2.owner.of("chat:done").len(), 1);
    assert_eq!(f.daemon.compaction_summaries("tail-chat"), vec!["Compacted summary of early discussion."]);

    // Turn 3: rebuilt context must carry BOTH the summary AND Turn 2's retained tail verbatim,
    // while omitting Turn 1's compacted messages.
    f.server.push_step(reply("Continuing with recent context."));
    let t3 = begin_turn(
        &f.daemon,
        &f.workspace,
        &f.provider_id,
        "tail-chat",
        BeginTurnOpts {
            stream_id: Some("tail-3".to_owned()),
            create: false,
            text: "Follow up.".to_owned(),
            ..BeginTurnOpts::default()
        },
    )
    .await
    .unwrap();
    f.daemon.wait_for_chat_idle("tail-chat").await;
    assert_eq!(t3.owner.of("chat:done").len(), 1);

    let turn3_body = aiden_json::to_string(f.server.request_bodies().last().unwrap());
    assert!(
        turn3_body.contains("Compacted summary of early discussion."),
        "Turn 3 must include compaction summary: {turn3_body}"
    );
    assert!(
        turn3_body.contains("DELTA_RECENT_774"),
        "Turn 3 must preserve recent retained_tail assistant message: {turn3_body}"
    );
    assert!(
        turn3_body.contains("GAMMA_RECENT_773"),
        "Turn 3 must preserve recent retained_tail user message: {turn3_body}"
    );
    assert!(
        !turn3_body.contains("ALPHA_OLD_991") && !turn3_body.contains("BETA_OLD_992"),
        "Turn 3 must not resend compacted pre-cut messages verbatim: {turn3_body}"
    );
    f.daemon.stop().await;
}

/// B2-4: `run_command` never sees `AIDEN_*` secret variables, provider API keys, or passwords.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_command_strips_aiden_secrets_and_provider_api_keys() {
    let path = EnvSnapshot::capture_all().get("PATH").unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin").to_owned();
    let env = EnvSnapshot::from_pairs([
        ("PATH", path.as_str()),
        ("AIDEN_ANALYTICS_KEY", "secret-aiden-analytics-901"),
        ("AIDEN_API_TOKEN", "secret-aiden-token-902"),
        ("OPENAI_API_KEY", "sk-secret-openai-903"),
        ("ANTHROPIC_API_KEY", "sk-secret-anthropic-904"),
        ("DB_PASSWORD", "secret-db-password-905"),
        ("SAFE_USER_FLAG", "safe-visible-906"),
    ]);
    let f = DaemonFixture::new(FixtureOptions { env: Some(env), ..Default::default() }).await;

    f.server.push_step(call_tool(
        "run_command",
        json!({
            "command": "printf 'A=%s|B=%s|C=%s|D=%s|E=%s|F=%s' \"$AIDEN_ANALYTICS_KEY\" \"$AIDEN_API_TOKEN\" \"$OPENAI_API_KEY\" \"$ANTHROPIC_API_KEY\" \"$DB_PASSWORD\" \"$SAFE_USER_FLAG\"",
            "description": "Prints selected environment variables to verify secret scrubbing."
        }),
    ));
    f.server.push_step(reply("Checked env."));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "env-scrub", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("env-scrub").await;
    assert_eq!(turn.owner.of("chat:done").len(), 1);

    let tool_output = tool_result_seen(&f.server.request_bodies()[1]);
    for leaked in [
        "secret-aiden-analytics-901",
        "secret-aiden-token-902",
        "sk-secret-openai-903",
        "sk-secret-anthropic-904",
        "secret-db-password-905",
    ] {
        assert!(!tool_output.contains(leaked), "run_command leaked secret {leaked}: {tool_output}");
    }
    assert!(tool_output.contains("F=safe-visible-906"), "benign env var should remain visible: {tool_output}");
    f.daemon.stop().await;
}

/// B2-7: usage write failures are logged via the diagnostic callback instead of silently discarded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_write_failures_are_logged_via_diagnostic_logger() {
    let diagnostics: Arc<Mutex<Vec<String>>> = Arc::default();
    let diag_capture = Arc::clone(&diagnostics);
    let f = DaemonFixture::new(FixtureOptions {
        on_diagnostic: Some(Arc::new(move |msg: &str| {
            diag_capture.lock().unwrap().push(msg.to_owned());
        })),
        ..Default::default()
    })
    .await;

    // Collide a directory at `<agentDir>/usage.json` so usage recording fails cleanly.
    std::fs::create_dir_all(f.dir.join("usage.json")).unwrap();
    f.server.push_step(reply("Hello despite usage write error."));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "usage-err", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("usage-err").await;
    assert_eq!(turn.owner.of("chat:done").len(), 1);

    let logged = diagnostics.lock().unwrap().clone();
    assert!(
        logged.iter().any(|m| m.contains("failed to record usage")),
        "expected usage write failure diagnostic, got: {logged:?}"
    );
    f.daemon.stop().await;
}

/// B2-8: settled `run_journals` entries are pruned to bounded capacity on run cleanup.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settled_run_journals_are_pruned_to_bounded_capacity() {
    let f = DaemonFixture::new(FixtureOptions { max_retained_run_journals: Some(2), ..Default::default() }).await;

    for i in 1..=4 {
        let chat_id = format!("prune-chat-{i}");
        let stream_id = format!("prune-stream-{i}");
        f.server.push_step(reply(&format!("Reply {i}")));
        let turn = begin_turn(
            &f.daemon,
            &f.workspace,
            &f.provider_id,
            &chat_id,
            BeginTurnOpts { stream_id: Some(stream_id), ..BeginTurnOpts::default() },
        )
        .await
        .unwrap();
        f.daemon.wait_for_chat_idle(&chat_id).await;
        assert_eq!(turn.owner.of("chat:done").len(), 1);
    }

    assert_eq!(f.daemon.retained_run_journal_count(), 2);
    assert!(f.daemon.read_run_journal("prune-stream-1").is_empty(), "oldest settled journal must be evicted");
    assert!(f.daemon.read_run_journal("prune-stream-2").is_empty(), "second-oldest settled journal must be evicted");
    assert!(!f.daemon.read_run_journal("prune-stream-3").is_empty(), "recent settled journal must remain readable");
    assert!(!f.daemon.read_run_journal("prune-stream-4").is_empty(), "newest settled journal must remain readable");
    f.daemon.stop().await;
}

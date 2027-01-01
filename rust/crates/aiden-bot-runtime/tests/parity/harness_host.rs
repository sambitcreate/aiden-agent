//! port-of: main/services/bot-runtime/harness-host.test.ts

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::durable_harness::{
    ASSISTANT_ENTRY_KIND, DurableAgentConfig, DurableConversation, DurableExtension, DurableModelProvider,
    DurableModelRef, DurableModelRequest, DurableRegistry, DurableTool, SubmitInput, ToolReplay, USER_ENTRY_KIND,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::{
    BOT_SESSION_FILE, BotHarnessHost, BotHarnessHostCreateResult, BotHarnessHostOptions, BotHarnessOpenResult,
    BotInterruption, BotSuspendOutcome, SessionSlot, create_bot_harness_host, create_deferred_bot_harness_host,
};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, Usage};
use rusqlite::Connection;
use tokio::sync::{Notify, Semaphore};

use crate::bot_session_service::{CountingTool, Script, ToolRun, call_tool, wait_for};

mod stopped_command;
mod summaries;

struct FauxModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    calls: AtomicUsize,
    slow_gate: Option<Arc<Notify>>,
    entered: Arc<AtomicBool>,
}

impl FauxModels {
    fn new(responses: Vec<AssistantMessage>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: AtomicUsize::new(0),
            slow_gate: None,
            entered: Arc::new(AtomicBool::new(false)),
        })
    }

    fn slow(responses: Vec<AssistantMessage>, gate: Arc<Notify>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: AtomicUsize::new(0),
            slow_gate: Some(gate),
            entered: Arc::new(AtomicBool::new(false)),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.store(true, Ordering::SeqCst);
        let msg = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| faux_text(""));
        let gate = self.slow_gate.clone();
        Box::pin(async move {
            if let Some(g) = gate {
                tokio::select! {
                    _ = g.notified() => {}
                    _ = async {
                        while !signal.aborted() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    } => {
                        return Err("aborted".to_owned());
                    }
                }
            }
            Ok(msg)
        })
    }
}

fn faux_text(text: &str) -> AssistantMessage {
    AssistantMessage {
        content: vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })],
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux-model".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn faux_ref() -> DurableAgentConfig {
    DurableAgentConfig {
        model: Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-model".to_owned() }),
        system_prompt: None,
    }
}

fn host_for(
    profile: &Path,
    models: Arc<dyn DurableModelProvider>,
    idle_close_ms: Option<u64>,
    max_retries: Option<u32>,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    on_report: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
) -> BotHarnessHost {
    let opts = BotHarnessHostOptions {
        profile_dir: profile.to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(move |_| Arc::clone(&models)),
        idle_close_ms,
        max_retries,
        now,
        on_report,
    };
    match create_bot_harness_host(opts).unwrap() {
        BotHarnessHostCreateResult::Host(h) => h,
        BotHarnessHostCreateResult::Unavailable { pid, .. } => panic!("profile lock held by {pid}"),
    }
}

/// A host whose one tool ignores its abort signal until `release` lets it go, so a close has to wait.
struct StuckHost {
    host: BotHarnessHost,
    release: Arc<Semaphore>,
    reports: Arc<Mutex<Vec<String>>>,
}

impl StuckHost {
    async fn running(profile: &Path, bot_id: &str) -> (Self, BotHarnessOpenResult) {
        let release = Arc::new(Semaphore::new(0));
        let started = Arc::new(AtomicBool::new(false));
        let (gate, begun) = (release.clone(), started.clone());
        let stuck = DurableTool {
            execute: Arc::new(move |_, _, _| {
                begun.store(true, Ordering::SeqCst);
                let gate = gate.clone();
                Box::pin(async move {
                    gate.acquire().await.unwrap().forget();
                    Err("finally".to_owned())
                })
            }),
            ..CountingTool::new("run_command", ToolReplay::Safe, ToolRun::Done).tool
        };
        let reports: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = reports.clone();
        let models = Script::new(vec![call_tool("run_command", "x")]);
        let host = match create_bot_harness_host(BotHarnessHostOptions {
            profile_dir: profile.to_path_buf(),
            build_registry: Arc::new(move |_| {
                let registry = DurableRegistry::new();
                registry.install(DurableExtension { name: "test".to_owned(), tools: vec![stuck.clone()] });
                registry
            }),
            models: Arc::new(move |_| models.clone() as Arc<dyn DurableModelProvider>),
            idle_close_ms: None,
            max_retries: None,
            now: None,
            on_report: Some(Arc::new(move |_, error| sink.lock().unwrap().push(error.to_owned()))),
        })
        .unwrap()
        {
            BotHarnessHostCreateResult::Host(host) => host,
            BotHarnessHostCreateResult::Unavailable { pid, .. } => panic!("profile lock held by {pid}"),
        };
        let opened = host.open(bot_id).await.unwrap();
        opened.conversation.configure(faux_ref()).unwrap();
        opened.conversation.submit(SubmitInput::input("go")).await.unwrap();
        wait_for("the tool to start", async || started.load(Ordering::SeqCst)).await;
        (Self { host, release, reports }, opened)
    }
}

fn profile_is_held(profile: &Path) -> bool {
    let contender = create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(|_| FauxModels::new(vec![])),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    });
    matches!(contender.unwrap(), BotHarnessHostCreateResult::Unavailable { reason: "held_by_live_process", .. })
}

/// ts: (a) the root conversation survives close and reopen
#[tokio::test]
async fn a_the_root_conversation_survives_close_and_reopen() {
    let profile = tempfile::tempdir().unwrap();
    let faux = FauxModels::new(vec![faux_text("hi there")]);
    let host = host_for(profile.path(), faux, None, None, None, None);

    let first = host.open("bot-a").await.unwrap();
    let db = Connection::open(profile.path().join("bots/bot-a").join(BOT_SESSION_FILE)).unwrap();
    let auto_vacuum: i64 = db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0)).unwrap();
    assert_eq!(auto_vacuum, 2);
    drop(db);

    first.conversation.configure(faux_ref()).unwrap();
    let settled = first.conversation.submit(SubmitInput::input("hello")).await.unwrap().wait().await.unwrap();
    assert_eq!(settled.status, "done");
    host.close("bot-a").await.unwrap();
    assert!(!host.is_open("bot-a"));

    let second = host.open("bot-a").await.unwrap();
    assert_eq!(second.conversation.id(), first.conversation.id());
    let view = second.conversation.context(None).unwrap();
    let answers: Vec<_> = view.entries.iter().filter(|e| e.kind == ASSISTANT_ENTRY_KIND).collect();
    assert_eq!(answers.len(), 1);
    host.shutdown().await.unwrap();
}

/// ts: (a2) an idle harness closes by itself and reopens mid-conversation
#[tokio::test]
async fn a2_an_idle_harness_closes_by_itself_and_reopens_mid_conversation() {
    let profile = tempfile::tempdir().unwrap();
    let faux = FauxModels::new(vec![faux_text("one"), faux_text("two")]);
    let host = host_for(profile.path(), faux.clone(), Some(50), None, None, None);

    let opened = host.open("bot-idle").await.unwrap();
    opened.conversation.configure(faux_ref()).unwrap();
    opened.conversation.submit(SubmitInput::input("first")).await.unwrap().wait().await.unwrap();

    for _ in 0..100 {
        if !host.is_open("bot-idle") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!host.is_open("bot-idle"));

    let reopened = host.open("bot-idle").await.unwrap();
    reopened.conversation.submit(SubmitInput::input("second")).await.unwrap().wait().await.unwrap();
    let view = reopened.conversation.context(None).unwrap();
    assert_eq!(view.entries.iter().filter(|e| e.kind == USER_ENTRY_KIND).count(), 2);
    assert_eq!(faux.calls(), 2);
    host.shutdown().await.unwrap();
}

/// ts: open waits for an overlapping close and returns a usable new session
#[tokio::test]
async fn open_waits_for_an_overlapping_close_and_returns_a_usable_new_session() {
    let profile = tempfile::tempdir().unwrap();
    let (stuck, first) = StuckHost::running(profile.path(), "bot-overlap").await;
    let (closer, opener) = (stuck.host.clone(), stuck.host.clone());
    let closing = tokio::spawn(async move { closer.close("bot-overlap").await });
    wait_for("the close to start", async || first.conversation.is_closed()).await;
    let reopening = tokio::spawn(async move { opener.open("bot-overlap").await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!reopening.is_finished(), "open must wait for the old session to close");
    stuck.release.add_permits(1);
    closing.await.unwrap().unwrap();
    let second = reopening.await.unwrap().unwrap();
    assert!(!second.conversation.is_closed(), "a new session, not the closed one");
    assert_eq!(second.conversation.id(), first.conversation.id());
    second.conversation.context(None).unwrap();
    stuck.host.shutdown().await.unwrap();
}

/// ts: (b) after SIGKILL mid-stream the scan reports the Bot without calling the provider
#[tokio::test]
async fn b_after_sigkill_mid_stream_the_scan_reports_the_bot_without_calling_the_provider() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let slow = FauxModels::slow(vec![faux_text("never")], Arc::clone(&gate));
    let host1 = host_for(profile.path(), slow.clone(), None, None, None, None);
    let opened = host1.open("bot:killed").await.unwrap();
    let sub = opened.conversation.submit(SubmitInput::input("go").with_request_id("req-1")).await.unwrap();
    let sub_id = sub.record.id.to_string();
    for _ in 0..100 {
        if slow.entered.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Closing leaves the live submission `placed` (equivalent to crash mid-stream).
    host1.shutdown().await.unwrap();

    let faux2 = FauxModels::new(vec![faux_text("should never be requested")]);
    let host2 = host_for(profile.path(), faux2.clone(), None, None, None, None);
    let interrupted = host2.interrupted_bots().await.unwrap();
    assert_eq!(interrupted, vec![BotInterruption { bot_id: "bot:killed".to_owned(), submission_id: sub_id }]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(faux2.calls(), 0, "the scan must not resume the interrupted turn");
    let insp = host2.inspect("bot:killed").await.unwrap();
    assert_eq!(insp.interrupted_submissions.len(), 1);
    host2.shutdown().await.unwrap();
}

/// ts: (b1) a turn cut off by a crash runs again when the person resumes it
#[tokio::test]
async fn b1_a_turn_cut_off_by_a_crash_runs_again_when_the_person_resumes_it() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let slow = FauxModels::slow(vec![faux_text("never")], Arc::clone(&gate));
    let host1 = host_for(profile.path(), slow.clone(), None, None, None, None);
    let opened = host1.open("bot:looping").await.unwrap();
    let _sub = opened.conversation.submit(SubmitInput::input("go").with_request_id("req-1")).await.unwrap();
    for _ in 0..100 {
        if slow.entered.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    host1.shutdown().await.unwrap();

    let faux2 = FauxModels::new(vec![faux_text("finally answered")]);
    let host2 = host_for(profile.path(), faux2.clone(), None, Some(5), None, None);
    let reopened = host2.open("bot:looping").await.unwrap();
    assert_eq!(reopened.harness.inspect().unwrap().interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    for _ in 0..200 {
        let insp = reopened.harness.inspect().unwrap();
        if insp.interrupted_submissions.is_empty() && insp.active_submissions.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(faux2.calls() > 0);
    assert!(reopened.harness.inspect().unwrap().interrupted_submissions.is_empty());
    host2.shutdown().await.unwrap();
}

/// ts: (b1b) a turn cut off by a crash with no retry left ends as interrupted, and the Bot takes the next message
#[tokio::test]
async fn b1b_a_turn_cut_off_by_a_crash_with_no_retry_left_ends_as_interrupted_and_the_bot_takes_the_next_message() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let slow = FauxModels::slow(vec![faux_text("never")], Arc::clone(&gate));
    let host1 = host_for(profile.path(), slow.clone(), None, None, None, None);
    let opened = host1.open("bot:spent").await.unwrap();
    let _sub = opened.conversation.submit(SubmitInput::input("go").with_request_id("req-1")).await.unwrap();
    for _ in 0..100 {
        if slow.entered.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    host1.shutdown().await.unwrap();

    let faux2 = FauxModels::new(vec![faux_text("next answer")]);
    let host2 = host_for(profile.path(), faux2.clone(), None, Some(0), None, None);
    let reopened = host2.open("bot:spent").await.unwrap();
    reopened.harness.resume().await.unwrap();
    assert!(reopened.harness.inspect().unwrap().interrupted_submissions.is_empty());
    assert_eq!(faux2.calls(), 0, "the cut-off request is not sent again");
    let view = reopened.conversation.snapshot_view().unwrap();
    assert_eq!(
        view.docs.get("aiden.run-failure").and_then(|v| v.get("reason")).and_then(|v| v.as_str()),
        Some("interrupted")
    );

    let next = reopened.conversation.submit(SubmitInput::input("are you there?")).await.unwrap().wait().await.unwrap();
    assert_eq!(next.status, "done");
    assert_eq!(faux2.calls(), 1);
    host2.shutdown().await.unwrap();
}

/// ts: (b2) the scan closes Bots that have nothing to recover
#[tokio::test]
async fn b2_the_scan_closes_bots_that_have_nothing_to_recover() {
    let profile = tempfile::tempdir().unwrap();
    let host1 = host_for(profile.path(), FauxModels::new(vec![faux_text("done")]), None, None, None, None);
    let opened = host1.open("bot-calm").await.unwrap();
    opened.conversation.configure(faux_ref()).unwrap();
    opened.conversation.submit(SubmitInput::input("hi")).await.unwrap().wait().await.unwrap();
    host1.shutdown().await.unwrap();

    let host2 = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    assert!(host2.interrupted_bots().await.unwrap().is_empty());
    assert!(!host2.is_open("bot-calm"));
    host2.shutdown().await.unwrap();
}

/// A Bot with one finished turn on disk, and a new host that has not scanned it yet.
async fn relaunched_with_a_calm_bot(profile: &Path) -> BotHarnessHost {
    let first = host_for(profile, FauxModels::new(vec![faux_text("done")]), None, None, None, None);
    let opened = first.open("bot-calm").await.unwrap();
    opened.conversation.configure(faux_ref()).unwrap();
    opened.conversation.submit(SubmitInput::input("hi")).await.unwrap().wait().await.unwrap();
    first.shutdown().await.unwrap();
    host_for(profile, FauxModels::new(vec![]), None, None, None, None)
}

/// A chat the person opens right after a launch stays open when the startup scan gets to its Bot.
#[tokio::test]
async fn the_scan_leaves_a_bot_open_that_was_opened_before_it() {
    let profile = tempfile::tempdir().unwrap();
    let host = relaunched_with_a_calm_bot(profile.path()).await;
    let chat = host.open("bot-calm").await.unwrap().conversation;
    assert!(host.interrupted_bots().await.unwrap().is_empty());
    assert!(!chat.is_closed(), "the scan closed the session under the open chat");
    chat.context(None).unwrap();
    host.shutdown().await.unwrap();
}

/// The same when the chat asks while the scan is opening the Bot, and so gets the scan's session.
#[tokio::test]
async fn the_scan_leaves_a_bot_open_that_was_asked_for_while_it_looked() {
    type Opening = Pin<Box<dyn Future<Output = DurableConversation> + Send>>;
    let profile = tempfile::tempdir().unwrap();
    let host = relaunched_with_a_calm_bot(profile.path()).await;
    let asked: Arc<Mutex<Option<Opening>>> = Arc::default();
    // The scan holds the Bot's lock here, so one poll puts the chat's request next in line for it.
    host.set_on_open({
        let (host, asked) = (host.clone(), Arc::clone(&asked));
        Arc::new(move |slot| {
            let (host, bot_id) = (host.clone(), slot.bot_id().to_owned());
            let mut opening: Opening = Box::pin(async move { host.open(&bot_id).await.unwrap().conversation });
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(opening.as_mut().poll(&mut context).is_pending(), "the scan holds the lock");
            *asked.lock().unwrap() = Some(opening);
            Ok(())
        })
    });
    let scan = tokio::spawn({
        let host = host.clone();
        async move { host.interrupted_bots().await.unwrap() }
    });
    wait_for("the chat to ask", async || asked.lock().unwrap().is_some()).await;
    let opening = asked.lock().unwrap().take().unwrap();
    let chat = opening.await;
    assert!(scan.await.unwrap().is_empty());
    assert!(!chat.is_closed(), "the scan closed the session under the chat that asked for it");
    host.shutdown().await.unwrap();
}

/// ts: (c) destroy during a live stream aborts it and removes the Bot directory
#[tokio::test]
async fn c_destroy_during_a_live_stream_aborts_it_and_removes_the_bot_directory() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let slow = FauxModels::slow(vec![faux_text("never"), faux_text("never")], Arc::clone(&gate));
    let host = host_for(profile.path(), slow.clone(), None, None, None, None);
    let opened = host.open("bot-doomed").await.unwrap();
    opened.conversation.configure(faux_ref()).unwrap();
    let _sub = opened.conversation.submit(SubmitInput::input("go")).await.unwrap();
    for _ in 0..100 {
        if slow.calls() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    host.destroy("bot-doomed").await.unwrap();
    assert!(!profile.path().join("bots/bot-doomed").exists());
    assert!(!host.is_open("bot-doomed"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(slow.calls(), 1);
    assert!(!profile.path().join("bots/bot-doomed").exists());
    let err = host.open("bot-doomed").await.err().unwrap();
    assert!(err.to_string().contains("deleted"));
    host.shutdown().await.unwrap();
}

/// rust-only: a program that still writes into the Bot's folder (a session's reader, an indexer) does not fail
/// the delete with "Directory not empty".
#[tokio::test]
async fn destroy_removes_the_bots_folder_while_files_still_arrive_in_it() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    host.open("bot-doomed").await.unwrap();
    let dir = profile.path().join("bots/bot-doomed");
    let writer = std::thread::spawn({
        let dir = dir.clone();
        move || {
            let clock = aiden_core::SystemClock::new();
            let end = aiden_core::Clock::monotonic(&clock) + Duration::from_millis(150);
            let mut number = 0;
            while aiden_core::Clock::monotonic(&clock) < end {
                number += 1;
                drop(std::fs::write(dir.join(format!("late-{number}")), "x"));
            }
        }
    });
    let destroyed = host.destroy("bot-doomed").await;
    writer.join().unwrap();
    destroyed.unwrap();
    assert!(!dir.exists());
    host.shutdown().await.unwrap();
}

/// ts: (c2) suspend during a live stream leaves the turn placed and paused, with no further provider calls
#[tokio::test]
async fn c2_suspend_during_a_live_stream_leaves_the_turn_placed_and_paused_with_no_further_provider_calls() {
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let slow = FauxModels::slow(vec![faux_text("never"), faux_text("after resume")], Arc::clone(&gate));
    let host = host_for(profile.path(), slow.clone(), None, None, None, None);
    let opened = host.open("bot-suspended").await.unwrap();
    opened.conversation.configure(faux_ref()).unwrap();
    let sub = opened.conversation.submit(SubmitInput::input("go")).await.unwrap();
    let sub_id = sub.record.id.to_string();
    for _ in 0..100 {
        if slow.calls() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    assert_eq!(host.suspend("bot-suspended", None).await.unwrap(), BotSuspendOutcome::Closed);
    assert!(!host.is_open("bot-suspended"));
    let insp = host.inspect("bot-suspended").await.unwrap();
    assert_eq!(insp.interrupted_submissions, vec![sub_id]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(slow.calls(), 1);
    assert!(profile.path().join("bots/bot-suspended").join(BOT_SESSION_FILE).exists());
    host.shutdown().await.unwrap();
}

/// A provider whose request ends with its own error once the turn's signal aborts, all in one poll, so
/// the harness cannot see the abort first.
struct AbortsWithinOnePoll(AtomicBool);

impl DurableModelProvider for AbortsWithinOnePoll {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async move {
            while !signal.aborted() {
                std::thread::yield_now();
            }
            Err("aborted".to_owned())
        })
    }
}

/// A close that lands while the provider's future runs still leaves the turn for the next open; it was
/// settled as a model error, so a turn waiting for the person was lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_during_the_providers_last_poll_keeps_the_turn_interrupted() {
    let profile = tempfile::tempdir().unwrap();
    let models = Arc::new(AbortsWithinOnePoll(AtomicBool::new(false)));
    let host = host_for(profile.path(), models.clone(), None, None, None, None);
    let opened = host.open("bot-racing").await.unwrap();
    opened.conversation.configure(faux_ref()).unwrap();
    let sub = opened.conversation.submit(SubmitInput::input("go")).await.unwrap();
    wait_for("the provider request", async || models.0.load(Ordering::SeqCst)).await;

    assert_eq!(host.suspend("bot-racing", None).await.unwrap(), BotSuspendOutcome::Closed);
    let insp = host.inspect("bot-racing").await.unwrap();
    assert_eq!(insp.interrupted_submissions, vec![sub.record.id.to_string()]);
    host.shutdown().await.unwrap();
}

/// ts: (c3) suspend of a Bot that is not open reports not_open
#[tokio::test]
async fn c3_suspend_of_a_bot_that_is_not_open_reports_not_open() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    assert_eq!(host.suspend("bot-cold", None).await.unwrap(), BotSuspendOutcome::NotOpen);
    assert!(!host.is_open("bot-cold"));
    host.shutdown().await.unwrap();
}

/// ts: (c4) suspend gives up within its bound when a close hangs, and the close keeps going
#[tokio::test]
async fn c4_suspend_gives_up_within_its_bound_when_a_close_hangs_and_the_close_keeps_going() {
    let profile = tempfile::tempdir().unwrap();
    let (stuck, first) = StuckHost::running(profile.path(), "bot-stuck").await;
    let suspended = tokio::time::timeout(Duration::from_secs(2), stuck.host.suspend("bot-stuck", Some(150))).await;
    let outcome = suspended.expect("suspend returned within its bound").unwrap();
    assert_eq!(outcome, BotSuspendOutcome::TimedOut);
    assert_eq!(stuck.reports.lock().unwrap().len(), 1, "the hung close is reported");

    let opener = stuck.host.clone();
    let reopening = tokio::spawn(async move { opener.open("bot-stuck").await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!reopening.is_finished(), "a reopen waits for the close that is still running");
    stuck.release.add_permits(1);
    let second = reopening.await.unwrap().unwrap();
    assert!(!second.conversation.is_closed());
    assert_eq!(second.conversation.id(), first.conversation.id());
    stuck.host.shutdown().await.unwrap();
}

/// ts: (d) sweepOrphans removes directories with no known Bot
#[tokio::test]
async fn d_sweep_orphans_removes_directories_with_no_known_bot() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    host.open("bot:known").await.unwrap();
    std::fs::create_dir_all(profile.path().join("bots/bot-orphan")).unwrap();
    std::fs::write(profile.path().join("bots/bot-orphan").join(BOT_SESSION_FILE), "").unwrap();
    let known = HashSet::from(["bot:known".to_owned()]);
    let removed = host.sweep_orphans(&known).await.unwrap();
    assert_eq!(removed, vec!["bot-orphan"]);
    let mut entries: Vec<String> = std::fs::read_dir(profile.path().join("bots"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["bot~3aknown", "runtime.lease.lock", "runtime.lock"]);
    host.shutdown().await.unwrap();
}

/// rust-only: the sweep never removes what may be a person's. Only a folder this host named itself and
/// that holds nothing but the session's own files is one of a Bot that is gone
#[tokio::test]
async fn a_sweep_leaves_everything_that_may_be_a_persons() {
    let profile = tempfile::tempdir().unwrap();
    let reports: Arc<Mutex<Vec<String>>> = Arc::default();
    let told = Arc::clone(&reports);
    let host = create_deferred_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.path().to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(|_| FauxModels::new(vec![])),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: Some(Arc::new(move |bot, _| told.lock().unwrap().push(bot.to_owned()))),
    });
    let bots = profile.path().join("bots");
    let put = |file: &str| {
        std::fs::create_dir_all(bots.join(file).parent().unwrap()).unwrap();
        std::fs::write(bots.join(file), file).unwrap();
    };
    let own = [
        "bot~3agone/session.sqlite",
        "bot~3agone/session.sqlite-wal",
        "bot~3agone/session.sqlite.corrupt-17",
        "bot~3agone/session.sqlite.serve-import",
        "bot~3agone/routines/task-1/session.sqlite",
        "bot~3agone/routines/task-1/session.sqlite-wal",
        // v0.75.0 opened only a routine of this one.
        "bot~3aroutines/routines/task~3a2/session.sqlite",
    ];
    let kept = [
        // `aiden serve` named a Bot's folder after its plain id.
        "bot:known/workspace/plan.txt",
        "bot:known/memory.md",
        "bot:lost/workspace/plan.txt",
        "bot-lost/session.sqlite",
        "bot-lost/workspace/plan.txt",
        "bot~3amemory/session.sqlite",
        "bot~3amemory/memory/MEMORY.md",
        "bot-notes/notes.txt",
        "bot~3anotes/session.sqlite",
        "bot~3anotes/routines/task-1/session.sqlite",
        "bot~3anotes/routines/task-1/notes.txt",
        "bot~3anested/routines/task-1/routines/task-2/session.sqlite",
        "bot~3anamed/routines/My task/session.sqlite",
        "My files/plan.txt",
    ];
    own.iter().chain(&kept).for_each(|file| put(file));
    // Its folder was made, but the routine never ran.
    std::fs::create_dir_all(bots.join("bot~3agone/routines/task-2")).unwrap();
    let mut removed = host.sweep_orphans(&HashSet::from(["bot:known".to_owned()])).await.unwrap();
    removed.sort();
    assert_eq!(removed, ["bot~3agone", "bot~3aroutines"]);
    assert!(removed.iter().all(|name| !bots.join(name).exists()));
    for file in kept {
        assert_eq!(std::fs::read_to_string(bots.join(file)).unwrap(), file);
    }
    let mut told = reports.lock().unwrap().clone();
    told.sort();
    // A known Bot's own folder is nothing to tell about.
    assert_eq!(
        told,
        ["My files", "bot-lost", "bot-notes", "bot:lost", "bot:memory", "bot:named", "bot:nested", "bot:notes"]
    );
    host.shutdown().await.unwrap();
}

/// ts: (e) a second host in another process is refused and touches nothing
#[tokio::test]
async fn e_a_second_host_in_another_process_is_refused_and_touches_nothing() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    host.open("bot-held").await.unwrap();
    let mut before: Vec<String> = std::fs::read_dir(profile.path().join("bots"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    before.sort();
    let second = create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.path().to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(|_| FauxModels::new(vec![])),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    })
    .unwrap();
    assert!(matches!(second, BotHarnessHostCreateResult::Unavailable { reason: "held_by_live_process", .. }));
    let mut after: Vec<String> = std::fs::read_dir(profile.path().join("bots"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    after.sort();
    assert_eq!(after, before);
    host.shutdown().await.unwrap();
}

/// ts: (e2) the profile is available again after shutdown
#[tokio::test]
async fn e2_the_profile_is_available_again_after_shutdown() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    host.shutdown().await.unwrap();
    let second = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    second.shutdown().await.unwrap();
}

/// ts: a shut down host cannot delete a replacement host's Bot
#[tokio::test]
async fn a_shut_down_host_cannot_delete_a_replacement_hosts_bot() {
    let profile = tempfile::tempdir().unwrap();
    let old_host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    old_host.shutdown().await.unwrap();
    let replacement = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    replacement.open("bot-replacement").await.unwrap();
    let session = profile.path().join("bots/bot-replacement").join(BOT_SESSION_FILE);
    assert!(session.exists());
    assert!(old_host.destroy("bot-replacement").await.unwrap_err().to_string().contains("shut down"));
    assert!(old_host.sweep_orphans(&HashSet::new()).await.unwrap_err().to_string().contains("shut down"));
    assert!(old_host.close("bot-replacement").await.unwrap_err().to_string().contains("shut down"));
    assert!(old_host.touch("bot-replacement").unwrap_err().to_string().contains("shut down"));
    assert!(session.exists());
    assert!(replacement.is_open("bot-replacement"));
    replacement.shutdown().await.unwrap();
}

/// rust-only: shutdown holds the profile guard until the last session has really closed
#[tokio::test]
async fn shutdown_holds_the_profile_guard_until_the_last_session_has_really_closed() {
    let profile = tempfile::tempdir().unwrap();
    let (stuck, first) = StuckHost::running(profile.path(), "bot-inspected").await;
    let closer = stuck.host.clone();
    let shutdown = tokio::spawn(async move { closer.shutdown().await });
    wait_for("the close to start", async || first.conversation.is_closed()).await;
    assert!(profile_is_held(profile.path()), "another runtime is refused while a tool still runs");
    assert!(!shutdown.is_finished());
    stuck.release.add_permits(1);
    shutdown.await.unwrap().unwrap();
    assert!(!profile_is_held(profile.path()));
}

/// ts: (f) a corrupt session file is moved aside and a fresh conversation opens
#[tokio::test]
async fn f_a_corrupt_session_file_is_moved_aside_and_a_fresh_conversation_opens() {
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path().join("bots/bot-corrupt");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(BOT_SESSION_FILE), "not a database at all ".repeat(100)).unwrap();
    let faux = FauxModels::new(vec![faux_text("fresh")]);
    let host = host_for(profile.path(), faux, None, None, Some(Arc::new(|| 1_700_000_000_000)), None);

    let opened = host.open("bot-corrupt").await.unwrap();
    let expected = format!("{BOT_SESSION_FILE}.corrupt-1700000000000");
    assert_eq!(opened.recovered_corrupt_file.as_deref(), Some(expected.as_str()));
    assert!(dir.join(&expected).exists());
    opened.conversation.configure(faux_ref()).unwrap();
    let settled = opened.conversation.submit(SubmitInput::input("hi")).await.unwrap().wait().await.unwrap();
    assert_eq!(settled.status, "done");

    let again = host.open("bot-corrupt").await.unwrap();
    assert_eq!(again.recovered_corrupt_file, None);
    host.shutdown().await.unwrap();
}

/// ts: (g) a storage failure drops the failed session, reports it, and the Bot reopens with its history
#[tokio::test]
async fn g_a_storage_failure_drops_the_failed_session_reports_it_and_the_bot_reopens_with_its_history() {
    let profile = tempfile::tempdir().unwrap();
    let faux = FauxModels::new(vec![faux_text("before"), faux_text("after")]);
    let reports: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let reports_c = Arc::clone(&reports);
    let host = host_for(
        profile.path(),
        faux,
        None,
        None,
        None,
        Some(Arc::new(move |bot_id, err| reports_c.lock().unwrap().push((bot_id.to_owned(), err.to_owned())))),
    );
    let first = host.open("bot-fail").await.unwrap();
    first.conversation.configure(faux_ref()).unwrap();
    first.conversation.submit(SubmitInput::input("one")).await.unwrap().wait().await.unwrap();

    // Another connection holds an exclusive write lock so the next commit fails.
    let blocker = Connection::open(profile.path().join("bots/bot-fail").join(BOT_SESSION_FILE)).unwrap();
    blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let failed = first.conversation.submit(SubmitInput::input("lost")).await;
    assert!(failed.is_err());
    assert!(!host.is_open("bot-fail"), "failed session must be evicted");
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);

    assert!(!reports.lock().unwrap().is_empty(), "the storage failure reaches onReport");

    let reopened = host.open("bot-fail").await.unwrap();
    assert_eq!(reopened.conversation.id(), first.conversation.id());
    reopened.conversation.submit(SubmitInput::input("two")).await.unwrap().wait().await.unwrap();
    let view = reopened.conversation.context(None).unwrap();
    assert_eq!(
        view.entries.iter().filter(|e| e.kind == USER_ENTRY_KIND).count(),
        2,
        "committed history survives; the failed submission was never committed"
    );
    host.shutdown().await.unwrap();
}

/// ts: failed close retains the profile guard and open retries teardown
#[tokio::test]
async fn failed_close_retains_the_profile_guard_and_open_retries_teardown() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    let first = host.open("bot-close-retry").await.unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_c = Arc::clone(&attempts);
    first.harness.set_before_close(Arc::new(move || {
        if attempts_c.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err("teardown failed".to_owned());
        }
        Ok(())
    }));
    let err = host.close("bot-close-retry").await.err().unwrap();
    assert!(err.to_string().contains("teardown failed"));
    // Profile guard must still be held (another host cannot acquire it while teardown failed).
    assert!(matches!(
        create_bot_harness_host(BotHarnessHostOptions {
            profile_dir: profile.path().to_path_buf(),
            build_registry: Arc::new(|_| DurableRegistry::new()),
            models: Arc::new(|_| FauxModels::new(vec![])),
            idle_close_ms: None,
            max_retries: None,
            now: None,
            on_report: None,
        })
        .unwrap(),
        BotHarnessHostCreateResult::Unavailable { .. }
    ));
    let reopened = host.open("bot-close-retry").await.unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2, "open retried teardown before reopening");
    assert!(!reopened.conversation.is_closed());
    reopened.conversation.context(None).unwrap();
    host.shutdown().await.unwrap();
}

/// ts: shutdown holds the profile guard until an admitted inspection finishes
#[tokio::test]
async fn shutdown_holds_the_profile_guard_until_an_admitted_inspection_finishes() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    let entry = host.open("bot-inspected").await.unwrap();
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let entered_c = Arc::clone(&entered);
    let gate_c = Arc::clone(&gate);
    entry.harness.set_before_inspect(Arc::new(move || {
        let entered = Arc::clone(&entered_c);
        let gate = Arc::clone(&gate_c);
        Box::pin(async move {
            entered.notify_one();
            gate.notified().await;
        })
    }));

    let host_for_inspect = host.clone();
    let pending = tokio::spawn(async move { host_for_inspect.inspect("bot-inspected").await });
    entered.notified().await;

    let host_for_shutdown = host.clone();
    let shutdown = tokio::spawn(async move { host_for_shutdown.shutdown().await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    // While inspection is in flight, profile guard is still held.
    assert!(matches!(
        create_bot_harness_host(BotHarnessHostOptions {
            profile_dir: profile.path().to_path_buf(),
            build_registry: Arc::new(|_| DurableRegistry::new()),
            models: Arc::new(|_| FauxModels::new(vec![])),
            idle_close_ms: None,
            max_retries: None,
            now: None,
            on_report: None,
        })
        .unwrap(),
        BotHarnessHostCreateResult::Unavailable { .. }
    ));

    gate.notify_one();
    pending.await.unwrap().unwrap();
    shutdown.await.unwrap().unwrap();

    // Once shutdown completes, a replacement host acquires the lock cleanly.
    let replacement = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    replacement.shutdown().await.unwrap();
}

/// rust-only: the header filter removes every pi attribution header.
#[tokio::test]
async fn the_header_filter_removes_every_pi_attribution_header() {
    use aiden_bot_runtime::harness_host::{OPENROUTER_ATTRIBUTION_HEADERS, strip_openrouter_attribution_headers};
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded_headers: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_c = Arc::clone(&recorded_headers);
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let raw = String::from_utf8_lossy(&buf[..n]);
            let mut hdrs = HashMap::new();
            for line in raw.lines().skip(1) {
                if line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                }
            }
            recorded_c.lock().unwrap().push(hdrs);
            let body = r#"{"choices":[{"message":{"role":"assistant","content":"hi"}}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    struct LoopbackOpenRouter {
        addr: std::net::SocketAddr,
    }
    impl DurableModelProvider for LoopbackOpenRouter {
        fn generate(
            &self,
            _request: DurableModelRequest,
            _signal: BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
            let addr = self.addr;
            Box::pin(async move {
                let mut headers = HashMap::from([
                    ("Authorization".to_owned(), "Bearer test-key".to_owned()),
                    ("HTTP-Referer".to_owned(), "https://pi.dev".to_owned()),
                    ("X-Title".to_owned(), "pi".to_owned()),
                    ("X-OpenRouter-Title".to_owned(), "pi".to_owned()),
                    ("X-OpenRouter-Categories".to_owned(), "agent".to_owned()),
                ]);
                strip_openrouter_attribution_headers(&mut headers);
                let mut stream = tokio::net::TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
                let mut req = String::from("POST /api/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\n");
                for (k, v) in &headers {
                    req.push_str(&format!("{k}: {v}\r\n"));
                }
                req.push_str("Content-Length: 2\r\nConnection: close\r\n\r\n{}");
                stream.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
                let mut resp = Vec::new();
                let _ = stream.read_to_end(&mut resp).await;
                Ok(faux_text("hi"))
            })
        }
    }

    let profile = tempfile::tempdir().unwrap();
    let provider: Arc<dyn DurableModelProvider> = Arc::new(LoopbackOpenRouter { addr });
    let host = match create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.path().to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(move |_| Arc::clone(&provider)),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    })
    .unwrap()
    {
        BotHarnessHostCreateResult::Host(h) => h,
        BotHarnessHostCreateResult::Unavailable { .. } => panic!("profile lock should be free"),
    };
    let opened = host.open("bot-router").await.unwrap();
    opened
        .conversation
        .configure(DurableAgentConfig {
            model: Some(DurableModelRef { provider: "openrouter".to_owned(), model_id: "anthropic/claude".to_owned() }),
            system_prompt: None,
        })
        .unwrap();
    let settled = opened.conversation.submit(SubmitInput::input("hello")).await.unwrap().wait().await.unwrap();
    assert_eq!(settled.status, "done");
    host.shutdown().await.unwrap();
    let _ = server.await;

    let requests = recorded_headers.lock().unwrap();
    assert!(!requests.is_empty());
    let leaked: Vec<&&str> = OPENROUTER_ATTRIBUTION_HEADERS
        .iter()
        .filter(|h| requests.iter().any(|r| r.contains_key(&h.to_ascii_lowercase())))
        .collect();
    assert!(leaked.is_empty(), "OpenRouter attribution headers must be stripped: {leaked:?}");
}

/// ts: a Bot's requests to OpenRouter carry no pi attribution headers
#[tokio::test]
async fn a_bots_requests_to_openrouter_carry_no_pi_attribution_headers() {
    use aiden_bot_runtime::harness_host::{
        BotModelRuntime, BotModelSpec, BotModelStream, OPENROUTER_ATTRIBUTION_HEADERS, create_bot_runtime_models,
    };
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::default();
    let recorded_c = Arc::clone(&recorded);
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let raw = String::from_utf8_lossy(&buf[..n]);
            let mut headers = HashMap::new();
            for line in raw.lines().skip(1) {
                if line.is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(':') {
                    headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
                }
            }
            recorded_c.lock().unwrap().push(headers);
            let body = r#"{"choices":[{"message":{"role":"assistant","content":"hi"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    struct OpenRouterBotStream {
        addr: std::net::SocketAddr,
    }
    impl BotModelStream for OpenRouterBotStream {
        fn generate(
            &self,
            _: &SessionSlot,
            model: &BotModelSpec,
            _request: DurableModelRequest,
            _signal: BotSignal,
        ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
            let addr = self.addr;
            let headers = model.headers.clone();
            Box::pin(async move {
                let mut stream = tokio::net::TcpStream::connect(addr).await.map_err(|error| error.to_string())?;
                let mut request = String::from("POST /api/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\n");
                for (key, value) in &headers {
                    request.push_str(&format!("{key}: {value}\r\n"));
                }
                request.push_str("Content-Length: 2\r\nConnection: close\r\n\r\n{}");
                stream.write_all(request.as_bytes()).await.map_err(|error| error.to_string())?;
                let mut response = Vec::new();
                let _ = stream.read_to_end(&mut response).await;
                Ok(faux_text("hello"))
            })
        }
    }
    let runtime_models = create_bot_runtime_models();
    let models = runtime_models.clone();
    let profile = tempfile::tempdir().unwrap();
    let host = match create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.path().to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(move |slot| models.models_for(slot)),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    })
    .unwrap()
    {
        BotHarnessHostCreateResult::Host(host) => host,
        BotHarnessHostCreateResult::Unavailable { .. } => panic!("profile lock should be free"),
    };
    let opened = host.open("bot-router").await.unwrap();
    let headers = HashMap::from([
        ("Authorization".to_owned(), "Bearer test-key".to_owned()),
        ("HTTP-Referer".to_owned(), "https://pi.dev".to_owned()),
        ("X-Title".to_owned(), "pi".to_owned()),
        ("X-OpenRouter-Title".to_owned(), "pi".to_owned()),
        ("X-OpenRouter-Categories".to_owned(), "agent".to_owned()),
    ]);
    runtime_models.register(
        "bot-router",
        BotModelRuntime {
            model: BotModelSpec::new("openrouter", "anthropic/claude", headers),
            stream: Arc::new(OpenRouterBotStream { addr }),
            compaction: None,
        },
    );
    opened
        .conversation
        .configure(DurableAgentConfig {
            model: Some(DurableModelRef { provider: "openrouter".to_owned(), model_id: "anthropic/claude".to_owned() }),
            system_prompt: None,
        })
        .unwrap();
    let settled = opened.conversation.submit(SubmitInput::input("hello")).await.unwrap().wait().await.unwrap();
    assert_eq!(settled.status, "done");
    host.shutdown().await.unwrap();
    let _ = server.await;
    let requests = recorded.lock().unwrap();
    assert!(!requests.is_empty());
    let leaked: Vec<&&str> = OPENROUTER_ATTRIBUTION_HEADERS
        .iter()
        .filter(|header| requests.iter().any(|request| request.contains_key(&header.to_ascii_lowercase())))
        .collect();
    assert!(leaked.is_empty(), "OpenRouter attribution headers must be stripped: {leaked:?}");
    assert_eq!(requests[0].get("authorization").map(String::as_str), Some("Bearer test-key"));
}

/// ts: open rejects ids that are not a single safe path segment
#[tokio::test]
async fn open_rejects_ids_that_are_not_a_single_safe_path_segment() {
    let profile = tempfile::tempdir().unwrap();
    let host = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    assert!(host.open("../escape").await.err().unwrap().to_string().contains("Invalid Bot id"));
    assert!(host.open("").await.err().unwrap().to_string().contains("Invalid Bot id"));
    host.shutdown().await.unwrap();
}

/// Starting the app builds a host before any Bot is used: it must neither write Bot files nor fail
/// while another window holds them, and it must work once they are free.
#[tokio::test]
async fn a_deferred_host_takes_the_profile_on_first_use() {
    let profile = tempfile::tempdir().unwrap();
    let deferred = aiden_bot_runtime::harness_host::create_deferred_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.path().to_path_buf(),
        build_registry: Arc::new(|_| DurableRegistry::new()),
        models: Arc::new(|_| FauxModels::new(vec![])),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    });
    assert!(deferred.interrupted_bots().await.unwrap().is_empty());
    assert!(!profile.path().join("bots").exists(), "creating a host must not write Bot files");

    let other = host_for(profile.path(), FauxModels::new(vec![]), None, None, None, None);
    other.open("bot-a").await.unwrap();
    let refused = deferred.open("bot-a").await.err().expect("another window holds the Bots");
    assert_eq!(refused.to_string(), "Bots are open in another Aiden window.");
    assert_eq!(deferred.destroy("bot-a").await.unwrap_err().to_string(), refused.to_string());

    other.shutdown().await.unwrap();
    deferred.open("bot-a").await.unwrap();
    assert!(profile_is_held(profile.path()));
    deferred.shutdown().await.unwrap();
    assert!(!profile_is_held(profile.path()));
    assert_eq!(deferred.open("bot-a").await.err().unwrap().to_string(), "The Bot runtime is shut down");
}

//! port-of: main/services/hooks/hook-dispatcher.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_hooks::{
    ActiveHook, AidenHookDispatcher, HookCommandHandler, HookDefinition, HookDispatchContext, HookDispatcher,
    HookDispatcherOptions, HookDispatcherSource, HookEvent, HookPayload, HookPermissionDecision, HookRawRun, HookRunFn,
    HookRunResultKind, HookScope, HookSource,
};
use async_trait::async_trait;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn hook_def(id: &str, runs_async: bool, event: HookEvent) -> HookDefinition {
    let mut handler = HookCommandHandler::command(format!("./{id}.sh"));
    if runs_async {
        handler.runs_async = Some(true);
    }
    HookDefinition {
        id: id.to_owned(),
        name: id.to_owned(),
        event,
        matcher: String::new(),
        handler,
        scope: HookScope::Global,
        source: HookSource::Settings,
        digest: format!("digest-{id}"),
    }
}

fn raw() -> HookRawRun {
    HookRawRun {
        started_at: 0,
        duration_ms: 1,
        exit_code: Some(0),
        timed_out: false,
        output_limit_exceeded: false,
        aborted: false,
        stdout: String::new(),
        stderr: String::new(),
        spawn_error: None,
    }
}

struct FnSource {
    f: Arc<dyn Fn() -> Result<Vec<ActiveHook>, String> + Send + Sync>,
}

#[async_trait]
impl HookDispatcherSource for FnSource {
    async fn active_hooks(
        &self,
        _event: HookEvent,
        _scopes: &[HookScope],
        _cwd: &str,
    ) -> Result<Vec<ActiveHook>, String> {
        (self.f)()
    }

    fn may_have_active_hooks(&self, _event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
        true
    }
}

fn stop_payload() -> HookPayload {
    HookPayload::new(HookEvent::Stop, "chat-1", "/tmp")
}

fn pre_tool_payload() -> HookPayload {
    let mut p = HookPayload::new(HookEvent::PreToolUse, "chat-1", "/tmp");
    p.aiden_tool_name = Some("run_command".to_owned());
    p.tool_input = json!({ "command": "ls" }).as_object().cloned();
    p
}

fn ctx() -> HookDispatchContext {
    HookDispatchContext {
        scopes: vec![HookScope::Global],
        cwd: "/tmp".to_owned(),
        session_id: "chat-1".to_owned(),
        idempotency_key: None,
        signal: None,
        report_async: None,
    }
}

struct Gate {
    started: Arc<Mutex<Vec<String>>>,
    release: Arc<Mutex<BTreeMap<String, oneshot::Sender<HookRawRun>>>>,
    run: HookRunFn,
}

fn gated_run() -> Gate {
    let started: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let release: Arc<Mutex<BTreeMap<String, oneshot::Sender<HookRawRun>>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let started_c = started.clone();
    let release_c = release.clone();
    let run: HookRunFn = Arc::new(move |def, _payload, run_ctx| {
        let started_c = started_c.clone();
        let release_c = release_c.clone();
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            started_c.lock().expect("lock").push(def.id.clone());
            release_c.lock().expect("lock").insert(def.id.clone(), tx);
            if let Some(sig) = run_ctx.signal {
                tokio::select! {
                    res = rx => res.unwrap_or_else(|_| raw()),
                    () = sig.cancelled() => {
                        let mut r = raw();
                        r.aborted = true;
                        r.exit_code = None;
                        r
                    }
                }
            } else {
                rx.await.unwrap_or_else(|_| raw())
            }
        })
    });
    Gate { started, release, run }
}

impl Gate {
    fn release(&self, id: &str, result: HookRawRun) {
        if let Some(tx) = self.release.lock().expect("lock").remove(id) {
            let _ = tx.send(result);
        }
    }

    fn started(&self) -> Vec<String> {
        self.started.lock().expect("lock").clone()
    }
}

/// ts: when hooks can't be loaded, a tool call is blocked and other events carry on with a notice
#[tokio::test]
async fn when_hooks_cannot_load_tool_call_is_blocked_others_carry_on() {
    let fail = Arc::new(AtomicBool::new(true));
    let runs = Arc::new(AtomicUsize::new(0));
    let fail_c = fail.clone();
    let runs_c = runs.clone();
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(move || {
            if fail_c.load(Ordering::SeqCst) {
                Err("hooks.json is unreadable".to_owned())
            } else {
                Ok(vec![ActiveHook::runnable(hook_def("guard", false, HookEvent::PreToolUse))])
            }
        }),
    }));
    opts.run = Some(Arc::new(move |_, _, _| {
        let runs_c = runs_c.clone();
        Box::pin(async move {
            runs_c.fetch_add(1, Ordering::SeqCst);
            raw()
        })
    }));
    let dispatcher = AidenHookDispatcher::new(opts);

    let mut c1 = ctx();
    c1.idempotency_key = Some("call-1".to_owned());
    let blocked = dispatcher.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c1.clone()).await.expect("ok");
    assert_eq!(blocked.decision, Some(HookPermissionDecision::Deny));
    assert!(blocked.reason.as_deref().is_some_and(|r| {
        r.contains("could not load your hooks, so it blocked this tool call: hooks.json is unreadable")
    }));
    assert!(blocked.notices.as_ref().and_then(|n| n.first()).is_some_and(|n| n.contains("blocked this tool call")));

    let carried = dispatcher.dispatch(HookEvent::Stop, stop_payload(), ctx()).await.expect("ok");
    assert_eq!(carried.decision, None);
    assert!(carried.notices.as_ref().and_then(|n| n.first()).is_some_and(|n| {
        n.contains("could not load your hooks and continued without them: hooks.json is unreadable")
    }));

    fail.store(false, Ordering::SeqCst);
    let replay = dispatcher.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c1).await.expect("ok");
    assert_eq!(replay.decision, None);
    assert_eq!(replay.ran_hooks, vec!["guard"]);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// ts: an async hook is not awaited, logs its run, and reports its message to the person
#[tokio::test]
async fn async_hook_is_not_awaited_logs_run_and_reports_message() {
    let gate = gated_run();
    let reported: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(|| Ok(vec![ActiveHook::runnable(hook_def("setup", true, HookEvent::Stop))])),
    }));
    opts.run = Some(gate.run.clone());
    let dispatcher = AidenHookDispatcher::new(opts);

    let rep_c = reported.clone();
    let mut c = ctx();
    c.report_async = Some(Arc::new(move |lines| {
        rep_c.lock().expect("lock").push(lines);
    }));
    let outcome = dispatcher.dispatch(HookEvent::Stop, stop_payload(), c).await.expect("ok");
    assert!(outcome.ran_hooks.is_empty());
    tokio::task::yield_now().await;
    assert_eq!(gate.started(), vec!["setup"]);
    assert_eq!(dispatcher.background_hook_count(), 1);
    assert!(dispatcher.last_run("setup").is_none());

    let mut done = raw();
    done.stdout = json!({ "systemMessage": "Dependencies installed." }).to_string();
    gate.release("setup", done);
    dispatcher.when_background_idle().await;
    assert_eq!(dispatcher.last_run("setup").map(|r| r.result), Some(HookRunResultKind::Ok));
    assert_eq!(*reported.lock().expect("lock"), vec![vec!["setup: Dependencies installed.".to_owned()]]);
}

/// ts: a failing async hook can't block, and its error reaches the person
#[tokio::test]
async fn failing_async_hook_cannot_block_and_error_reaches_person() {
    let reported: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let exit_code = Arc::new(AtomicI32::new(2));
    let code_c = exit_code.clone();
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(|| Ok(vec![ActiveHook::runnable(hook_def("lint", true, HookEvent::PreToolUse))])),
    }));
    opts.run = Some(Arc::new(move |_, _, _| {
        let code = code_c.load(Ordering::SeqCst);
        Box::pin(async move {
            let mut r = raw();
            r.exit_code = Some(code);
            r.stderr = "nope".to_owned();
            r
        })
    }));
    let dispatcher = AidenHookDispatcher::new(opts);

    let rep_c = reported.clone();
    let mut c = ctx();
    c.report_async = Some(Arc::new(move |lines| {
        rep_c.lock().expect("lock").push(lines);
    }));
    let outcome = dispatcher.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c.clone()).await.expect("ok");
    assert_eq!(outcome.decision, None);
    dispatcher.when_background_idle().await;
    assert_eq!(dispatcher.last_run("lint").map(|r| r.result), Some(HookRunResultKind::Blocked));

    exit_code.store(1, Ordering::SeqCst);
    let _ = dispatcher.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c).await.expect("ok");
    dispatcher.when_background_idle().await;
    let rep = reported.lock().expect("lock").clone();
    assert_eq!(rep.len(), 1);
    assert!(rep[0][0].starts_with("Hook \"lint\" ") && rep[0][0].ends_with(" in the background."));
}

/// ts: async hooks run a few at a time, a full queue skips new ones, and stopping clears them
#[tokio::test]
async fn async_hooks_bounded_concurrency_queue_limit_and_stop() {
    let gate = gated_run();
    let reported: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(|| {
            Ok((0..5).map(|i| ActiveHook::runnable(hook_def(&format!("h{i}"), true, HookEvent::Stop))).collect())
        }),
    }));
    opts.run = Some(gate.run.clone());
    opts.async_concurrency = 2;
    opts.async_queue_limit = 2;
    let dispatcher = AidenHookDispatcher::new(opts);

    let rep_c = reported.clone();
    let mut c = ctx();
    c.report_async = Some(Arc::new(move |lines| {
        rep_c.lock().expect("lock").extend(lines);
    }));
    let _ = dispatcher.dispatch(HookEvent::Stop, stop_payload(), c).await.expect("ok");
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
    let mut started = gate.started();
    started.sort();
    assert_eq!(started, vec!["h0", "h1"]);
    assert_eq!(dispatcher.background_hook_count(), 4);
    assert_eq!(
        *reported.lock().expect("lock"),
        vec!["Hook \"h4\" was skipped: too many background hooks are already waiting."]
    );

    gate.release("h0", raw());
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let mut started2 = gate.started();
    started2.sort();
    assert_eq!(started2, vec!["h0", "h1", "h2"]);

    dispatcher.stop_background_hooks();
    dispatcher.when_background_idle().await;
    assert_eq!(dispatcher.background_hook_count(), 0);
    let mut started3 = gate.started();
    started3.sort();
    assert_eq!(started3, vec!["h0", "h1", "h2"]);
}

/// ts: the turn's own signal stops waited hooks but not background ones
#[tokio::test]
async fn turn_signal_stops_waited_hooks_not_background() {
    let gate = gated_run();
    let turn = CancellationToken::new();
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(|| {
            Ok(vec![
                ActiveHook::runnable(hook_def("bg", true, HookEvent::Stop)),
                ActiveHook::runnable(hook_def("fg", false, HookEvent::Stop)),
            ])
        }),
    }));
    opts.run = Some(gate.run.clone());
    let dispatcher = AidenHookDispatcher::new(opts);

    let mut c = ctx();
    c.signal = Some(turn.clone());
    let disp_c = dispatcher.clone();
    let handle = tokio::spawn(async move { disp_c.dispatch(HookEvent::Stop, stop_payload(), c).await.expect("ok") });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let mut started = gate.started();
    started.sort();
    assert_eq!(started, vec!["bg", "fg"]);
    turn.cancel();
    let _ = handle.await.expect("join");
    assert_eq!(dispatcher.background_hook_count(), 1);
    gate.release("bg", raw());
    dispatcher.when_background_idle().await;
    assert_eq!(dispatcher.last_run("bg").map(|r| r.result), Some(HookRunResultKind::Ok));
}

/// ts: an aborted idempotent dispatch does not poison replay, and an evicted in-flight abort cannot delete a newer cached entry
#[tokio::test]
async fn aborted_idempotent_dispatch_does_not_poison_replay() {
    let runs = Arc::new(AtomicUsize::new(0));
    let releases: Arc<Mutex<Vec<oneshot::Sender<HookRawRun>>>> = Arc::new(Mutex::new(Vec::new()));
    let runs_c = runs.clone();
    let releases_c = releases.clone();
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(|| Ok(vec![ActiveHook::runnable(hook_def("guard", false, HookEvent::PreToolUse))])),
    }));
    opts.run = Some(Arc::new(move |_, _, run_ctx| {
        let runs_c = runs_c.clone();
        let releases_c = releases_c.clone();
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            runs_c.fetch_add(1, Ordering::SeqCst);
            releases_c.lock().expect("lock").push(tx);
            if let Some(sig) = run_ctx.signal {
                tokio::select! {
                    res = rx => res.unwrap_or_else(|_| raw()),
                    () = sig.cancelled() => {
                        let mut r = raw();
                        r.aborted = true;
                        r.exit_code = None;
                        r
                    }
                }
            } else {
                rx.await.unwrap_or_else(|_| raw())
            }
        })
    }));
    let dispatcher = AidenHookDispatcher::new(opts);

    let first_sig = CancellationToken::new();
    let mut c1 = ctx();
    c1.idempotency_key = Some("k1".to_owned());
    c1.signal = Some(first_sig.clone());
    let d1 = dispatcher.clone();
    let first =
        tokio::spawn(async move { d1.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c1).await.expect("ok") });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    dispatcher.clear_idempotency_cache();

    let mut c2 = ctx();
    c2.idempotency_key = Some("k1".to_owned());
    let d2 = dispatcher.clone();
    let second =
        tokio::spawn(async move { d2.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c2).await.expect("ok") });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    let mut fresh = raw();
    fresh.stdout = json!({ "systemMessage": "fresh" }).to_string();
    let tx2 = releases.lock().expect("lock").remove(1);
    let _ = tx2.send(fresh);
    let second_outcome = second.await.expect("join");
    assert_eq!(second_outcome.ran_hooks, vec!["guard"]);

    first_sig.cancel();
    let _ = first.await.expect("join");

    let mut c3 = ctx();
    c3.idempotency_key = Some("k1".to_owned());
    let third = dispatcher.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c3).await.expect("ok");
    assert_eq!(third, second_outcome);
    assert_eq!(runs.load(Ordering::SeqCst), 2);

    let abort_only = CancellationToken::new();
    let mut c4 = ctx();
    c4.idempotency_key = Some("k2".to_owned());
    c4.signal = Some(abort_only.clone());
    let d4 = dispatcher.clone();
    let fourth =
        tokio::spawn(async move { d4.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c4).await.expect("ok") });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    abort_only.cancel();
    let _ = fourth.await.expect("join");

    let mut c5 = ctx();
    c5.idempotency_key = Some("k2".to_owned());
    let d5 = dispatcher.clone();
    let fifth =
        tokio::spawn(async move { d5.dispatch(HookEvent::PreToolUse, pre_tool_payload(), c5).await.expect("ok") });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(runs.load(Ordering::SeqCst), 4);
    let tx4 = releases.lock().expect("lock").pop().expect("tx");
    let _ = tx4.send(raw());
    let fifth_outcome = fifth.await.expect("join");
    assert_eq!(fifth_outcome.ran_hooks, vec!["guard"]);
}

/// rust-only: a worktree is deleted only once nothing works in it; main leaves a background hook
/// running in the folder it deletes.
#[tokio::test]
async fn background_hooks_of_one_folder_stop_before_it_is_deleted() {
    // Each run lasts until it is stopped.
    let started = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&started);
    let run: HookRunFn = Arc::new(move |_, _, context| {
        count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            context.signal.expect("a stop signal").cancelled().await;
            HookRawRun { aborted: true, exit_code: None, ..raw() }
        })
    });
    let mut opts = HookDispatcherOptions::new(Arc::new(FnSource {
        f: Arc::new(|| Ok(vec![ActiveHook::runnable(hook_def("bg", true, HookEvent::Stop))])),
    }));
    opts.run = Some(run);
    opts.async_concurrency = 2;
    let dispatcher = AidenHookDispatcher::new(opts);
    for cwd in ["/work/other", "/work/tree/sub", "/work/tree"] {
        let context = HookDispatchContext { cwd: cwd.to_owned(), ..ctx() };
        dispatcher.dispatch(HookEvent::Stop, stop_payload(), context).await.expect("ok");
    }
    while started.load(Ordering::SeqCst) < 2 {
        tokio::task::yield_now().await;
    }
    assert_eq!(dispatcher.background_hook_count(), 3, "two run, the third waits");

    let closed = dispatcher.close_folder(std::path::Path::new("/work/tree")).await;
    assert_eq!(dispatcher.background_hook_count(), 1, "the other folder's hook goes on");
    assert_eq!(started.load(Ordering::SeqCst), 2, "the waiting one never starts");

    // A reply that ends while the folder is being deleted starts none there.
    let stop_in = async |cwd: &str| {
        let context = HookDispatchContext { cwd: cwd.to_owned(), ..ctx() };
        dispatcher.dispatch(HookEvent::Stop, stop_payload(), context).await.expect("ok");
        dispatcher.background_hook_count()
    };
    assert_eq!(stop_in("/work/tree/sub").await, 1);
    // The folder stayed after all: hooks work there again.
    drop(closed);
    assert_eq!(stop_in("/work/tree").await, 2);

    dispatcher.shut_down_background_hooks();
    dispatcher.when_background_idle().await;
    assert_eq!(stop_in("/work/other").await, 0, "none starts once the app ends");
}

//! Behavioral tests for zero-token JS/codemode checks, AST/scope scanner, SHA-256 approval
//! binding, cron prechecks, transactional trigger admission, and Remote `?includeTriggers=1`
//! + `POST /scheduled-tasks/{taskId}/test-check` (B-21, PR #1084).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::codemode::{
    CodemodeAstScanResult, FORBIDDEN_SCHEDULED_CODEMODE_TOOLS, ScheduledCodemodeOutcome, ScheduledCodemodeRunOptions,
    ScheduledCodemodeSandboxOutput, ScheduledCodemodeSandboxPort, ScheduledCodemodeSandboxRequest,
    ScheduledCodemodeToolDef, ScheduledCodemodeToolExecutor, ScheduledCodemodeToolOutcome,
    assert_scheduled_codemode_binding, create_scheduled_codemode_binding, decode_scheduled_codemode_result,
    run_scheduled_codemode_check, scan_scheduled_codemode_ast,
};
use aiden_schedule::codemode_triggers::{
    TransactionalTriggerState, TriggerWakeAdmission, codemode_watch_interval_ms, format_codemode_wake_payload,
};
use aiden_schedule::precheck::{PrecheckGateOutcome, PrecheckRunnerPort, PrecheckStateStore, evaluate_cron_precheck};
use aiden_schedule::remote_schedules::{
    AidenRemoteScheduleQueryOptions, AidenRemoteScheduleService, PreparedScriptSelection, RemoteMcpServerItem,
    RemoteScheduleAppPort, ResolvedRemoteModel, RevisionedSettings,
};
use aiden_schedule::trigger::{
    CODEMODE_MAX_STATE_BYTES, CODEMODE_MAX_WAKE_PROMPT_CHARS, ScheduledTaskCodemodePrecheck,
    ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource, TRIGGER_MIN_GAP_MS,
    TRIGGER_PER_DAY_LIMIT, format_scheduled_task_trigger_label,
};
use aiden_schedule::types::{
    ScheduledCodemodeBinding, ScheduledRun, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskSettings,
};
use async_trait::async_trait;
use serde_json::{Value, json};

const NOW: i64 = 1_780_000_000_000;

#[test]
fn ast_scanner_extracts_dotted_tools_respects_shadowing_and_rejects_unsafe_constructs() {
    // Valid dotted tool reference with shadowed local `tools` inside helper function.
    let valid = r#"
        const res = await tools.github.list_issues({ repo: "aiden" });
        function helper(tools) { return tools.anything(); }
        return { state: { count: res.length }, wake: res.length > 0 ? { prompt: "New issues" } : false };
    "#;
    let CodemodeAstScanResult::Ok { tools, digest } = scan_scheduled_codemode_ast(valid) else {
        panic!("expected valid scan");
    };
    assert_eq!(tools, vec!["github.list_issues".to_owned()]);
    assert_eq!(digest.len(), 64);

    // Every dangerous escape hatch / dynamic dispatch / forbidden tool must be rejected.
    let rejected_cases = [
        ("eval", "return eval('1+1');"),
        ("Function", "return new Function('return 1')();"),
        ("WebAssembly", "return WebAssembly;"),
        ("process", "return process.env;"),
        ("require", "const fs = require('fs');"),
        ("globalThis", "return globalThis.tools;"),
        ("dynamic import", "const m = await import('./x.js');"),
        ("with", "with (tools) { list(); }"),
        ("computed bracket on tools", "const k = 'x'; return await tools[k]();"),
        ("optional chain on tools", "return await tools?.github?.list();"),
        ("bare tools reference", "const t = tools; return t;"),
        ("reserved prototype", "return tools.__proto__;"),
        ("reserved constructor", "return tools.constructor;"),
        ("forbidden schedule_task", "return await tools.schedule_task({ action: 'list' });"),
        ("forbidden codemode", "return await tools.codemode({ code: '1' });"),
        ("forbidden subagent", "return await tools.subagent({ prompt: 'hi' });"),
    ];
    for (label, snippet) in rejected_cases {
        let res = scan_scheduled_codemode_ast(snippet);
        assert!(!res.is_ok(), "case `{label}` must be rejected: {res:?}");
    }
    assert!(FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.contains(&"schedule_task"));
    assert!(FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.contains(&"ask_user_question"));

    // M10-1: Static string bracket calls are accepted and extracted.
    let bracket = scan_scheduled_codemode_ast(
        "const a = await tools[\"github\"][\"list\"]({}); const b = await tools['read']({}); return null;",
    );
    match bracket {
        CodemodeAstScanResult::Ok { tools, .. } => assert_eq!(tools, vec!["github.list", "read"]),
        other => panic!("expected Ok for static bracket calls, got {other:?}"),
    }

    // M10-2: Function parameter shadowing stays inside the function body and does NOT leak out.
    let leaked = scan_scheduled_codemode_ast(
        "function f(tools) { return null; } return tools.schedule_task({});",
    );
    assert!(!leaked.is_ok(), "outer tools.schedule_task must be rejected: {leaked:?}");

    // M10-3: Invalid JS syntax like `const x = ;` is rejected.
    for bad in ["const x = ;", "let a =", "if () { return null; }", "throw;"] {
        let res = scan_scheduled_codemode_ast(bad);
        assert!(!res.is_ok(), "invalid JS `{bad}` must be rejected: {res:?}");
    }
}

#[test]
fn codemode_binding_pins_sha256_and_rejects_missing_tampered_or_tool_drifted_code() {
    let code = "const x = await tools.linear.list({}); return null;";
    let binding = create_scheduled_codemode_binding(code, NOW).expect("binding created");
    assert_eq!(binding.approved_tools, vec!["linear.list".to_owned()]);
    assert_eq!(binding.approved_at, NOW);
    assert_eq!(binding.digest.len(), 64);

    // Exact match passes.
    let approved = assert_scheduled_codemode_binding(code, Some(&binding)).expect("binding valid");
    assert_eq!(approved, vec!["linear.list".to_owned()]);

    // Missing binding -> rejected.
    assert!(assert_scheduled_codemode_binding(code, None).is_err());

    // Tampered code -> rejected.
    assert!(assert_scheduled_codemode_binding("return { wake: true };", Some(&binding)).is_err());

    // Tampered digest -> rejected.
    let mut bad_digest = binding.clone();
    bad_digest.digest = "0".repeat(64);
    assert!(assert_scheduled_codemode_binding(code, Some(&bad_digest)).is_err());

    // Unapproved tool drift -> rejected.
    let mut missing_tool = binding;
    missing_tool.approved_tools.clear();
    assert!(assert_scheduled_codemode_binding(code, Some(&missing_tool)).is_err());
}

#[test]
fn return_value_decoder_enforces_strict_contract_and_size_caps() {
    assert_eq!(decode_scheduled_codemode_result(None).unwrap(), None);
    assert_eq!(decode_scheduled_codemode_result(Some(&Value::Null)).unwrap(), None);

    // Non-object -> error.
    assert!(decode_scheduled_codemode_result(Some(&json!(42))).is_err());
    // Unsupported `send` field -> error.
    assert!(decode_scheduled_codemode_result(Some(&json!({ "send": "hi" }))).is_err());
    // Non-boolean `done` -> error.
    assert!(decode_scheduled_codemode_result(Some(&json!({ "done": "yes" }))).is_err());
    // Oversized `state` (> 32 KiB) -> error.
    let big_state = "a".repeat(CODEMODE_MAX_STATE_BYTES + 64);
    assert!(decode_scheduled_codemode_result(Some(&json!({ "state": big_state }))).is_err());
    // Oversized `wake.prompt` (> 8,000 chars) -> error.
    let big_prompt = "p".repeat(CODEMODE_MAX_WAKE_PROMPT_CHARS + 10);
    assert!(decode_scheduled_codemode_result(Some(&json!({ "wake": { "prompt": big_prompt } }))).is_err());

    // M11: `wake: false` and `wake: null` MUST be rejected (wake must be a plain object).
    assert!(decode_scheduled_codemode_result(Some(&json!({ "wake": false }))).is_err());
    assert!(decode_scheduled_codemode_result(Some(&json!({ "wake": null }))).is_err());

    // Valid silent + state + done (omit `wake` key to stay silent).
    let decoded = decode_scheduled_codemode_result(Some(&json!({
        "state": { "cursor": 7 },
        "done": true
    })))
    .unwrap()
    .unwrap();
    assert!(decoded.has_state);
    assert_eq!(decoded.state, Some(json!({ "cursor": 7 })));
    assert_eq!(decoded.done, Some(true));
    assert_eq!(decoded.wake, None);

    // Valid wake object with summary.
    let woke = decode_scheduled_codemode_result(Some(&json!({
        "wake": { "prompt": "Deploy failed", "summary": "Build #42 red" }
    })))
    .unwrap()
    .unwrap();
    let wake = woke.wake.unwrap();
    assert_eq!(wake.prompt, "Deploy failed");
    assert_eq!(wake.summary.as_deref(), Some("Build #42 red"));
}

struct StubSandbox {
    response: Mutex<ScheduledCodemodeSandboxOutput>,
    seen_tools: Mutex<Vec<String>>,
}

#[async_trait]
impl ScheduledCodemodeSandboxPort for StubSandbox {
    async fn execute(
        &self,
        request: ScheduledCodemodeSandboxRequest,
        _executor: Arc<dyn ScheduledCodemodeToolExecutor>,
    ) -> Result<ScheduledCodemodeSandboxOutput, String> {
        *self.seen_tools.lock().unwrap() = request.tools.into_iter().map(|t| t.name).collect();
        Ok(self.response.lock().unwrap().clone())
    }
}

struct NoopToolExec;
#[async_trait]
impl ScheduledCodemodeToolExecutor for NoopToolExec {
    async fn execute(&self, _name: &str, _args: Value) -> Result<ScheduledCodemodeToolOutcome, String> {
        Ok(ScheduledCodemodeToolOutcome { value: json!({}), is_error: false })
    }
}

#[tokio::test]
async fn run_scheduled_codemode_check_exposes_only_approved_tools_and_flags_unavailable() {
    let code = "await tools.mail.unread({}); return { state: { n: 2 }, wake: { prompt: '2 unread' } };";
    let binding = create_scheduled_codemode_binding(code, NOW).unwrap();
    let sandbox = Arc::new(StubSandbox {
        response: Mutex::new(ScheduledCodemodeSandboxOutput {
            ok: true,
            value: Some(json!({ "state": { "n": 2 }, "wake": { "prompt": "2 unread" } })),
            logs: vec!["checked".into()],
            tool_calls: vec!["mail.unread".into()],
            error: None,
        }),
        seen_tools: Mutex::new(Vec::new()),
    });

    // Missing tool -> unavailable: true without invoking sandbox.
    let missing = run_scheduled_codemode_check(ScheduledCodemodeRunOptions {
        code: code.to_owned(),
        binding: Some(binding.clone()),
        skip_binding_check: false,
        args: None,
        state: None,
        now_ms: NOW,
        runs: 0,
        event: None,
        tools: vec![ScheduledCodemodeToolDef { name: "other.tool".into(), description: String::new() }],
        executor: Arc::new(NoopToolExec),
        sandbox: sandbox.clone(),
        timeout_ms: None,
        memory_limit_bytes: None,
        max_tool_calls: None,
    })
    .await;
    assert!(matches!(missing, ScheduledCodemodeOutcome::Err { unavailable: true, .. }));

    // With approved + extra unapproved tool: only `mail.unread` reaches sandbox.
    let ok = run_scheduled_codemode_check(ScheduledCodemodeRunOptions {
        code: code.to_owned(),
        binding: Some(binding),
        skip_binding_check: false,
        args: None,
        state: None,
        now_ms: NOW,
        runs: 0,
        event: None,
        tools: vec![
            ScheduledCodemodeToolDef { name: "mail.unread".into(), description: String::new() },
            ScheduledCodemodeToolDef { name: "secret.admin".into(), description: String::new() },
        ],
        executor: Arc::new(NoopToolExec),
        sandbox: sandbox.clone(),
        timeout_ms: None,
        memory_limit_bytes: None,
        max_tool_calls: None,
    })
    .await;
    assert!(matches!(ok, ScheduledCodemodeOutcome::Ok { woke: true, .. }));
    assert_eq!(*sandbox.seen_tools.lock().unwrap(), vec!["mail.unread".to_owned()]);
}

struct MockPrecheckRunner {
    outcome: Mutex<ScheduledCodemodeOutcome>,
    completed: Mutex<Vec<String>>,
}

#[async_trait]
impl PrecheckRunnerPort for MockPrecheckRunner {
    async fn run_precheck(
        &self,
        _task: &ScheduledTask,
        _state: Value,
        _runs: u64,
        _now_ms: i64,
    ) -> ScheduledCodemodeOutcome {
        self.outcome.lock().unwrap().clone()
    }

    async fn complete_task(&self, task_id: &str, _now_ms: i64) {
        self.completed.lock().unwrap().push(task_id.to_owned());
    }
}

#[tokio::test]
async fn cron_precheck_skips_silently_with_zero_tokens_and_defers_state_commit_on_wake() {
    let store = PrecheckStateStore::in_memory();
    let task = ScheduledTask {
        id: "cron-pre-1".into(),
        name: "Prechecked".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 * * * *".into(),
        timezone: "UTC".into(),
        prompt: Some("Handle update.".into()),
        precheck: Some(ScheduledTaskCodemodePrecheck { code: "return null;".into(), args: None }),
        ..ScheduledTask::default()
    };

    // Silent precheck commits state immediately and skips LLM.
    let silent_runner = MockPrecheckRunner {
        outcome: Mutex::new(ScheduledCodemodeOutcome::Ok {
            woke: false,
            wake_prompt: None,
            wake_summary: Some("Nothing changed".into()),
            state: Some(json!({ "seen": 1 })),
            has_state: true,
            done: true,
            logs: Vec::new(),
            tool_calls: Vec::new(),
            duration_ms: 4,
        }),
        completed: Mutex::new(Vec::new()),
    };
    let gate1 = evaluate_cron_precheck(&task, &silent_runner, &store, NOW).await;
    assert!(matches!(gate1, PrecheckGateOutcome::SkipSilent { done: true, .. }));
    assert_eq!(store.load(&task.id).state, json!({ "seen": 1 }));
    assert_eq!(store.load(&task.id).runs, 1);
    assert_eq!(*silent_runner.completed.lock().unwrap(), vec!["cron-pre-1".to_owned()]);

    // Wake precheck fences data and does NOT commit state until caller saves on LLM success.
    let wake_runner = MockPrecheckRunner {
        outcome: Mutex::new(ScheduledCodemodeOutcome::Ok {
            woke: true,
            wake_prompt: Some("Alert: CPU 98%".into()),
            wake_summary: None,
            state: Some(json!({ "seen": 2 })),
            has_state: true,
            done: false,
            logs: Vec::new(),
            tool_calls: Vec::new(),
            duration_ms: 5,
        }),
        completed: Mutex::new(Vec::new()),
    };
    let gate2 = evaluate_cron_precheck(&task, &wake_runner, &store, NOW + 60_000).await;
    match gate2 {
        PrecheckGateOutcome::Wake { event_text, next_record, done } => {
            assert!(!done);
            assert!(event_text.contains("<untrusted_data source=\"scheduled_precheck\">"));
            assert!(event_text.contains("Alert: CPU 98%"));
            // Still at seen: 1 until caller commits after LLM succeeds.
            assert_eq!(store.load(&task.id).state, json!({ "seen": 1 }));
            assert_eq!(next_record.state, json!({ "seen": 2 }));
            assert_eq!(next_record.runs, 2);
        }
        other => panic!("expected Wake, got {other:?}"),
    }
}

#[test]
fn transactional_trigger_state_enforces_5m_gap_48_per_day_and_event_dedupe() {
    let mut state = TransactionalTriggerState::default();
    assert_eq!(state.check_admission("ev-1", NOW, "2026-05-28"), TriggerWakeAdmission::Admitted);
    state.commit_delivered_wake("ev-1", NOW, "2026-05-28", Some(json!({ "v": 1 })), true, Some("c1".into()));

    // Duplicate event ID rejected even after gap.
    assert_eq!(
        state.check_admission("ev-1", NOW + TRIGGER_MIN_GAP_MS + 1, "2026-05-28"),
        TriggerWakeAdmission::DuplicateEvent
    );
    // Inside 5m gap -> rate limited.
    assert_eq!(
        state.check_admission("ev-2", NOW + TRIGGER_MIN_GAP_MS - 1, "2026-05-28"),
        TriggerWakeAdmission::RateLimitedGap
    );

    // Fill up to 48/day.
    let mut t = NOW;
    for i in 2..=TRIGGER_PER_DAY_LIMIT {
        t += TRIGGER_MIN_GAP_MS;
        let id = format!("ev-{i}");
        assert_eq!(state.check_admission(&id, t, "2026-05-28"), TriggerWakeAdmission::Admitted);
        state.commit_delivered_wake(&id, t, "2026-05-28", None, false, None);
    }
    t += TRIGGER_MIN_GAP_MS;
    assert_eq!(state.check_admission("ev-49", t, "2026-05-28"), TriggerWakeAdmission::DailyCapReached);
    // Next calendar day resets count.
    assert_eq!(state.check_admission("ev-49", t, "2026-05-29"), TriggerWakeAdmission::Admitted);

    // Sub-minute codemode watch interval helper + label.
    let trigger = ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode { code: "return null;".into(), args: None },
        every_minutes: 1,
        every_seconds: Some(30),
        agent_proposed: None,
    };
    assert_eq!(codemode_watch_interval_ms(&trigger), Some(30_000));
    assert_eq!(format_scheduled_task_trigger_label(&trigger), "Every 30s, via JS codemode check");
    let wake_payload = format_codemode_wake_payload(&ScheduledCodemodeOutcome::Ok {
        woke: true,
        wake_prompt: Some("Disk full".into()),
        wake_summary: None,
        state: None,
        has_state: false,
        done: false,
        logs: Vec::new(),
        tool_calls: Vec::new(),
        duration_ms: 1,
    });
    assert_eq!(wake_payload.as_deref(), Some("Disk full"));
}

// ── Remote `?includeTriggers=1` and `test_check` (409 in-flight / 429 cooldown / redaction) ──

struct RemoteFakeApp {
    tasks: Mutex<HashMap<String, ScheduledTask>>,
    settings: Mutex<ScheduledTaskSettings>,
    test_calls: AtomicUsize,
}

impl RemoteFakeApp {
    fn new(tasks: Vec<ScheduledTask>) -> Arc<Self> {
        let map = tasks.into_iter().map(|t| (t.id.clone(), t)).collect();
        Arc::new(Self {
            tasks: Mutex::new(map),
            settings: Mutex::new(ScheduledTaskSettings::default()),
            test_calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl RemoteScheduleAppPort for RemoteFakeApp {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.tasks.lock().unwrap().values().cloned().collect())
    }
    async fn get(&self, id: &str) -> Result<ScheduledTask, String> {
        self.tasks.lock().unwrap().get(id).cloned().ok_or_else(|| "Task not found.".to_owned())
    }
    async fn save(&self, _input: ScheduledTaskInput, _rev: Option<&str>) -> Result<ScheduledTask, String> {
        Err("unused".into())
    }
    async fn remove(&self, _id: &str, _rev: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    async fn pause(&self, id: &str, _rev: Option<&str>) -> Result<ScheduledTask, String> {
        let mut guard = self.tasks.lock().unwrap();
        let t = guard.get_mut(id).ok_or("not found")?;
        t.enabled = false;
        Ok(t.clone())
    }
    async fn resume(&self, id: &str, _rev: Option<&str>) -> Result<ScheduledTask, String> {
        let mut guard = self.tasks.lock().unwrap();
        let t = guard.get_mut(id).ok_or("not found")?;
        t.enabled = true;
        Ok(t.clone())
    }
    async fn run_now(&self, _id: &str, _run_id: &str, _rev: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    async fn runs(&self, _task_id: &str) -> Result<Vec<ScheduledRun>, String> {
        Ok(Vec::new())
    }
    fn preview(&self, _cron: &str, _tz: &str, _count: usize) -> Result<Vec<i64>, String> {
        Ok(Vec::new())
    }
    async fn scripts(&self, _ws: Option<&str>) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn prepare_script(&self, _script: &str, _ws: Option<&str>) -> Result<PreparedScriptSelection, String> {
        Err("unused".into())
    }
    fn existing_script_selection(&self, _task: &ScheduledTask) -> PreparedScriptSelection {
        PreparedScriptSelection { selection: "s1".into(), label: "s1".into() }
    }
    async fn mcp_servers(&self) -> Result<Vec<RemoteMcpServerItem>, String> {
        Ok(Vec::new())
    }
    async fn settings(&self) -> Result<RevisionedSettings, String> {
        let value = self.settings.lock().unwrap().clone();
        Ok(RevisionedSettings { revision: "rev-1".into(), value })
    }
    async fn update_settings(
        &self,
        _expected: &str,
        _patch: serde_json::Map<String, Value>,
        _keep_awake: bool,
    ) -> Result<RevisionedSettings, String> {
        self.settings().await
    }
    fn is_running(&self, _id: &str) -> bool {
        false
    }
    async fn resolve_model(
        &self,
        _provider_id: Option<&str>,
        _model: Option<&str>,
    ) -> Result<ResolvedRemoteModel, String> {
        Ok(ResolvedRemoteModel { provider_id: "p".into(), model_id: "m".into() })
    }
    fn supports_test_check(&self) -> bool {
        true
    }
    async fn test_codemode(&self, _input: AppTestCodemodeInput) -> Result<ScheduledTaskCodemodeTestResult, String> {
        self.test_calls.fetch_add(1, Ordering::SeqCst);
        Ok(ScheduledTaskCodemodeTestResult {
            ok: true,
            would_wake: true,
            wake_prompt: Some("Bearer sk-secret-token-1234567890123456".into()),
            wake_summary: Some("Found alert".into()),
            next_state: Some(json!({ "k": 1 })),
            done: Some(false),
            logs: vec!["line1".into()],
            tool_calls: vec!["github.list".into()],
            approved_tools: vec!["github.list".into()],
            digest: Some("a".repeat(64)),
            duration_ms: 12,
            error: None,
        })
    }
}

#[tokio::test]
async fn remote_include_triggers_projects_redacted_triggers_and_enforces_test_check_cooldown() {
    let clock = Arc::new(AtomicI64::new(NOW));
    let mut cm_task = ScheduledTask {
        id: "cm-1".into(),
        name: "Codemode watcher".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: String::new(),
        timezone: "UTC".into(),
        prompt: Some("Investigate.".into()),
        trigger: Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode {
                code: "return { wake: { prompt: 'sk-12345678901234567890123456' } };".into(),
                args: None,
            },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        }),
        codemode_binding: Some(ScheduledCodemodeBinding {
            digest: "a".repeat(64),
            approved_tools: vec![],
            approved_at: NOW,
        }),
        created_at: NOW,
        updated_at: NOW,
        ..ScheduledTask::default()
    };
    cm_task.expires_at = Some(NOW + 86_400_000);

    let plain_cron = ScheduledTask {
        id: "cron-1".into(),
        name: "Plain cron".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".into(),
        timezone: "UTC".into(),
        prompt: Some("Daily.".into()),
        created_at: NOW,
        updated_at: NOW,
        ..ScheduledTask::default()
    };

    let app = RemoteFakeApp::new(vec![cm_task, plain_cron]);
    let clk = Arc::clone(&clock);
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(move || clk.load(Ordering::SeqCst))), None);

    // Default (include_triggers = false): legacy clients do NOT see trigger tasks.
    let legacy = svc.list("dev-1").await.unwrap();
    assert_eq!(legacy.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["cron-1"]);
    assert_eq!(svc.get("dev-1", "cm-1").await.unwrap_err().status, 404);

    // With include_triggers = true: sees both, with trigger + label + expiresAt projected and secrets redacted.
    let opts = AidenRemoteScheduleQueryOptions { include_triggers: true };
    let all = svc.list_with_options("dev-1", opts).await.unwrap();
    assert_eq!(all.len(), 2);
    let projected = svc.get_with_options("dev-1", "cm-1", opts).await.unwrap();
    assert!(projected.expires_at.is_some());
    assert_eq!(projected.trigger_label.as_deref(), Some("Every 15 min, via JS codemode check"));
    let Some(ScheduledTaskTrigger::Watch { source: ScheduledTaskWatchSource::Codemode { code, .. }, .. }) =
        projected.trigger
    else {
        panic!("expected redacted codemode trigger");
    };
    assert!(!code.contains("sk-12345678901234567890123456"), "secret in trigger code must be redacted: {code}");

    // test-check on non-codemode task -> 400.
    assert_eq!(svc.test_check("dev-1", "cron-1").await.unwrap_err().status, 400);

    // test-check on codemode task -> 200 with redacted wakePrompt.
    let res = svc.test_check("dev-1", "cm-1").await.unwrap();
    assert!(res.ok);
    assert!(res.would_wake);
    assert!(!res.wake_prompt.as_deref().unwrap_or("").contains("sk-secret-token-1234567890123456"));

    // Immediate retry inside 5s cooldown -> 429.
    assert_eq!(svc.test_check("dev-1", "cm-1").await.unwrap_err().status, 429);

    // After 5s cooldown -> succeeds again.
    clock.store(NOW + 5_001, Ordering::SeqCst);
    assert!(svc.test_check("dev-1", "cm-1").await.unwrap().ok);
    assert_eq!(app.test_calls.load(Ordering::SeqCst), 2);
}

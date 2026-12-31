//! Behavioral tests for proactive Bots domain logic (`#1130` / B-20):
//! - Per-Bot persistent async continuation waits (`waits.json`)
//! - Tool-first routine silence (`routine_no_update`)
//! - Per-routine pre-approved read-only connector action scope (`approvedReadActions`)
//! - Direct routine creation / enabling / updating & `modelAuthoredPrompt`
//! - Ingress rules & AC-only keep-awake settings patch
//!
//! port-of: renderer/shared/bot-routine-read-scope.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::ingress::{
    bot_history_tool_taints, bot_ingress_allows_tool, bot_ingress_allows_tool_with_peer, bot_ingress_refusal,
};
use aiden_bots::proactive::{
    BOT_AWAIT_EVENT_TOOL_NAME, BOT_OPEN_WAITS_HEADER, BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX,
    BOT_ROUTINE_NO_UPDATE_TOOL_NAME, BOT_WAIT_NOTE_MAX_CHARS, BOT_WAITS_MAX_PER_BOT, BotRoutineDirectCreateInput,
    BotRoutineDirectPatchInput, BotWaitStore, BotWaitStoreOptions, CreateBotWaitInput, RoutineApprovedReadContext,
    RoutineNoUpdateTracker, is_safe_read_only_action_slug, parse_approved_reads_field,
    parse_bot_routine_approved_read_actions, render_active_bot_waits, routine_approved_read_call_allowed,
};
use aiden_bots::scheduled_routines::{
    BotRoutineExecutor, BotRoutineExecutorDeps, BotRoutineExecutorPorts, BotRoutineFiled, BotRoutineReport,
    BotRoutineRunOptions, BotRoutineSchedule, BotRoutineSendError, BotRoutineSendRequest, BotRoutineSendResult,
    BotRoutineService, BotRoutineServiceDeps, BotRoutineSession, BotRoutineSubmissionOutcome, BotRoutineUpdateInput,
    BotSessionState, ScheduleServiceCore, ScheduleServiceCoreDeps, ScheduleStore, bot_routine_prompt_of,
    parse_bot_routine_create, parse_bot_routine_update,
};
use aiden_schedule::settings::scheduled_settings_patch;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn bot_waits_store_lifecycle_ttl_limit_and_fencing() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let c = Arc::clone(&clock);
    let store = BotWaitStore::new(BotWaitStoreOptions {
        profile_dir: Arc::new(move || root.clone()),
        now: Arc::new(move || c.load(Ordering::SeqCst)),
        new_id: Arc::new(|| aiden_core::IdSource::uuid(&aiden_core::RandomIds)),
    });

    let bound = store
        .open(
            "bot:one",
            CreateBotWaitInput {
                note: "Check reply from <Alice>\nabout invoice".to_owned(),
                routine_id: Some("routine-mail".to_owned()),
                ttl_hours: Some(2.0),
            },
        )
        .unwrap();
    let unbound = store
        .open(
            "bot:one",
            CreateBotWaitInput { note: "Follow up on deploy".to_owned(), routine_id: None, ttl_hours: Some(24.0) },
        )
        .unwrap();

    // Matching waits include bound + unbound for routine-mail, only unbound for routine-other.
    assert_eq!(store.matching_for_routine("bot:one", "routine-mail").unwrap().len(), 2);
    assert_eq!(store.matching_for_routine("bot:one", "routine-other").unwrap().len(), 1);

    // Rendered waits escape XML tags and collapse newlines; bot_routine_prompt_of strips the block.
    let rendered = render_active_bot_waits(std::slice::from_ref(&bound));
    assert!(rendered.starts_with(BOT_OPEN_WAITS_HEADER));
    assert!(rendered.contains("&lt;Alice&gt; about invoice"));
    assert!(!rendered.contains("<Alice>"));
    let full = format!("{rendered}\n\nCheck inbox.\n\nIf there is nothing new to report, reply exactly [SILENT].");
    assert_eq!(bot_routine_prompt_of(&full), "Check inbox.");

    // Advance past 2h TTL: bound wait expires automatically.
    clock.fetch_add(3 * 60 * 60 * 1_000, Ordering::SeqCst);
    let active = store.list("bot:one").unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, unbound.id);

    // Close removes the wait.
    assert!(store.close("bot:one", &unbound.id).unwrap());
    assert!(!store.close("bot:one", &unbound.id).unwrap());
    assert!(store.list("bot:one").unwrap().is_empty());

    // A note's length is counted in UTF-16 units, as Electron counts and reads it back
    // (bot-waits/store.ts:55, 127): an emoji is two.
    let noted = |note: String| store.open("bot:two", CreateBotWaitInput { note, routine_id: None, ttl_hours: None });
    let longest = "\u{1F4EC}".repeat(BOT_WAIT_NOTE_MAX_CHARS / 2);
    noted(longest.clone()).unwrap();
    assert!(noted(format!("{longest}!")).is_err());
    assert_eq!(store.list("bot:two").unwrap()[0].note, longest);

    // Enforces max 10 per Bot.
    for i in 0..BOT_WAITS_MAX_PER_BOT {
        store
            .open(
                "bot:one",
                CreateBotWaitInput {
                    note: format!("wait-{i}"),
                    routine_id: Some("r-clean".to_owned()),
                    ttl_hours: Some(24.0),
                },
            )
            .unwrap();
    }
    let err = store
        .open("bot:one", CreateBotWaitInput { note: "overflow".to_owned(), routine_id: None, ttl_hours: None })
        .unwrap_err();
    assert!(err.contains("At most 10"), "{err}");

    // clear_for_routine removes only waits bound to that routine.
    store.clear_for_routine("bot:one", "r-clean").unwrap();
    assert!(store.list("bot:one").unwrap().is_empty());

    // forget_bot permanently fences late opens.
    store.forget_bot("bot:one").unwrap();
    assert!(
        store
            .open("bot:one", CreateBotWaitInput { note: "late".to_owned(), routine_id: None, ttl_hours: None })
            .is_err()
    );
}

#[test]
fn routine_read_scope_validates_slugs_and_enforces_composio_and_mcp_boundaries() {
    assert!(is_safe_read_only_action_slug("gmail_fetch_emails"));
    assert!(is_safe_read_only_action_slug("imcp:listEvents"));
    assert!(!is_safe_read_only_action_slug("gmail_send_email"));
    assert!(!is_safe_read_only_action_slug("composio_manage_connections"));
    assert!(!is_safe_read_only_action_slug("get_password"));
    assert!(!is_safe_read_only_action_slug("read_secret_token"));

    // Preserves camelCase boundaries while lowercasing UPPER_SNAKE and deduping case-insensitively.
    let parsed = parse_bot_routine_approved_read_actions(Some(&json!([
        "GMAIL_FETCH_EMAILS",
        "gmail_fetch_emails",
        "imcp:listEvents"
    ])))
    .unwrap()
    .unwrap();
    assert_eq!(parsed, vec!["gmail_fetch_emails", "imcp:listEvents"]);

    // Rejects more than 20 entries.
    let too_many: Vec<String> =
        (0..=BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX).map(|i| format!("svc_get_item_{i}")).collect();
    assert!(parse_bot_routine_approved_read_actions(Some(&json!(too_many))).is_err());

    // Composio multi-execute: allows exact envelope when every tool_slug is approved & read-only.
    let approved = vec!["gmail_fetch_emails".to_owned(), "imcp:listEvents".to_owned()];
    let composio_ctx = RoutineApprovedReadContext { is_composio_service: true, ..Default::default() };
    let good_args = json!({
        "action": "call",
        "tool": "COMPOSIO_MULTI_EXECUTE_TOOL",
        "arguments": { "tools": [{ "tool_slug": "GMAIL_FETCH_EMAILS", "arguments": {} }] }
    });
    assert!(routine_approved_read_call_allowed(Some(&approved), Some(&good_args), &composio_ctx));

    // Rejects extra top-level keys or unapproved tool_slugs in Composio multi-execute.
    let extra_key = json!({
        "action": "call",
        "tool": "COMPOSIO_MULTI_EXECUTE_TOOL",
        "arguments": { "tools": [{ "tool_slug": "gmail_fetch_emails" }] },
        "extra": true
    });
    assert!(!routine_approved_read_call_allowed(Some(&approved), Some(&extra_key), &composio_ctx));
    let mixed = json!({
        "action": "call",
        "tool": "COMPOSIO_MULTI_EXECUTE_TOOL",
        "arguments": { "tools": [{ "tool_slug": "gmail_fetch_emails" }, { "tool_slug": "gmail_send_email" }] }
    });
    assert!(!routine_approved_read_call_allowed(Some(&approved), Some(&mixed), &composio_ctx));

    // Non-Composio MCP tool: requires verified server_id + remote_name, non-destructive, never trusts args.
    let mcp_ok = RoutineApprovedReadContext {
        is_composio_service: false,
        server_id: Some("imcp"),
        remote_name: Some("listEvents"),
        destructive: false,
    };
    assert!(routine_approved_read_call_allowed(Some(&approved), Some(&json!({})), &mcp_ok));
    let mcp_destructive = RoutineApprovedReadContext { destructive: true, ..mcp_ok };
    assert!(!routine_approved_read_call_allowed(Some(&approved), Some(&json!({})), &mcp_destructive));
    let mcp_wrong_server = RoutineApprovedReadContext { server_id: Some("other"), ..mcp_ok };
    assert!(!routine_approved_read_call_allowed(Some(&approved), Some(&json!({})), &mcp_wrong_server));
}

/// A routine service over a schedule kept in memory; nothing it fires runs.
fn memory_routines() -> (ScheduleStore, BotRoutineService) {
    let store = ScheduleStore::memory(None);
    let scheduler = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
        store: store.clone(),
        claim_routine_execution: None,
        run: Arc::new(|_, _, _, _| Err("unused".to_owned())),
        now: None,
    });
    let service = BotRoutineService::new(BotRoutineServiceDeps {
        store: store.clone(),
        scheduler,
        bot_exists: Arc::new(|_| true),
        is_paused: None,
        default_timezone: Arc::new(|| "UTC".to_owned()),
        notify_changed: None,
        routine_deleted: None,
        routine_resumed: None,
        now: None,
    });
    (store, service)
}

#[test]
fn direct_routine_activation_tracks_model_authored_prompt_and_read_scope() {
    let (store, service) = memory_routines();

    let created = service
        .create_direct(
            "bot:alpha",
            BotRoutineDirectCreateInput {
                name: "Morning brief".to_owned(),
                prompt: "Check inbox".to_owned(),
                schedule: BotRoutineSchedule::Daily { time: "08:30".to_owned() },
            },
        )
        .unwrap();
    assert!(created.enabled);
    assert!(store.get(&created.id).unwrap().model_authored_prompt);

    // Person grants approved read actions.
    let grant = BotRoutineUpdateInput {
        bot_id: "bot:alpha".to_owned(),
        id: created.id.clone(),
        expected_updated_at: created.updated_at,
        name: None,
        schedule: None,
        prompt: None,
        timezone: None,
        enabled: None,
    };
    let with_reads = service.update_with_reads(grant, Some(vec!["gmail_fetch_emails".to_owned()])).unwrap();
    assert_eq!(with_reads.approved_read_actions, Some(vec!["gmail_fetch_emails".to_owned()]));
    assert_eq!(service.approved_read_actions("bot:alpha", &created.id), Some(vec!["gmail_fetch_emails".to_owned()]));

    // Bot rewriting the prompt via update_direct clears approved_read_actions and re-marks model_authored_prompt.
    let rewritten = service
        .update_direct(
            "bot:alpha",
            &created.id,
            BotRoutineDirectPatchInput { prompt: Some("Check calendar instead".to_owned()), ..Default::default() },
        )
        .unwrap();
    assert_eq!(rewritten.approved_read_actions, None);
    assert!(store.get(&created.id).unwrap().model_authored_prompt);

    // Person editing the prompt clears model_authored_prompt.
    let person_edited = service
        .update(BotRoutineUpdateInput {
            bot_id: "bot:alpha".to_owned(),
            id: created.id.clone(),
            expected_updated_at: rewritten.updated_at,
            name: None,
            schedule: None,
            prompt: Some("Person-reviewed prompt".to_owned()),
            timezone: None,
            enabled: None,
        })
        .unwrap();
    assert!(!store.get(&person_edited.id).unwrap().model_authored_prompt);

    // Pause then re-enable directly.
    let paused = service.pause("bot:alpha", &created.id).unwrap();
    assert!(!paused.enabled);
    let enabled = service.enable("bot:alpha", &created.id, None).unwrap();
    assert!(enabled.enabled);
}

#[test]
fn routine_no_update_collapses_executor_turn_to_silent_and_clears_on_failure() {
    let store = ScheduleStore::memory(None);
    let scheduler = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
        store: store.clone(),
        claim_routine_execution: None,
        run: Arc::new(|_, _, _, _| Err("unused".to_owned())),
        now: None,
    });
    let service = BotRoutineService::new(BotRoutineServiceDeps {
        store: store.clone(),
        scheduler,
        bot_exists: Arc::new(|_| true),
        is_paused: None,
        default_timezone: Arc::new(|| "UTC".to_owned()),
        notify_changed: None,
        routine_deleted: None,
        routine_resumed: None,
        now: None,
    });
    let routine = service
        .create_direct(
            "bot:quiet",
            BotRoutineDirectCreateInput {
                name: "Quiet check".to_owned(),
                prompt: "Check status".to_owned(),
                schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            },
        )
        .unwrap();
    let task = store.get(&routine.id).unwrap();

    struct StubPorts {
        tracker: RoutineNoUpdateTracker,
        fail: bool,
        marked_silent: std::sync::Mutex<Vec<String>>,
        sent_texts: std::sync::Mutex<Vec<String>>,
    }
    impl BotRoutineExecutorPorts for StubPorts {
        fn state(&self, _: BotRoutineSession<'_>) -> Result<BotSessionState, String> {
            Ok(BotSessionState::Idle)
        }
        fn submission_for_request(
            &self,
            _: BotRoutineSession<'_>,
            _request_id: &str,
        ) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn filed_request(&self, _: &str, _: &str) -> Result<BotRoutineFiled, String> {
            Ok(BotRoutineFiled::Nowhere)
        }
        fn send(
            &self,
            bot_id: &str,
            req: BotRoutineSendRequest,
            _: &BotAbortSignal,
        ) -> Result<BotRoutineSendResult, BotRoutineSendError> {
            self.sent_texts.lock().unwrap().push(req.text);
            self.tracker.mark(bot_id, &req.request_id);
            Ok(BotRoutineSendResult { submission_id: "sub-1".to_owned(), deduped: false })
        }
        fn await_reply(
            &self,
            _: BotRoutineSession<'_>,
            _submission_id: &str,
            _signal: &BotAbortSignal,
        ) -> Result<BotRoutineSubmissionOutcome, String> {
            if self.fail {
                Ok(BotRoutineSubmissionOutcome::Failed { error: "boom".to_owned(), reason: None, detail: None })
            } else {
                Ok(BotRoutineSubmissionOutcome::Completed { text: "Nothing new to report!".to_owned() })
            }
        }
        fn append_routine_report(&self, _: &str, _: BotRoutineReport) -> Result<(), String> {
            Ok(())
        }
        fn mark_silent(&self, _: BotRoutineSession<'_>, submission_id: &str) -> Result<(), String> {
            self.marked_silent.lock().unwrap().push(submission_id.to_owned());
            Ok(())
        }
        fn open_waits(&self, _bot_id: &str, _routine_id: &str) -> Result<String, String> {
            Ok(format!("{BOT_OPEN_WAITS_HEADER}\n<open_waits>\n- id=\"w1\": wait note\n</open_waits>"))
        }
        fn consume_no_update(&self, at: BotRoutineSession<'_>, request_id: &str) -> bool {
            self.tracker.consume(at.bot_id, request_id)
        }
    }

    let tracker = RoutineNoUpdateTracker::new();
    let ports = Arc::new(StubPorts {
        tracker: tracker.clone(),
        fail: false,
        marked_silent: Default::default(),
        sent_texts: Default::default(),
    });
    let ports_dyn: Arc<dyn BotRoutineExecutorPorts> = ports.clone();
    let executor = BotRoutineExecutor::new(BotRoutineExecutorDeps {
        store: store.clone(),
        ports: Arc::new(move || Ok(Arc::clone(&ports_dyn))),
        deliver: None,
        after_run: None,
        hook_dispatch: None,
        analytics: None,
        broadcast: None,
        now: None,
    });
    let run = executor
        .run(&task, BotRoutineRunOptions { run_id: None, trigger: None, signal: BotAbortSignal::new() })
        .unwrap();
    assert_eq!(run.result, "silent");
    assert!(run.output.is_empty());
    assert_eq!(ports.marked_silent.lock().unwrap().as_slice(), ["sub-1"]);
    assert!(ports.sent_texts.lock().unwrap()[0].contains("<open_waits>"));

    // Non-completed run consumes and clears the tracker flag so retries aren't poisoned.
    let fail_ports = Arc::new(StubPorts {
        tracker: tracker.clone(),
        fail: true,
        marked_silent: Default::default(),
        sent_texts: Default::default(),
    });
    let fail_dyn: Arc<dyn BotRoutineExecutorPorts> = fail_ports.clone();
    let fail_exec = BotRoutineExecutor::new(BotRoutineExecutorDeps {
        store,
        ports: Arc::new(move || Ok(Arc::clone(&fail_dyn))),
        deliver: None,
        after_run: None,
        hook_dispatch: None,
        analytics: None,
        broadcast: None,
        now: None,
    });
    let failed = fail_exec
        .run(
            &task,
            BotRoutineRunOptions { run_id: Some("routine:x:1".into()), trigger: None, signal: BotAbortSignal::new() },
        )
        .unwrap();
    assert_eq!(failed.result, "error");
    assert!(!tracker.consume("bot:quiet", "routine:x:1"));
}

#[test]
fn ingress_and_keep_awake_settings_enforce_b20_rules() {
    assert!(bot_ingress_allows_tool(BOT_ROUTINE_NO_UPDATE_TOOL_NAME, &[Some("routine:r1:100")]));
    assert!(!bot_ingress_allows_tool(BOT_ROUTINE_NO_UPDATE_TOOL_NAME, &[Some("desk-1")]));
    assert!(!bot_ingress_allows_tool(BOT_ROUTINE_NO_UPDATE_TOOL_NAME, &[Some("routine:chatdone:1")]));
    assert!(bot_ingress_refusal(BOT_ROUTINE_NO_UPDATE_TOOL_NAME, &[Some("desk-1")]).contains("only a routine run"));

    assert!(bot_ingress_allows_tool(BOT_AWAIT_EVENT_TOOL_NAME, &[Some("desk-1")]));
    assert!(bot_ingress_allows_tool(BOT_AWAIT_EVENT_TOOL_NAME, &[Some("routine:r1:100")]));
    assert!(!bot_ingress_allows_tool(BOT_AWAIT_EVENT_TOOL_NAME, &[Some("peer:x")]));
    assert!(!bot_ingress_allows_tool_with_peer(BOT_AWAIT_EVENT_TOOL_NAME, &[Some("desk-1")], true));
    assert!(!bot_ingress_allows_tool(BOT_AWAIT_EVENT_TOOL_NAME, &[Some("intro:bot:one")]));
    assert!(!bot_history_tool_taints(BOT_ROUTINE_NO_UPDATE_TOOL_NAME));
    assert!(!bot_history_tool_taints(BOT_AWAIT_EVENT_TOOL_NAME));

    let on_map = json!({ "keepAwakeForBotRoutines": true }).as_object().unwrap().clone();
    let on_patch = scheduled_settings_patch(&on_map, |tz| Ok(tz.to_owned())).unwrap();
    assert_eq!(on_patch.keep_awake_for_bot_routines, Some(Some(true)));

    let off_map = json!({ "keepAwakeForBotRoutines": false }).as_object().unwrap().clone();
    let off_patch = scheduled_settings_patch(&off_map, |tz| Ok(tz.to_owned())).unwrap();
    assert_eq!(off_patch.keep_awake_for_bot_routines, Some(None));
}

/// ts: isSafeReadOnlyActionSlug accepts read-only slugs and rejects mutating, camelCase, and sensitive slugs
/// rust-only: approved reads go through the editor's request, create and update, and unsafe slugs are
/// refused (v0.74 scheduled-bot-routines.test.ts:2391)
#[test]
fn person_configured_approved_read_actions_round_trip_through_parse_and_service() {
    let new_routine = |name: &str, prompt: &str, reads: &[&str]| {
        json!({
            "botId": "bot-chef",
            "name": name,
            "schedule": { "kind": "daily", "time": "08:00" },
            "prompt": prompt,
            "approvedReadActions": reads,
        })
    };
    let input = new_routine("Inbox brief", "Summarize unread mail.", &["gmail_fetch_emails", "calendar_list_events"]);
    let create = parse_bot_routine_create(&input).unwrap();
    let reads = parse_approved_reads_field(&input).unwrap();
    let expected = Some(vec!["gmail_fetch_emails".to_owned(), "calendar_list_events".to_owned()]);
    assert_eq!(reads, expected);
    let refused = parse_approved_reads_field(&new_routine("Unsafe", "Send mail.", &["gmail_send_email"]));
    assert!(refused.is_err_and(|error| error.contains("read-only")));

    let (_, service) = memory_routines();
    let created = service.create_with_reads(create, reads).unwrap();
    assert_eq!(created.approved_read_actions, expected);

    let change = json!({
        "botId": "bot-chef",
        "id": created.id,
        "expectedUpdatedAt": created.updated_at,
        "approvedReadActions": [],
    });
    let update = parse_bot_routine_update(&change).unwrap();
    let updated = service.update_with_reads(update, parse_approved_reads_field(&change).unwrap()).unwrap();
    assert_eq!(updated.approved_read_actions, None);
}

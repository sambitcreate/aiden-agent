use std::path::Path;

use aiden_schedule::types::{ScheduledRunResult, ScheduledTask};
use tokio_util::sync::CancellationToken;

use super::state::{CODEMODE_STATE_FILE, SavedCheck};
use super::watches::Next;
use super::*;
use crate::serve_startup::CliScheduler;

const NOW: i64 = 1_780_000_000_000;

#[test]
fn validate_cli_task_value_accepts_valid_cron_run_at_codemode_and_precheck_and_rejects_bad_inputs() {
    let cron_ok = validate_cli_task_value(&json!({ "name": "Daily", "cron": "0 9 * * *", "timezone": "UTC" }), NOW);
    assert_eq!(cron_ok["valid"], json!(true));

    let run_at_ok = validate_cli_task_value(&json!({ "name": "Once", "runAt": NOW + 60_000 }), NOW);
    assert_eq!(run_at_ok["valid"], json!(true));

    let run_at_past = validate_cli_task_value(&json!({ "name": "Past", "runAt": NOW - 1 }), NOW);
    assert_eq!(run_at_past["valid"], json!(false));

    let webhook_err = validate_cli_task_value(
        &json!({ "name": "Hook", "mode": "llm", "trigger": { "kind": "webhook", "gapMinutes": 5 } }),
        NOW,
    );
    assert_eq!(webhook_err["valid"], json!(false));
    assert_eq!(webhook_err["error"], json!(DESKTOP_ONLY_TRIGGER_ERROR));

    let fast_no_exp = validate_cli_task_value(
        &json!({
            "name": "Fast",
            "mode": "llm",
            "trigger": {
                "kind": "watch",
                "source": { "type": "codemode", "code": "return null;" },
                "everyMinutes": 1,
                "everySeconds": 30
            }
        }),
        NOW,
    );
    assert_eq!(fast_no_exp["valid"], json!(false));

    let fast_ok = validate_cli_task_value(
        &json!({
            "name": "Fast",
            "mode": "llm",
            "expiresAt": NOW + 3_600_000,
            "trigger": {
                "kind": "watch",
                "source": { "type": "codemode", "code": "const x = await tools.github.list({}); return null;" },
                "everyMinutes": 1,
                "everySeconds": 30
            }
        }),
        NOW,
    );
    assert_eq!(fast_ok["valid"], json!(true));
    assert_eq!(fast_ok["approvedTools"], json!(["github.list"]));
    assert_eq!(fast_ok["digest"].as_str().map(str::len), Some(64));

    // M10: invalid JS syntax fails validation.
    let bad_js = validate_cli_task_value(
        &json!({
            "name": "Bad JS",
            "mode": "llm",
            "cron": "0 * * * *",
            "timezone": "UTC",
            "precheck": { "code": "const x = ;" }
        }),
        NOW,
    );
    assert_eq!(bad_js["valid"], json!(false));

    let pre_ok = validate_cli_task_value(
        &json!({
            "name": "Precheck",
            "mode": "llm",
            "cron": "0 * * * *",
            "timezone": "UTC",
            "precheck": { "code": "return null;" }
        }),
        NOW,
    );
    assert_eq!(pre_ok["valid"], json!(true));
    assert!(pre_ok["digest"].is_string());
}

/// A server whose one workspace has Full access.
fn server(dir: &Path) -> Arc<CliScheduler> {
    let project = dir.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let project = project.canonicalize().expect("canonical");
    let workspaces = json!([{ "id": "ws", "name": "Project", "folderPath": project, "access": "full" }]);
    std::fs::write(dir.join("workspaces.json"), workspaces.to_string()).expect("write workspaces");
    CliScheduler::open(dir.to_path_buf())
}

/// A saved watch that runs `code`. It names no model, so a run it starts can't succeed.
async fn watch(server: &CliScheduler, code: &str) -> ScheduledTask {
    let input = json!({
        "name": "Watch", "mode": "llm", "cron": "", "timezone": "UTC", "workspaceId": "ws",
        "prompt": "Look into it.", "permission": "read-only",
        "trigger": { "kind": "watch", "source": { "type": "codemode", "code": code }, "everyMinutes": 15 }
    });
    let mut input: ScheduledTaskInput = serde_json::from_value(input).expect("input");
    prepare_cli_save_input(&mut input).expect("prepare");
    server.store.save(&input).await.expect("save")
}

fn state_file(dir: &Path) -> Value {
    let text = std::fs::read_to_string(dir.join(CODEMODE_STATE_FILE)).expect("state file");
    serde_json::from_str(&text).expect("state JSON")
}

#[tokio::test]
async fn a_quiet_watch_saves_its_state_and_turns_off_once_it_is_done() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    let code = "const seen = (state?.seen ?? 0) + runs + 1; return { state: { seen }, done: seen >= 3 };";
    let task = watch(&server, code).await;
    let cancel = CancellationToken::new();
    let mut failures = 0;
    let first = server.watches.tick(&task.id, &mut failures, &cancel).await.expect("first check");
    assert_eq!(first, Next::Again);
    assert_eq!(state_file(dir.path())["entries"][&task.id]["state"], json!({ "seen": 1 }));
    assert!(server.store.get(&task.id).await.expect("task").enabled);
    let second = server.watches.tick(&task.id, &mut failures, &cancel).await.expect("second check");
    assert_eq!(second, Next::Stop);
    let finished = server.store.get(&task.id).await.expect("task");
    assert!(!finished.enabled && finished.completed_at.is_some());
    assert_eq!(state_file(dir.path())["entries"][&task.id]["runs"], json!(2));
    assert!(server.store.runs(&task.id, 10).await.is_empty(), "a quiet check is not a run");
}

/// `WATCH_FAILURES_TO_PAUSE`.
#[tokio::test]
async fn a_watch_that_fails_three_times_in_a_row_is_paused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    let task = watch(&server, "throw new Error('the page moved');").await;
    let cancel = CancellationToken::new();
    let mut failures = 0;
    for expected in [Next::Again, Next::Again, Next::Stop] {
        assert_eq!(server.watches.tick(&task.id, &mut failures, &cancel).await.expect("check"), expected);
    }
    assert!(!server.store.get(&task.id).await.expect("task").enabled);
    let runs = server.store.runs(&task.id, 10).await;
    assert_eq!(runs.len(), 3);
    assert!(runs.iter().all(|run| {
        run.result == ScheduledRunResult::Error && run.error.as_deref().is_some_and(|error| error.contains("moved"))
    }));
}

/// A wake whose run fails is given back, and what the check returned is not kept: it finds the
/// same change again next time.
#[tokio::test]
async fn a_wake_that_reaches_no_model_is_refunded_and_forgets_its_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    server.service.start().await.expect("start");
    let task = watch(&server, "return { state: { told: true }, wake: { prompt: 'It changed.' } };").await;
    let mut failures = 0;
    let next = server.watches.tick(&task.id, &mut failures, &CancellationToken::new()).await.expect("check");
    assert_eq!(next, Next::Again);
    let runs = server.store.runs(&task.id, 10).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].result, ScheduledRunResult::Error);
    let record = &state_file(dir.path())["entries"][&task.id];
    for key in ["state", "lastWakeAt", "runsToday"] {
        assert!(record.get(key).is_none(), "{key}: {record}");
    }
}

#[tokio::test]
async fn no_watch_runs_while_scheduling_is_off_or_after_the_server_stops() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    let task = watch(&server, "return null;").await;
    server.watches.sync().await;
    assert!(server.watches.running().await.is_empty(), "scheduling has not started");
    server.service.start().await.expect("start");
    server.watches.sync().await;
    assert_eq!(server.watches.running().await, std::slice::from_ref(&task.id));
    server.service.set_global_enabled(false).await.expect("off");
    server.watches.sync().await;
    assert!(server.watches.running().await.is_empty());
    server.service.set_global_enabled(true).await.expect("on");
    server.watches.sync().await;
    server.service.pause(&task.id, Default::default()).await.expect("pause");
    server.watches.sync().await;
    assert!(server.watches.running().await.is_empty());
}

/// `createCliCodemodeWakeLimiter`: five minutes apart, 48 a day, and a refund undoes only its own wake.
#[test]
fn wakes_are_limited_and_survive_a_restart() {
    const GAP: i64 = 5 * 60_000;
    let dir = tempfile::tempdir().expect("tempdir");
    let state = CliCodemodeState::open(dir.path());
    let first = state.reserve_wake("t", NOW).expect("reserve").expect("admitted");
    assert_eq!(state.reserve_wake("t", NOW + GAP - 1).expect("reserve"), None);
    state.refund_wake("t", first.clone()).expect("refund");
    state.reserve_wake("t", NOW + 1).expect("reserve").expect("a refunded wake doesn't count");
    state.refund_wake("t", first).expect("refund");
    let state = CliCodemodeState::open(dir.path());
    assert_eq!(state.reserve_wake("t", NOW + 2).expect("reserve"), None, "kept across a restart");

    let day = aiden_schedule::notification_gate::local_day_key(NOW, &system_timezone());
    let full =
        json!({ "version": 1, "entries": { "t": { "runs": 9, "updatedAt": 1, "dayKey": day, "runsToday": 48 } } });
    std::fs::write(dir.path().join(CODEMODE_STATE_FILE), full.to_string()).expect("write");
    assert_eq!(state.reserve_wake("t", NOW).expect("reserve"), None);
    assert!(state.reserve_wake("t", NOW + 48 * 3_600_000).expect("reserve").is_some(), "another day");
}

#[test]
fn check_state_reads_the_old_file_and_never_replaces_one_it_cannot_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(CODEMODE_STATE_FILE);
    std::fs::write(&path, r#"{"old":{"state":{"n":1},"runs":4,"updatedAt":5,"extra":true}}"#).expect("write");
    let state = CliCodemodeState::open(dir.path());
    assert_eq!(state.saved("old"), SavedCheck { state: Some(json!({ "n": 1 })), runs: 4 });
    state.commit("old", None, NOW).expect("commit");
    let kept = json!({ "state": { "n": 1 }, "runs": 5, "updatedAt": NOW, "extra": true });
    assert_eq!(state_file(dir.path()), json!({ "version": 1, "entries": { "old": kept } }));
    state.remove("old").expect("remove");
    assert_eq!(state_file(dir.path()), json!({ "version": 1, "entries": {} }));

    for unreadable in ["{ not json", r#"{"version":1,"entries":[]}"#] {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(CODEMODE_STATE_FILE);
        std::fs::write(&path, unreadable).expect("write");
        let state = CliCodemodeState::open(dir.path());
        assert_eq!(state.saved("old"), SavedCheck::default());
        assert!(state.commit("old", Some(&json!(1)), NOW).is_err(), "{unreadable}");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), unreadable);
    }

    let newer = r#"{"version":2,"entries":{"t":{"runs":1}},"more":[]}"#;
    std::fs::write(&path, newer).expect("write");
    let state = CliCodemodeState::open(dir.path());
    state.commit("t", Some(&json!(1)), NOW).expect("written beside it");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), newer);
}

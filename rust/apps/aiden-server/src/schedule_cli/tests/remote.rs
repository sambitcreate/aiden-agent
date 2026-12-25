//! What a paired phone may do with this server's scheduled tasks and settings.

use aiden_core::EnvSnapshot;
use aiden_remote_host::operations::ProfileOperations;
use aiden_remote_host::ports::SchedulesPort;
use aiden_schedule::settings::scheduled_settings_value;

use super::*;
use crate::serve_startup::{CliWorkspaceRuntime, build_cli_remote_schedule_port};

fn phone(dir: &Path, server: &Arc<CliScheduler>) -> Arc<dyn SchedulesPort> {
    let operations =
        ProfileOperations::server(dir, Arc::new(SystemClock::new()), Arc::new(aiden_remote_crypto::OsRandom));
    build_cli_remote_schedule_port(
        Arc::clone(server),
        Arc::new(CliWorkspaceRuntime::offline(dir.to_path_buf())),
        dir.to_path_buf(),
        EnvSnapshot::default(),
        Arc::new(|| SystemClock::new().now_ms()),
        Arc::new(|| {}),
        &operations.open_or_refuse(),
    )
}

fn read(value: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).expect("JSON")
}

async fn revision(phone: &Arc<dyn SchedulesPort>, id: &str) -> String {
    let task = read(&phone.get("phone", id).await.expect("read"));
    task["revision"].as_str().expect("revision").to_owned()
}

/// `aiden-remote-schedules.ts` answers `accepted` before the run ends, and a run holds nothing up.
#[tokio::test]
async fn run_now_from_a_phone_is_answered_at_once_and_can_be_paused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    // A model that takes the request and never answers.
    let model = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}/v1", model.local_addr().expect("address"));
    let models = json!({ "providers": { "slow": {
        "api": "openai-completions", "baseUrl": base, "apiKey": "test-only",
        "models": [{ "id": "test", "name": "Test", "input": ["text"], "contextWindow": 32000, "maxTokens": 4096 }]
    } } });
    std::fs::write(dir.path().join("models.json"), models.to_string()).expect("write models");
    let input = json!({
        "name": "Slow", "mode": "llm", "cron": "0 9 * * *", "timezone": "UTC", "workspaceId": "ws",
        "prompt": "Take your time.", "permission": "read-only", "providerId": "slow", "model": "test"
    });
    let input = serde_json::from_value(input).expect("input");
    let task = server.save(input, false).await.expect("save");
    let phone = phone(dir.path(), &server);
    let first = revision(&phone, &task.id).await;
    let limit = Duration::from_secs(20);

    let started =
        tokio::time::timeout(limit, phone.action("phone", &task.id, "run", &first, "phone-run-key-0000000001", None));
    started.await.expect("answered while the run goes on").expect("accepted");
    let (_request, _) = tokio::time::timeout(limit, model.accept()).await.expect("the run starts").expect("accept");
    assert!(server.service.try_is_running(&task.id));

    let now = revision(&phone, &task.id).await;
    let paused =
        tokio::time::timeout(limit, phone.action("phone", &task.id, "pause", &now, "phone-pause-key-00000001", None));
    paused.await.expect("not held up by the run").expect("paused");
    assert!(!server.store.get(&task.id).await.expect("task").enabled);
    assert!(!server.service.try_is_running(&task.id));
}

/// An edit is saved over the task it was made from, or not at all.
#[tokio::test]
async fn an_edit_carries_the_revision_it_was_made_from() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    let task = watch(&server, "return null;").await;
    let edit = || {
        let task = ScheduledTask { name: "Renamed".to_owned(), enabled: false, ..task.clone() };
        serde_json::from_value::<ScheduledTaskInput>(serde_json::to_value(task).expect("JSON")).expect("input")
    };
    let changed = server.store.set_enabled(&task.id, false).await.expect("change");
    let refused = server.save_input(edit(), false, Some(task.updated_at)).await.expect_err("an old revision");
    assert!(refused.contains("changed"), "{refused}");
    assert_eq!(server.store.get(&task.id).await.expect("task").name, "Watch");
    server.save_input(edit(), false, Some(changed.updated_at)).await.expect("the current one");
}

/// The keys `packages/cli/src/remote.ts` and the desktop app keep these settings under.
#[tokio::test]
async fn schedule_settings_are_read_and_saved_under_mains_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = server(dir.path());
    let quiet = json!({ "enabled": true, "start": "22:00", "end": "07:00" });
    let written = json!({
        "scheduledTasksEnabled": true, "scheduledDefaultMode": "script", "scheduledDefaultPermission": "full",
        "scheduledDefaultMcpEnabled": true, "scheduledDefaultNotify": false, "scheduledDefaultTimezone": "Asia/Tokyo",
        "scheduledQuietHours": quiet, "scheduledDailyNotificationLimit": 5, "chatCheckBacks": false,
        "keepAwakeForBotRoutines": true, "memoryEnabled": true, "unknown": { "kept": 1 }
    });
    let path = dir.path().join("aiden.json");
    std::fs::write(&path, written.to_string()).expect("write");
    let phone = phone(dir.path(), &server);
    let seen = read(&phone.settings().await.expect("settings"));
    let expected = json!({
        "enabled": true, "defaultMode": "script", "defaultPermission": "full", "defaultMcpEnabled": true,
        "defaultNotify": false, "defaultTimezone": "Asia/Tokyo", "quietHours": quiet, "dailyNotificationLimit": 5
    });
    for (key, value) in expected.as_object().expect("object") {
        assert_eq!(&seen[key], value, "{key}: {seen}");
    }

    let revision = seen["revision"].as_str().expect("revision");
    let change = json!({
        "confirmedForeground": true, "defaultTimezone": "Europe/Paris", "dailyNotificationLimit": 7,
        "quietHours": { "enabled": false, "start": "21:00", "end": "06:30" }
    });
    let asked = aiden_json::parse(&change.to_string()).expect("JSON");
    let saved = read(&phone.update_settings(revision, &asked).await.expect("saved"));
    assert_eq!(saved["defaultTimezone"], json!("Europe/Paris"), "{saved}");
    let mut expected = written;
    expected["scheduledDefaultTimezone"] = change["defaultTimezone"].clone();
    expected["scheduledDailyNotificationLimit"] = change["dailyNotificationLimit"].clone();
    expected["scheduledQuietHours"] = change["quietHours"].clone();
    let stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("JSON");
    assert_eq!(stored, expected, "only what changed is written");
    assert!(phone.update_settings(revision, &asked).await.is_err(), "the revision moved on");

    let odd = json!({ "scheduledDefaultTimezone": "Mars/Base" });
    assert_eq!(scheduled_settings_value(|key| odd.get(key).cloned()).default_timezone, system_timezone());
}

//! rust-only e2e: a trigger's persisted limits survive an app restart.
//!
//! The watch's run and gap live in `<userData>/scheduled-task-triggers.json`
//! (`main/services/scheduled-task-triggers-store.ts`). This drives the real desktop scheduler:
//! a script watch runs once; relaunched inside the five-minute gap, a new change is held instead
//! of run (the gap came from the file, not memory); relaunched after the gap with the held change
//! still saved, `start()` replays it once. No network, no Keychain: the script is local and the
//! provider is the harness's fake.

use aiden_e2e::{AppHarness, Options};

use crate::scheduled_storage_mcp::{recorded_runs, run_field};

/// A script watch whose checks report a new line each time (its private state counts runs).
fn seed_watch_script(app: &AppHarness) {
    let scripts = app.workspace_dir().join(".aiden").join("scripts");
    std::fs::create_dir_all(&scripts).expect("create scripts folder");
    let script = scripts.join("change-check.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nn=$(cat \"$AIDEN_CHECK_STATE\" 2>/dev/null || echo 0)\nn=$((n+1))\necho \"$n\" > \"$AIDEN_CHECK_STATE\"\necho \"build $n\"\n",
    )
    .expect("write the check script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("make it runnable");
    }
}

fn schedule_call(arguments: serde_json::Value) -> aiden_e2e::ScriptedCall {
    let arguments = aiden_json::parse(&arguments.to_string()).expect("JSON arguments");
    aiden_e2e::ScriptedCall {
        name: "schedule_task".to_owned(),
        arguments: arguments.as_object().cloned().expect("an object"),
    }
}

fn stored_task_id(app: &AppHarness, name: &str) -> Option<String> {
    let value = aiden_e2e::read_optional_json(&app.paths().user_data.join("schedules.json"))?;
    value
        .as_array()?
        .iter()
        .find(|task| task.get("name").and_then(aiden_json::Value::as_str) == Some(name))
        .and_then(|task| task.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
}

/// The trigger book for one task, from the profile file the scheduler reads.
fn book_for(user_data: &std::path::Path, task_id: &str) -> aiden_json::Value {
    aiden_e2e::read_optional_json(&user_data.join("scheduled-task-triggers.json"))
        .and_then(|value| value.get("tasks").and_then(|tasks| tasks.get(task_id)).cloned())
        .unwrap_or_default()
}

/// Sets `path` inside a JSON object, creating nested objects.
fn set_path(target: &mut aiden_json::Value, path: &[&str], value: aiden_json::Value) {
    let Some(object) = target.as_object_mut() else { return };
    if path.len() == 1 {
        object.insert(path[0], value);
        return;
    }
    if !object.contains_key(path[0]) {
        object.insert(path[0], aiden_json::Value::Object(aiden_json::Object::default()));
    }
    if let Some(next) = object.get_mut(path[0]) {
        set_path(next, &path[1..], value);
    }
}

fn write_book(user_data: &std::path::Path, task_id: &str, book: aiden_json::Value) {
    let path = user_data.join("scheduled-task-triggers.json");
    let mut document =
        aiden_e2e::read_optional_json(&path).unwrap_or_else(|| aiden_json::json!({ "version": 1, "tasks": {} }));
    if let Some(object) = document.as_object_mut() {
        if !object.contains_key("tasks") {
            object.insert("tasks", aiden_json::Value::Object(aiden_json::Object::default()));
        }
        if let Some(tasks) = object.get_mut("tasks").and_then(aiden_json::Value::as_object_mut) {
            tasks.insert(task_id, book);
        }
    }
    std::fs::write(&path, aiden_json::to_string_pretty(&document)).expect("write the trigger book");
}

fn number(value: &aiden_json::Value, key: &str) -> Option<i64> {
    value.get(key).and_then(aiden_json::Value::as_f64).map(|value| value as i64)
}

#[test]
fn a_watch_gap_and_held_change_survive_an_app_restart() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Trigger book E2E"));
    app.finish_lm_studio_onboarding();
    seed_watch_script(&app);
    let prompt = "Watch the build for me.";
    app.provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![schedule_call(serde_json::json!({
                "action": "create",
                "name": "Build watch",
                "prompt": "Tell me what the check saw.",
                "permission": "full",
                "post_in_chat": false,
                "trigger": { "kind": "watch", "source": { "type": "script", "script": "change-check.sh" }, "everyMinutes": 5 }
            }))],
            final_text: "Watching the build.".to_owned(),
        })
        .expect("enqueue the watch scenario");
    app.send(prompt);
    app.wait_until("the watch's card", |a| a.button("Deny").is_some());
    app.click_button("Allow once");
    app.wait_for_reply("Watching the build.");
    app.wait_until("the saved watch", |a| stored_task_id(a, "Build watch").is_some());
    let task_id = stored_task_id(&app, "Build watch").expect("the saved task");

    // Its first check reports "build 1" and runs once; the gap starts here in the book.
    app.wait_until("the watch's first run", |a| !recorded_runs(a, &task_id).is_empty());
    assert_eq!(recorded_runs(&app, &task_id).len(), 1, "the first check runs once");
    let book = book_for(&app.paths().user_data, &task_id);
    let last_run_at = number(&book, "lastRunAt").expect("the run is stamped in the trigger book");
    let day_count = book.get("day").and_then(|day| day.get("count")).and_then(aiden_json::Value::as_f64);
    assert_eq!(day_count, Some(1.0), "the run counts toward the day");

    // Relaunch inside the gap with the next check due: the new change is held, not run.
    let user_data = app.paths().user_data.clone();
    let task_for_edit = task_id.clone();
    let book_for_check = user_data.clone();
    app = app.relaunch_with(move |profile| {
        let mut book = book_for(&profile.paths.user_data, &task_for_edit);
        set_path(&mut book, &["watch", "nextCheckAt"], aiden_json::json!(0));
        write_book(&profile.paths.user_data, &task_for_edit, book);
    });
    let task_for_wait = task_id.clone();
    app.wait_until("the held change in the book", move |_| {
        book_for(&book_for_check, &task_for_wait).get("held").is_some_and(|held| !held.is_null())
    });
    let held = book_for(&user_data, &task_id);
    let payload =
        held.get("held").and_then(|held| held.get("payload")).and_then(aiden_json::Value::as_str).unwrap_or_default();
    assert!(payload.contains("build 2"), "the new check's change is held: {payload}");
    assert_eq!(recorded_runs(&app, &task_id).len(), 1, "a change inside the persisted gap doesn't run");
    assert_eq!(number(&held, "lastRunAt"), Some(last_run_at), "the gap still starts at the first run");

    // Relaunch once the gap is over (the app was closed long enough): the held change runs once.
    let task_for_edit = task_id.clone();
    let past = last_run_at - 10 * 60_000;
    app = app.relaunch_with(move |profile| {
        let mut book = book_for(&profile.paths.user_data, &task_for_edit);
        set_path(&mut book, &["lastRunAt"], aiden_json::json!(past));
        // The next regular check is far away, so only the replayed held change runs.
        set_path(&mut book, &["watch", "nextCheckAt"], aiden_json::json!(past + 3_600_000));
        write_book(&profile.paths.user_data, &task_for_edit, book);
    });
    app.wait_until("the held change's replay", |a| recorded_runs(a, &task_id).len() >= 2);
    let runs = recorded_runs(&app, &task_id);
    assert_eq!(runs.len(), 2, "the held change ran once at the next start");
    assert!(run_field(&runs[1], "id").unwrap_or_default().starts_with("event:"), "the replay is an event run");
    let book = book_for(&app.paths().user_data, &task_id);
    assert!(book.get("held").is_none_or(aiden_json::Value::is_null), "the held change is cleared");
    let count = book.get("day").and_then(|day| day.get("count")).and_then(aiden_json::Value::as_f64);
    assert_eq!(count, Some(2.0), "the replayed run counts toward the day");
}

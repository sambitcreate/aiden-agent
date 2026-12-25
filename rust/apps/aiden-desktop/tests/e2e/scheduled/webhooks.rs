//! rust-only e2e: a scheduled task's private link runs it when Aiden On The Go is called.
//!
//! A task created with `schedule_task` and a webhook trigger gets a private link on this computer's
//! Aiden On The Go address (`POST /hooks/tasks/<token>`) when a person presses Create link in the
//! task's details, and none while Aiden On The Go is off (`scheduled-task-triggers-main.ts`,
//! `rotateTaskTriggerLink`). Calls that
//! do not match the link's filter are logged and ignored; a matching call runs the task through the
//! real scheduler and fake model, carrying only the chosen fields; rotating the link stops the old
//! one at once; the link survives a restart and answers nothing while scheduled tasks are off.
//! Everything is pressed and read in the window. Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`,
//! curl `-k`); never the network or the real Keychain.

use std::process::{Command, Stdio};

use aiden_e2e::{AppHarness, Options};

fn schedule_call(arguments: serde_json::Value) -> aiden_e2e::ScriptedCall {
    let arguments = aiden_json::parse(&arguments.to_string()).expect("JSON arguments");
    aiden_e2e::ScriptedCall {
        name: "schedule_task".to_owned(),
        arguments: arguments.as_object().cloned().expect("an object"),
    }
}

fn stored_task_id(app: &AppHarness, name: &str) -> Option<String> {
    crate::scheduled_storage_mcp::stored_tasks(&app.paths().user_data)
        .iter()
        .find(|task| task.get("name").and_then(aiden_json::Value::as_str) == Some(name))
        .and_then(|task| task.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
}

/// One HTTP POST with curl; returns the status code.
fn post(url: &str, content_type: &str, body: &str) -> u16 {
    post_with(url, content_type, body.as_bytes(), &[])
}

/// [`post`] with more headers; the body goes through stdin, so it may be large.
fn post_with(url: &str, content_type: &str, body: &[u8], headers: &[&str]) -> u16 {
    use std::io::Write;
    let content_type = format!("content-type: {content_type}");
    let mut command = Command::new("curl");
    // The link names this computer (`<name>.local`); the listener answers on loopback only here.
    let (_, port_and_path) = url.trim_start_matches("https://").split_once(':').expect("the link's port");
    let url = format!("https://127.0.0.1:{port_and_path}");
    command.args(["-s", "-k", "-o", "/dev/null", "-w", "%{http_code}", "--max-time", "15", "-H", &content_type]);
    for header in headers {
        command.args(["-H", header]);
    }
    let mut curl = command
        .args(["--data-binary", "@-", &url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("curl runs");
    let mut stdin = curl.stdin.take().expect("curl's stdin");
    stdin.write_all(body).expect("send curl the body");
    drop(stdin);
    let output = curl.wait_with_output().expect("curl ends");
    String::from_utf8_lossy(&output.stdout).trim().parse().expect("numeric HTTP status")
}

/// Opens the Scheduled view and the task's details, where its link panel is.
fn open_task_details(app: &mut AppHarness, task_id: &str) {
    app.click_button("Scheduled");
    app.click_key(&format!("sched-select-{task_id}"));
    app.wait_until("the task's link panel", |a| a.role("region", "Task link").is_some());
}

/// The link the panel shows after Create or Rotate.
fn shown_link(app: &AppHarness) -> Option<String> {
    app.h
        .elements()
        .iter()
        .filter(|element| !element.inert)
        .filter_map(|element| element.text.clone())
        .find(|text| text.starts_with("https://") && text.contains("/hooks/tasks/"))
}

/// What the panel's Recent calls say happened, newest first.
fn recent_calls(app: &AppHarness) -> Vec<String> {
    const OUTCOMES: [&str; 4] = ["Ran the task", "Didn't match, ignored", "Not valid JSON, refused", "Waiting to run"];
    app.h
        .elements()
        .iter()
        .filter(|element| !element.inert)
        .filter_map(|element| element.text.clone())
        .filter(|text| OUTCOMES.contains(&text.as_str()))
        .collect()
}

#[test]
fn a_link_task_runs_from_its_private_loopback_link_filters_calls_and_rotates() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Link webhook E2E").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    let prompt = "Review new pull requests.";
    app.provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![schedule_call(serde_json::json!({
                "action": "create",
                "name": "New PRs",
                "prompt": "Review the new pull request.",
                "post_in_chat": false,
                "trigger": {
                    "kind": "webhook",
                    "gapMinutes": 10,
                    "filters": [{ "path": "action", "equals": "opened" }],
                    "includeFields": ["pull_request.title"]
                }
            }))],
            final_text: "Watching for new pull requests.".to_owned(),
        })
        .expect("enqueue the link task scenario");
    app.send(prompt);
    app.wait_until("the link task's card", |a| a.button("Deny").is_some());
    app.click_button("Allow once");
    app.wait_for_reply("Watching for new pull requests.");
    app.wait_until("the saved link task", |a| stored_task_id(a, "New PRs").is_some());
    let task_id = stored_task_id(&app, "New PRs").expect("the saved link task");

    // A new link task has no link until a person makes one in its details.
    open_task_details(&mut app, &task_id);
    assert!(app.has_text("Make a private link that runs this task when something calls it."));
    assert_eq!(shown_link(&app), None);
    // Nothing can call this computer until Aiden On The Go runs, so no link is made.
    app.click_button("Create link");
    app.wait_until("why there is no link", |a| {
        a.has_text("Turn on Aiden On The Go in Settings to give this task a link.")
    });
    assert_eq!(shown_link(&app), None);
    let mut port = 0;
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        port = state.services.remote.set_enabled(runtime, true).expect("Aiden On The Go starts").status.lan_port;
    });
    app.click_button("Create link");
    app.wait_until("the new link", |a| shown_link(a).is_some());
    assert!(app.has_text("Copy it now: Aiden won't show it again. Rotate to get a new one."));
    assert!(app.button("Copy link").is_some() && app.button("Rotate link").is_some());
    assert!(app.button("Copy signing secret").is_none(), "an unsigned link has no signing secret");
    let first = shown_link(&app).expect("the new link");
    assert!(first.contains(&format!(":{port}/api/aiden/v1/hooks/tasks/")), "the address phones use: {first}");
    let token = first.rsplit('/').next().expect("the link's token").to_owned();

    // A call that doesn't match the filter is accepted (202) and logged but runs nothing.
    assert_eq!(post(&first, "application/json", r#"{"action":"closed","pull_request":{"title":"Not this one"}}"#), 202);
    app.wait_until("the ignored call in Recent calls", |a| recent_calls(a) == ["Didn't match, ignored"]);
    assert!(crate::scheduled_storage_mcp::recorded_runs(&app, &task_id).is_empty(), "a filtered call runs nothing");

    // Calls the listener refuses: the wrong type, and more than 256 KB without a promised length.
    assert_eq!(post(&first, "text/html", "<p>hi</p>"), 415);
    let large = vec![b' '; 300 * 1024];
    assert_eq!(post_with(&first, "application/json", &large, &["transfer-encoding: chunked"]), 413);

    // A matching call runs the task once with only the chosen field; the rest is dropped.
    assert_eq!(
        post(
            &first,
            "application/json",
            r#"{"action":"opened","pull_request":{"title":"Fix login","body":"PRIVATE-BODY"},"extra":"DROPPED"}"#
        ),
        202
    );
    app.wait_until("the link task's run", |a| {
        crate::scheduled_storage_mcp::recorded_runs(a, &task_id)
            .iter()
            .any(|run| crate::scheduled_storage_mcp::run_field(run, "result") == Some("success"))
    });
    let requests = app.provider.requests();
    assert!(
        requests.iter().any(|request| aiden_json::to_string(&request.body).contains("Fix login")),
        "the chosen field reached the model"
    );
    assert!(
        !requests.iter().any(|request| {
            let body = aiden_json::to_string(&request.body);
            body.contains("PRIVATE-BODY") || body.contains("DROPPED")
        }),
        "fields outside the link's chosen fields never reach the model"
    );
    // The list is told at most every 2 seconds on the app's clock.
    app.clock.advance(2_000);
    app.wait_until("the run in Recent calls, newest first", |a| {
        recent_calls(a).first().is_some_and(|newest| newest == "Ran the task")
            && recent_calls(a).last().is_some_and(|oldest| oldest == "Didn't match, ignored")
    });

    // Rotating the link stops the old one at once.
    app.click_button("Rotate link");
    app.wait_until("another link", |a| shown_link(a).is_some_and(|link| link != first));
    let second = shown_link(&app).expect("the rotated link");
    assert_eq!(
        post(&first, "application/json", r#"{"action":"opened","pull_request":{"title":"Old link"}}"#),
        404,
        "the old link stops at once"
    );
    assert_eq!(post(&second, "application/json", r#"{"action":"closed"}"#), 202, "the new link works");

    // A link is shown once: choosing the task again only says it has one.
    app.click_key(&format!("sched-select-{task_id}"));
    app.wait_until("the link to be put away", |a| shown_link(a).is_none());
    assert!(app.has_text("Calls run this task. The link stays private to you."));

    // Neither link is kept in the profile, only the new one's hash.
    let second_token = second.rsplit('/').next().expect("the link's token").to_owned();
    for name in [
        "scheduled-task-triggers.json",
        "schedules.json",
        "schedules.json.last-good",
        "schedule-runs-v1.sqlite",
        "schedule-runs-v1.sqlite-wal",
    ] {
        let saved = std::fs::read(app.paths().user_data.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
        let saved = String::from_utf8_lossy(&saved);
        assert!(!saved.contains(&token) && !saved.contains(&second_token), "{name} keeps no link");
    }

    // The link still works after a restart, and not while scheduled tasks are off.
    let mut app = app.relaunch();
    app.wait_until("Aiden On The Go again", |a| a.state().services.remote.listener_base().is_some());
    assert_eq!(post(&second, "application/json", r#"{"action":"closed"}"#), 202, "the link survives a restart");
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ScheduledTasks);
    app.click_role("switch", "Enable scheduled tasks");
    app.wait_until("the link to stop answering", |_| {
        post(&second, "application/json", r#"{"action":"closed"}"#) == 404
    });
}

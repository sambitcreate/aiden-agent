//! rust-only e2e: a task's JavaScript decides when the running desktop app asks a model.
//! A pre-check before each run, a watch on its own timer, and a push event from a connected MCP
//! server (`main/services/schedule-execution.ts`, `scheduled-task-triggers.ts`). Every task is
//! proposed in a chat with `schedule_task` and allowed on its card.
//!
//! port-of: main/services/scheduled-task-application-service.test.ts

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_feature_scheduled::editor::{CodemodeTarget, CodemodeTest};
use aiden_schedule::trigger::ScheduledTaskCodemodePrecheck;
use aiden_schedule::types::ScheduledTaskPermission;
use serde_json::{Value, json};

use crate::scheduled_storage_mcp::{recorded_runs, run_field, stored_tasks};

#[path = "bot_routines.rs"]
mod bot_routines;
#[path = "screens.rs"]
mod screens;

fn call(name: &str, arguments: &Value) -> ScriptedCall {
    let arguments = aiden_json::parse(&arguments.to_string()).expect("JSON arguments");
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().cloned().expect("an object") }
}

/// Sends `prompt` to a model that makes one call and then says it is done.
fn ask(app: &mut AppHarness, prompt: &str, tool: &str, arguments: &Value) -> aiden_e2e::ToolScenarioHandle {
    let (prompt, reply) = (prompt.to_owned(), format!("Done: {prompt}"));
    let scenario = ToolScenario { prompt: prompt.clone(), calls: vec![call(tool, arguments)], final_text: reply };
    let handle = app.provider.enqueue_tool_scenario(scenario).expect("enqueue the call");
    app.send(&prompt);
    handle
}

fn stored(app: &AppHarness, name: &str) -> Option<Value> {
    let tasks = stored_tasks(&app.paths().user_data);
    let task = tasks.iter().find(|task| task.get("name").and_then(aiden_json::Value::as_str) == Some(name))?;
    serde_json::from_str(&aiden_json::to_string(task)).ok()
}

/// Proposes a task in the chat, reads its card and allows it; returns the task's id.
fn propose(app: &mut AppHarness, name: &str, extra: &Value, shown: &str) -> String {
    let mut arguments = json!({ "action": "create", "name": name, "permission": "full", "post_in_chat": false });
    arguments.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let prompt = format!("Please set up {name}.");
    ask(app, &prompt, "schedule_task", &arguments);
    app.wait_until("the task's card", |a| a.button("Deny").is_some());
    assert!(app.has_text_containing(shown), "the card shows the code it will run");
    app.click_button("Allow once");
    app.wait_for_reply(&format!("Done: {prompt}"));
    app.wait_until("the saved task", |a| stored(a, name).is_some());
    stored(app, name).unwrap()["id"].as_str().unwrap().to_owned()
}

fn asked(app: &AppHarness, needle: &str) -> usize {
    app.provider.requests().iter().filter(|r| aiden_json::to_string(&r.body).contains(needle)).count()
}

#[test]
fn a_pre_check_decides_whether_a_run_asks_the_model() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Pre-check E2E"));
    app.finish_lm_studio_onboarding();
    let signal = app.workspace_dir().join("signal.txt");
    std::fs::write(&signal, "all quiet").unwrap();
    let code = "const read = JSON.stringify(await tools.read_file({ path: 'signal.txt' })); \
        return read.includes('ALERT') ? { state: { told: true }, wake: { prompt: 'signal.txt says ALERT' } } : { state: { told: false } };";
    let extra = json!({ "cron": "0 9 * * *", "prompt": "Explain the signal.", "precheck": { "code": code } });
    let id = propose(&mut app, "Signal report", &extra, "signal.txt");

    let run = id.clone();
    app.h.update(|s, _| {
        s.scheduled_run_now(run.clone());
        assert_eq!(s.scheduled_view_state().busy_task_id.as_ref(), Some(&run), "the task is busy until its run ends");
        s.scheduled_pause_task(run.clone());
        assert!(s.scheduled_view_state().tasks[0].enabled, "nothing else changes a task meanwhile");
    });
    app.wait_until("how the run ended", |a| a.has_text("Signal report finished with no output."));
    assert_eq!(app.state().scheduled_view_state().busy_task_id, None);
    assert_eq!(recorded_runs(&app, &id).len(), 1);
    assert_eq!(run_field(&recorded_runs(&app, &id)[0], "result"), Some("silent"));
    assert_eq!(asked(&app, "Pre-check output"), 0, "a quiet pre-check asks no model");
    app.wait_until("the list to show the quiet run", |a| {
        let tasks = &a.h.state().scheduled_view_state().tasks;
        tasks.iter().any(|task| task.id == id && task.last_result.is_some())
    });

    std::fs::write(&signal, "ALERT").unwrap();
    let run = id.clone();
    app.h.update(|s, _| s.scheduled_run_now(run.clone()));
    app.wait_until("the woken run", |a| {
        recorded_runs(a, &id).iter().any(|run| run_field(run, "result") == Some("success"))
    });
    app.wait_until("how it ended", |a| a.has_text("Signal report finished."));
    assert!(asked(&app, "signal.txt says ALERT") > 0, "the model is told what the pre-check found");
}

/// The run its model turn already started goes on when what the check returned can't be saved
/// (`commitPrecheckAfterAdmission` in `main/services/schedule-execution.ts`).
#[test]
fn a_pre_check_whose_state_cannot_be_saved_still_gets_its_answer() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Pre-check state E2E"));
    app.finish_lm_studio_onboarding();
    let code = "return { state: { told: true }, wake: { prompt: 'The signal is on' } };";
    let extra = json!({ "cron": "0 9 * * *", "prompt": "Explain the signal.", "precheck": { "code": code } });
    let id = propose(&mut app, "Signal report", &extra, "The signal is on");
    std::fs::write(app.paths().user_data.join("scheduled-task-precheck-state"), "not a folder").unwrap();
    let run = id.clone();
    app.h.update(|s, _| s.scheduled_run_now(run.clone()));
    app.wait_until("the run", |a| recorded_runs(a, &id).iter().any(|run| run_field(run, "result").is_some()));
    let run = recorded_runs(&app, &id).remove(0);
    assert_eq!(run_field(&run, "result"), Some("success"), "{run:?}");
}

#[test]
fn a_javascript_watch_starts_its_task_and_then_turns_it_off() {
    let mut app = AppHarness::launch(Options::default().with_workspace("JS watch E2E"));
    app.finish_lm_studio_onboarding();
    let build = app.workspace_dir().join("build.txt");
    std::fs::write(&build, "ok").unwrap();
    let code = "const build = JSON.stringify(await tools.read_file({ path: 'build.txt' })); \
        return build.includes('BROKEN') ? { done: true, wake: { prompt: 'build.txt says BROKEN' } } : { state: { checks: runs + 1 } };";
    let trigger = json!({ "kind": "watch", "source": { "type": "codemode", "code": code }, "everyMinutes": 1 });
    let id =
        propose(&mut app, "Build watch", &json!({ "prompt": "Explain the build.", "trigger": trigger }), "build.txt");
    let book = app.paths().user_data.join("scheduled-task-triggers.json");
    let checked = |id: &str| {
        let book = aiden_e2e::read_optional_json(&book)?;
        book.get("tasks")?.get(id)?.get("codemodeState")?.get("checks").and_then(aiden_json::Value::as_f64)
    };
    app.clock.advance(61_000);
    app.wait_until("a quiet check", |_| checked(&id).is_some());
    assert!(recorded_runs(&app, &id).is_empty(), "a quiet check starts no run");

    std::fs::write(&build, "BROKEN").unwrap();
    app.clock.advance(61_000);
    app.wait_until("the woken run", |a| !recorded_runs(a, &id).is_empty());
    assert_eq!(run_field(&recorded_runs(&app, &id)[0], "result"), Some("success"));
    assert!(asked(&app, "build.txt says BROKEN") > 0);
    app.wait_until("the finished watch", |a| stored(a, "Build watch").is_some_and(|task| task["enabled"] == false));
    assert!(stored(&app, "Build watch").unwrap()["completedAt"].is_number());
}

/// A task waits for a connected server's change: the agent finds the event, the task subscribes on
/// the connection a chat opened, and the server's next change starts one run.
#[test]
fn a_push_event_from_a_connected_mcp_server_starts_its_task() {
    let mut app = AppHarness::launch(Options::default().with_workspace("MCP push E2E"));
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_fixture_server(&app, &["--push"]);
    let echo = |app: &mut AppHarness, prompt: &str| {
        ask(app, prompt, "fixture__echo", &json!({ "text": "hello" }));
        app.wait_for_reply(&format!("Done: {prompt}"));
    };
    echo(&mut app, "Open the fixture's connection.");
    let listed = ask(&mut app, "What can it push?", "list_mcp_events", &json!({}));
    app.wait_until("the listing", |_| listed.state().completed);
    let found = listed.state().results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(found.contains("fixture://notes/today") && found.contains("notifications/resources/updated"), "{found}");

    let code = "return { state: { last: input.event?.kind ?? null }, wake: { prompt: 'the note changed' } };";
    let trigger = json!({
        "kind": "mcp_event", "serverId": "mcp-fixture", "event": "notifications/resources/updated",
        "resourceUri": "fixture://notes/today", "code": code
    });
    let extra = json!({ "prompt": "Read today's note.", "trigger": trigger, "clear_workspace": true });
    let id = propose(&mut app, "Note watch", &extra, "the note changed");
    let mut tries = 0;
    while recorded_runs(&app, &id).is_empty() {
        // The subscription is made a moment after the save; the fixture's note changes with every call.
        tries += 1;
        assert!(tries < 10, "no change of the note started the task");
        echo(&mut app, &format!("Change the note ({tries})."));
    }
    app.wait_until("the event's run", |a| run_field(&recorded_runs(a, &id)[0], "result").is_some());
    let run = recorded_runs(&app, &id).remove(0);
    assert_eq!(run_field(&run, "result"), Some("success"), "{run:?}");
    assert!(asked(&app, "the note changed") > 0);
}

/// Presses **Test check** on a pre-check that runs `code` in `workspace`, or with `connectors`.
fn test_check(
    app: &mut AppHarness,
    code: &str,
    workspace: Option<&str>,
    connectors: &[&str],
    permission: ScheduledTaskPermission,
) -> CodemodeTest {
    let (code, workspace) = (code.to_owned(), workspace.map(str::to_owned));
    let connectors: Vec<String> = connectors.iter().map(|id| (*id).to_owned()).collect();
    app.h.update(move |s, _| {
        s.scheduled_open_new();
        let editor = s.scheduled_view_state_mut().editor.as_mut().expect("the editor");
        editor.draft.workspace_id = workspace;
        editor.draft.mcp_server_ids = (!connectors.is_empty()).then_some(connectors);
        editor.draft.permission = Some(permission);
        editor.precheck_code = rune::TextEdit::new(&code);
        editor.draft.precheck = Some(Some(ScheduledTaskCodemodePrecheck { code, args: None }));
        aiden_feature_scheduled::editor::run_codemode_test(s, CodemodeTarget::Precheck);
    });
    let test =
        |a: &AppHarness| a.state().scheduled_view_state().editor.as_ref().expect("the editor").precheck_test.clone();
    app.wait_until("the dry run", |a| test(a).running.is_none());
    test(app)
}

fn workspace_id(app: &AppHarness) -> String {
    let local = app.state().services.stores.local.load().expect("local settings");
    let workspace = local.get("workspaces").and_then(aiden_json::Value::as_array).expect("workspaces")[0].clone();
    workspace.get("id").and_then(aiden_json::Value::as_str).expect("its id").to_owned()
}

/// **Test check** in the editor is a dry run with the task's own tools (`schedule:testCodemode`).
#[test]
fn test_check_reads_the_workspace_and_saves_nothing() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Test check E2E"));
    app.finish_lm_studio_onboarding();
    std::fs::write(app.workspace_dir().join("signal.txt"), "ALERT").unwrap();
    let workspace = workspace_id(&app);
    let code =
        "const r = await tools.read_file({ path: 'signal.txt' }); return { wake: { prompt: r.content[0].text } };";
    let tested = test_check(&mut app, code, Some(&workspace), &[], ScheduledTaskPermission::ReadOnly).result;
    let tested = tested.expect("the dry run");
    assert!(tested.ok && tested.would_wake, "{tested:?}");
    assert!(tested.wake_prompt.unwrap_or_default().contains("ALERT"));
    assert!(!app.paths().user_data.join("scheduled-task-triggers.json").exists());
}

/// ts: testCodemode enforces workspace readiness, filters approval/forbidden tools, and dispatches via default executor
///
/// `FORBIDDEN_SCHEDULED_CODEMODE_TOOLS`, `APPROVAL_TOOL_NAMES`: nobody attends a check, so not even
/// a Full one is offered a tool that asks first.
#[test]
fn test_check_never_offers_a_tool_that_writes_or_runs_commands() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Test check tools E2E"));
    app.finish_lm_studio_onboarding();
    let workspace = workspace_id(&app);
    let (missing, forbidden) = ("unavailable", "not allowed");
    for (tool, call, answer) in [
        ("write_file", "{ path: 'made.txt', content: 'x' }", missing),
        ("edit_file", "{ path: 'made.txt', edits: [] }", missing),
        ("run_command", "{ command: 'touch made.txt' }", missing),
        ("subagent", "{ task: 'touch made.txt' }", forbidden),
        ("schedule_task", "{ action: 'list' }", forbidden),
    ] {
        let code = format!("await tools.{tool}({call}); return null;");
        let test = test_check(&mut app, &code, Some(&workspace), &[], ScheduledTaskPermission::Full);
        let result = test.result.unwrap_or_else(|| panic!("{tool}: {:?}", test.error));
        assert!(!result.ok && !result.would_wake, "{tool}: {result:?}");
        assert!(result.error.as_deref().unwrap_or_default().contains(answer), "{tool}: {result:?}");
        assert!(result.tool_calls.is_empty(), "{tool}: {result:?}");
    }
    assert!(!app.workspace_dir().join("made.txt").exists());
}

/// A check that calls no tools needs neither its project nor its connectors; one that does says
/// which of them is missing (`assembleScheduledCodemodeTools`).
#[test]
fn test_check_asks_only_for_what_its_script_uses() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Test check needs E2E"));
    app.finish_lm_studio_onboarding();
    let workspace = workspace_id(&app);
    let folder = app.workspace_dir();
    std::fs::rename(folder, folder.with_file_name("moved-away")).unwrap();
    let (none, reads) = ("return { state: { seen: 1 } };", "await tools.read_file({ path: 'a.txt' }); return null;");
    let (read_only, full) = (ScheduledTaskPermission::ReadOnly, ScheduledTaskPermission::Full);
    for (project, connectors, permission) in
        [(Some(&*workspace), &[][..], read_only), (None, &["gone"][..], full), (None, &["gone"][..], read_only)]
    {
        let test = test_check(&mut app, none, project, connectors, permission);
        assert!(test.result.as_ref().is_some_and(|result| result.ok), "{:?} {:?}", test.result, test.error);
    }

    let missing = test_check(&mut app, reads, Some(&workspace), &[], read_only).error.expect("a refusal");
    assert!(missing.contains("folder is missing"), "{missing}");
    let gone = test_check(&mut app, reads, None, &["gone"], full).error.expect("a refusal");
    assert!(gone.contains("no longer exists"), "{gone}");
    // A Read-only task gets no connector, and its script hears so.
    let test = test_check(&mut app, "await tools.gone_ping({}); return null;", None, &["gone"], read_only);
    let heard = test.result.unwrap_or_else(|| panic!("{:?}", test.error)).error.unwrap_or_default();
    assert!(heard.contains("unavailable"), "{heard}");
}

/// The computer slept through a task's time (its clock moved, its timers did not): once it is back
/// online the missed time runs, once (`schedule-service-core.ts` `resume`, `ScheduleResumeWake`).
#[test]
fn a_time_missed_in_sleep_runs_once_after_the_computer_wakes() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let (id, next) = crate::scheduled_storage_mcp::save_scheduled_task(&mut app, "Overnight", "Say good morning.");
    app.clock.set_now_ms(next + 60_000);
    app.wait_until("the caught-up run", |a| {
        recorded_runs(a, &id).iter().any(|run| run_field(run, "result") == Some("success"))
    });
    assert_eq!(recorded_runs(&app, &id).len(), 1);
}

/// rust-only: what a failed script printed goes into its chat, to the model and to phones, and
/// `curl -v` prints the header it sent. Main puts it there as it is (schedule-chat-delivery.ts:307-311,
/// .orch/ELECTRON-DEFECTS.md).
#[test]
fn a_failed_scripts_credentials_reach_no_chat() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Failing script E2E"));
    app.finish_lm_studio_onboarding();
    let scripts = app.workspace_dir().join(".aiden").join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let script = "#!/bin/sh\necho \"+ curl -H 'Authorization: Bearer zq7Wm-invented-41xK' https://api.example.test\" >&2\necho 'curl: (22) error: 401' >&2\nexit 22\n";
    std::fs::write(scripts.join("fetch.sh"), script).unwrap();
    for (name, in_chat) in [("Fetch here", true), ("Fetch apart", false)] {
        let extra = json!({ "cron": "0 9 * * *", "mode": "script", "script": "fetch.sh", "post_in_chat": in_chat });
        let id = propose(&mut app, name, &extra, "fetch.sh");
        app.h.update(|s, _| s.scheduled_run_now(id.clone()));
        app.wait_until("the failed run", |a| {
            recorded_runs(a, &id).iter().any(|run| run_field(run, "result") == Some("error"))
        });
        let run = recorded_runs(&app, &id).remove(0);
        let error = run_field(&run, "error").unwrap_or_default().to_owned();
        assert!(error.contains("Bearer [redacted]") && error.contains("curl: (22) error: 401"), "{error}");
        let chat_id = run_field(&run, "chatId").expect("the run's chat").to_owned();
        let saved = |a: &AppHarness| {
            let chat = a.state().services.chats.get(&chat_id).ok().flatten().unwrap_or_default();
            aiden_json::to_string(&aiden_json::Value::Object(chat))
        };
        // The notice's summary is what a phone shows.
        app.wait_until("the message about it", |a| saved(a).contains("Bearer [redacted]"));
        assert!(!saved(&app).contains("zq7Wm"), "{}", saved(&app));
    }
    app.send("What went wrong?");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    assert!(asked(&app, "Bearer [redacted]") > 0 && asked(&app, "zq7Wm") == 0, "the model reads the masked text");
    let user_data = app.paths().user_data.clone();
    let schedules = std::fs::read_to_string(user_data.join("schedules.json")).unwrap();
    assert!(!schedules.contains("zq7Wm"), "{schedules}");
}

//! port-of: tests/e2e/chats-that-run-chats.spec.ts

use std::time::Duration;

use aiden_chat_orchestration::child_chats::completion_delivery::CHILD_COMPLETION_GROUP_MS;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{STARTED_CHATS_CHIP_KEY, STARTED_CHATS_POPOVER_KEY};
use aiden_json::{Object, Value};

use crate::approval_auto::{NEWS, PageServer, fetch, offer_web_fetch};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn has_text_plain(app: &AppHarness, needle: &str) -> bool {
    app.all("text").into_iter().any(|n| {
        n.name().is_some_and(|raw| {
            let cleaned: String =
                raw.chars().filter(|c| !matches!(c, '\u{2066}' | '\u{2067}' | '\u{2068}' | '\u{2069}')).collect();
            cleaned.contains(needle)
        })
    })
}

fn elements_with_text(app: &AppHarness, needle: &str) -> bool {
    app.has_text_containing(needle) || has_text_plain(app, needle)
}

fn started_chat_notice_count(app: &AppHarness) -> usize {
    app.all("note").into_iter().filter(|e| e.name().is_some_and(|l| l.starts_with("Started chat:"))).count()
}

/// ts: a chat starts two chats: one finishes and wakes it, one waits for you, and Stop all ends it
#[test]
fn a_chat_starts_two_chats_one_finishes_and_wakes_it_one_waits_for_you_and_stop_all_ends_it() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();

    // Ask mode: starting chats and a started chat's file write both come to the person.
    app.h.update(|s, _| {
        let mut patch = aiden_json::Object::new();
        patch.insert("approvalMode", Value::from("ask"));
        s.services.stores.patch_settings(patch).expect("patch settings");
        s.reload_settings();
        s.sync();
    });
    app.pump();

    let tests_task = "E2E started chat: check that the tests pass.";
    let docs_task = "E2E started chat: write the release notes file.";
    let tests_handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: tests_task.to_owned(),
            calls: vec![],
            final_text: "All 12 tests pass.".to_owned(),
        })
        .expect("enqueue tests scenario");
    let docs_handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: docs_task.to_owned(),
            calls: vec![ScriptedCall {
                name: "write_file".to_owned(),
                arguments: object(aiden_json::json!({ "path": "release-notes.md", "content": "Release notes\n" })),
            }],
            final_text: "The release notes are written.".to_owned(),
        })
        .expect("enqueue docs scenario");
    let prompt = "Chats e2e: split the release check across two chats.";
    let lead_handle = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "child_chats".to_owned(),
                arguments: object(aiden_json::json!({
                    "action": "start",
                    "chats": [
                        { "title": "Run tests", "task": tests_task },
                        { "title": "Write notes", "task": docs_task }
                    ]
                })),
            }],
            final_text: "Started both chats; I'll hear back as each finishes.".to_owned(),
        })
        .expect("enqueue lead scenario");

    app.send(prompt);
    // Starting chats is Consequential: Ask mode asks first.
    app.wait_until("child_chats start approval card", |a| a.button("Allow once").is_some());
    app.click_button("Allow once");
    app.wait_until("lead reply visible", |a| {
        elements_with_text(a, "Started both chats; I'll hear back as each finishes.")
    });
    assert!(lead_handle.state().error.is_none(), "lead error: {:?}", lead_handle.state().error);
    assert!(
        !lead_handle.state().results.is_empty(),
        "lead must receive child_chats tool result: {:?}",
        lead_handle.state().results
    );
    let lead_tool_out = aiden_json::to_string(&lead_handle.state().results[0].1);
    assert!(
        !lead_tool_out.contains("error") && !lead_tool_out.contains("failed"),
        "child_chats tool returned unexpected result: {lead_tool_out}"
    );

    // The tests chat finishes on its own, and its ending wakes the lead with a Started chat notice.
    app.wait_until("tests child chat completed", |_| tests_handle.state().completed);
    assert!(app.try_wait_until(25_000, &|a| started_chat_notice_count(a) >= 1), "Started chat notice visible in lead");
    assert!(docs_handle.state().error.is_none(), "docs error: {:?}", docs_handle.state().error);

    // The docs chat's file write waits for the person, so the chip says it needs you.
    app.wait_until("Started chats chip shows 1 chat working, 1 needs you", |a| {
        a.button("1 chat working, 1 needs you").is_some()
    });
    app.click_button("1 chat working, 1 needs you");
    app.wait_until("Started chats dialog opens", |a| a.role("dialog", "Started chats").is_some());
    let row_count = app
        .h
        .elements()
        .iter()
        .filter(|e| !e.inert && e.key.as_deref().is_some_and(|k| k.contains("started-chat-row-")))
        .count();
    assert_eq!(row_count, 2, "expected 2 started chat rows in dialog");
    assert!(elements_with_text(&app, "Run tests"));
    assert!(elements_with_text(&app, "Done"));
    assert!(elements_with_text(&app, "Write notes"));
    assert!(elements_with_text(&app, "Needs your approval"));

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        app.h.settle();
        std::fs::create_dir_all(&dir).unwrap();
        let _ = app.h.snap_to(std::path::Path::new(&dir).join("started-chats-chip.png"));
    }

    // Open goes to the started chat: its header and the lead's message say where it came from.
    app.click_button("Open “Write notes”");
    app.wait_until("started chat lineage header visible", |a| {
        a.h.by_key("chat-started-by-chat-source").is_some() && a.has_text_containing("Started by “")
    });
    assert!(app.has_text_containing("From “"), "lead chat message badge must say From “...”");
    assert!(
        app.state().sidebar.chats.iter().any(|c| c.started_by_chat.is_some()),
        "sidebar chat must carry started_by_chat"
    );
    app.wait_until("Write notes approval card visible", |a| a.button("Allow once").is_some());
    assert!(!docs_handle.state().completed, "docs chat must still be waiting for approval");

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        app.h.settle();
        std::fs::create_dir_all(&dir).unwrap();
        let _ = app.h.snap_to(std::path::Path::new(&dir).join("started-chat-lineage.png"));
    }

    // Back in the lead, Stop all ends the waiting chat; a stop the person made wakes nobody.
    app.click_key("chat-started-by-chat-source");
    app.pump();
    app.wait_until("back in lead with Started chats chip", |a| a.button("1 chat working, 1 needs you").is_some());
    let notices_before = started_chat_notice_count(&app);
    app.click_button("1 chat working, 1 needs you");
    app.wait_until("Stop all button visible", |a| a.button("Stop all").is_some());
    app.click_button("Stop all");
    app.wait_until("chip updates to 2 started chats", |a| a.button("2 started chats").is_some());
    if app.h.by_key(STARTED_CHATS_POPOVER_KEY).is_none() {
        app.click_key(STARTED_CHATS_CHIP_KEY);
        app.pump();
    }
    app.wait_until("dialog shows Stopped", |a| elements_with_text(a, "Stopped"));
    assert!(app.button("Stop all").is_none(), "no Stop all once none is working");
    assert!(!docs_handle.state().completed, "stopped docs chat must not have completed");

    // Past the 10-second window in which endings share a notice: still no new one.
    pump_past_the_shared_notice(&mut app);
    assert_eq!(started_chat_notice_count(&app), notices_before);
}

const LEFT_TASK: &str = "E2E started chat: leave something running.";

/// A lead whose started chat made these calls and ended its turn.
fn started_chat_that_left(app: &mut AppHarness, calls: Vec<ScriptedCall>) {
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: LEFT_TASK.to_owned(),
            calls,
            final_text: "It is running now.".to_owned(),
        })
        .expect("enqueue the started chat");
    let prompt = "Chats e2e: leave something running in another chat.";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "child_chats".to_owned(),
                arguments: object(aiden_json::json!({
                    "action": "start",
                    "chats": [{ "title": "Long work", "task": LEFT_TASK }]
                })),
            }],
            final_text: "Started the chat.".to_owned(),
        })
        .expect("enqueue the lead");
    app.send(prompt);
    app.wait_until("the lead's reply", |a| elements_with_text(a, "Started the chat."));
    app.wait_until("the started chat's turn ended", |a| {
        let chats = &a.state().services.chats;
        chats.list(None).expect("chats").iter().any(|chat| {
            let chat = chats.get(chat.get("id").and_then(Value::as_str).unwrap_or_default()).ok().flatten();
            chat.is_some_and(|chat| aiden_json::to_string(&Value::Object(chat)).contains("It is running now."))
        })
    });
}

fn launch_with_full_access() -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    app
}

/// The job runs until the returned file exists.
fn started_chat_with_a_running_job() -> (AppHarness, std::path::PathBuf) {
    let mut app = launch_with_full_access();
    let release = leave_a_job_running(&mut app, vec![]);
    (app, release)
}

/// The started chat makes `calls` first, then starts the job.
fn leave_a_job_running(app: &mut AppHarness, mut calls: Vec<ScriptedCall>) -> std::path::PathBuf {
    let release = app.workspace_dir().join("suite-may-end");
    let suite = format!("while [ ! -e '{}' ]; do sleep 0.1; done; echo suite-passed", release.display());
    let arguments = object(aiden_json::json!({ "action": "start", "command": suite }));
    calls.push(ScriptedCall { name: "background_job".to_owned(), arguments });
    started_chat_that_left(app, calls);
    let jobs = app.state().services.background_jobs.list_all();
    assert_eq!(jobs.iter().map(|job| job.state.as_str()).collect::<Vec<_>>(), ["running"]);
    release
}

/// The lead hears nothing while the started chat's work goes on, and once with the reply of the
/// turn which the end of that work (`end`, told to the chat as `news`) woke there.
fn the_lead_hears_after(app: &mut AppHarness, news: &str, end: impl FnOnce()) {
    let woken = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: news.to_owned(),
            calls: vec![],
            final_text: "All of it is fine.".to_owned(),
        })
        .expect("enqueue the woken turn");
    pump_past_the_shared_notice(app);
    assert_eq!(started_chat_notice_count(app), 0, "its work still runs");
    assert!(app.button("1 chat working").is_some());

    end();
    assert!(app.try_wait_until(25_000, &|_| woken.state().completed), "the turn the end of its work woke");
    assert!(app.try_wait_until(25_000, &|a| started_chat_notice_count(a) == 1), "the lead hears of the end");
    assert!(app.button("1 started chat").is_some());
    app.wait_until("the lead gets the reply of the turn that came last", |a| {
        a.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains("All of it is fine."))
    });
}

fn stop_all_and_hear_nothing(app: &mut AppHarness) {
    app.wait_until("the chip", |a| a.button("1 chat working").is_some());
    app.click_button("1 chat working");
    app.wait_until("Stop all", |a| a.button("Stop all").is_some());
    app.click_button("Stop all");
    app.wait_until("nothing works any more", |a| a.button("1 started chat").is_some());
    let requests = app.provider.requests().len();
    pump_past_the_shared_notice(app);
    assert_eq!(started_chat_notice_count(app), 0);
    assert_eq!(app.provider.requests().len(), requests, "no chat was woken");
}

fn pump_past_the_shared_notice(app: &mut AppHarness) {
    let watch = aiden_e2e::Stopwatch::start();
    while !watch.passed(Duration::from_millis(CHILD_COMPLETION_GROUP_MS + 1_000)) {
        app.pump();
        aiden_e2e::pause(Duration::from_millis(100));
    }
}

/// rust-only: main covers this over fakes (`child-chats.test.ts`, "finite background_job holds
/// completion until wake-up settles").
#[test]
fn the_lead_hears_of_a_started_chat_only_after_the_command_it_left_running_ended() {
    let (mut app, release) = started_chat_with_a_running_job();
    the_lead_hears_after(&mut app, "[Aiden follow-up: background job]", || {
        std::fs::write(&release, "").expect("let the suite end");
    });
}

/// rust-only: main covers this over fakes (`child-chats.test.ts`, "stop and stopAll tear down …").
#[test]
fn stop_ends_the_command_a_started_chat_left_running_and_tells_nobody() {
    let (mut app, _release) = started_chat_with_a_running_job();
    stop_all_and_hear_nothing(&mut app);
    let jobs = app.state().services.background_jobs.list_all();
    assert_eq!(jobs.iter().map(|job| job.state.as_str()).collect::<Vec<_>>(), ["stopped"]);
}

/// rust-only: `settleGeneration` (`llm-client.ts`) settles a refused start's run, which main has no
/// test of its own for.
#[test]
fn the_lead_hears_when_the_turn_that_the_end_of_the_work_would_wake_is_refused() {
    let (mut app, release) = started_chat_with_a_running_job();
    let child = started_chat_id(&app);
    app.h.update(|s, _| {
        let limits = object(aiden_json::json!({ "spendingLimits": { "chatUsd": 0.01 } }));
        s.services.stores.patch_settings(limits).expect("the limit is saved");
        let owner = aiden_limits::spending_core::SpendingOwner::chat(&child);
        s.services.limits.spending.record(&owner, 0.02).expect("the chat spent more than it may");
    });

    std::fs::write(&release, "").expect("let the suite end");
    assert!(app.try_wait_until(30_000, &|a| started_chat_notice_count(a) == 1), "the lead hears of the end");
    app.wait_until("the chip", |a| a.button("1 started chat").is_some());
    app.wait_until("the lead is told how it ended", |a| {
        a.provider
            .requests()
            .iter()
            .any(|request| aiden_json::to_string(&request.body).contains("stopped with an error"))
    });
}

fn started_chat_id(app: &AppHarness) -> String {
    let links = app.state().services.child_chats.links.all();
    assert_eq!(links.len(), 1);
    links[0].child_chat_id.clone()
}

/// Whether each `child_chats` result in the lead's journal says it holds outside content.
fn child_chats_results_from_outside(app: &AppHarness) -> Vec<bool> {
    let lead = app.state().services.child_chats.links.all()[0].lead_chat_id.clone();
    let branch = app.state().services.sessions.branch_values(&lead).expect("the lead's journal");
    branch
        .iter()
        .filter_map(|entry| entry.get("message"))
        .filter(|message| message.get("toolName").and_then(Value::as_str) == Some("child_chats"))
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("toolResult"))
        .map(|message| aiden_approvals::run_taint::tool_result_says_outside(message.get("details")))
        .collect()
}

/// The lead makes one `child_chats` call; `meanwhile` runs once it was sent.
fn lead_calls_child_chats(app: &mut AppHarness, prompt: &str, arguments: Value, meanwhile: impl FnOnce()) -> bool {
    let done = format!("Done with: {prompt}");
    let call = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "child_chats".to_owned(), arguments: object(arguments) }],
            final_text: done.clone(),
        })
        .expect("enqueue the lead's call");
    app.send(prompt);
    app.wait_until("the call", |_| !call.state().issued_tool_names.is_empty());
    meanwhile();
    assert!(app.try_wait_until(30_000, &|a| elements_with_text(a, &done)), "{:?}", call.state());
    *child_chats_results_from_outside(app).last().expect("a result")
}

/// rust-only: main's wiring (`llm-client.ts`, `onOutside: ... chatLinks.markChildTainted(chatId)`)
/// has no test of its own.
#[test]
fn what_a_started_chat_says_after_it_read_a_page_is_outside_content_for_its_lead() {
    let pages = PageServer::start();
    let mut app = launch_with_full_access();
    offer_web_fetch(&mut app);
    let release = leave_a_job_running(&mut app, vec![fetch(pages.url(NEWS, "/today"))]);
    assert_eq!(child_chats_results_from_outside(&app), [false], "the start itself");
    let child = started_chat_id(&app);

    // While its job still runs, so its end was not told yet.
    let read = aiden_json::json!({ "action": "read", "chat_id": child });
    assert!(lead_calls_child_chats(&mut app, "Chats e2e: read the other chat.", read.clone(), || {}));

    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "[Aiden follow-up: background job]".to_owned(),
            calls: vec![],
            final_text: "All of it is fine.".to_owned(),
        })
        .expect("enqueue the woken turn");
    let wait = aiden_json::json!({ "action": "wait", "chat_ids": [child], "timeout_seconds": 25 });
    assert!(lead_calls_child_chats(&mut app, "Chats e2e: wait for the other chat.", wait, || {
        std::fs::write(&release, "").expect("let the suite end");
    }));
}

/// rust-only: as above, when the lead's Stop took the chat's end away.
#[test]
fn what_a_stopped_chat_said_after_it_read_a_page_is_outside_content_for_its_lead() {
    let pages = PageServer::start();
    let mut app = launch_with_full_access();
    offer_web_fetch(&mut app);
    leave_a_job_running(&mut app, vec![fetch(pages.url(NEWS, "/today"))]);
    stop_all_and_hear_nothing(&mut app);
    let read = aiden_json::json!({ "action": "read", "chat_id": started_chat_id(&app) });
    assert!(lead_calls_child_chats(&mut app, "Chats e2e: read the stopped chat.", read, || {}));
}

//! Interrupted workflows that go on by themselves when Aiden is opened again
//! (`runDesktopStartupWorkflowAutoResume`, `main/services/subagents/background-subagent-main.ts`).

use aiden_e2e::{AppHarness, Profile};
use aiden_shared::chat_row_state::ChatRowState;
use serde_json::{Value, json};

use super::run_blocked_pipeline;

const HOUR_MS: i64 = 3_600_000;

fn edit_json(path: &std::path::Path, edit: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    edit(&mut value);
    std::fs::write(path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
}

/// Leaves the saved workflow as a crash `age_ms` ago left it: still running.
fn cut_off(profile: &Profile, now: i64, age_ms: i64, edit: impl FnOnce(&mut Value)) {
    edit_json(&profile.paths.user_data.join("subagent-runs-v2/runs.json"), |database| {
        let workflow = &mut database["workflows"][0];
        workflow["state"] = json!("running");
        workflow["updatedAt"] = json!(now - age_ms);
        workflow["autoResumeEligible"] = json!(true);
        edit(workflow);
    });
}

/// The workflow's helper may write.
fn may_change_files(workflow: &mut Value) {
    let payload = &mut workflow["descriptor"]["sanitizedPayloadJson"];
    let text = payload.as_str().unwrap().replace("\"role\":\"scout\"", "\"role\":\"implementer\"");
    *payload = json!(text);
}

fn workspace_asks(profile: &Profile) {
    edit_json(&profile.paths.user_data.join("config.json"), |config| {
        config["workspaces"][0]["permission"] = json!("ask");
    });
}

/// A workflow ran and Aiden was opened by a person, with the setting (on by default) as given.
fn opened_by_a_person(auto_resume: bool) -> AppHarness {
    let mut app = run_blocked_pipeline().relaunch_with_env(vec![("AIDEN_E2E".to_owned(), "0".to_owned())]);
    if !auto_resume {
        app.h.update(|s, _| {
            let models = aiden_json::json!({ "autoResumeOnReopen": false });
            aiden_feature_settings::SettingsHost::set_subagent_models(s, Some(models)).expect("the setting is saved");
        });
    }
    app
}

/// A crash cuts the workflow off, and `age_ms` later the person opens Aiden again.
fn reopened(app: AppHarness, age_ms: i64, between: impl FnOnce(&Profile)) -> AppHarness {
    let now = aiden_core::Clock::now_ms(&*app.clock);
    app.relaunch_with(|profile| {
        cut_off(profile, now, age_ms, |_| {});
        between(profile);
    })
}

fn asked_to_resume(app: &AppHarness) -> bool {
    app.provider.requests().iter().any(|request| {
        aiden_json::to_string(request.body.get("messages").unwrap_or(&aiden_json::Value::Null))
            .contains("resume_workflow")
    })
}

/// A new chat gets its whole reply, long after a startup resume would have asked the model.
fn work_in_another_chat(app: &mut AppHarness) {
    work_on(app, "Work in another chat");
}

fn work_on(app: &mut AppHarness, prompt: &str) {
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("reply");
    reply.push("Another chat works.");
    reply.finish(false);
    app.send_with_button(prompt);
    app.wait_until("the other chat's reply", |a| a.has_text_containing("Another chat works."));
}

/// The saved workflow's `(state, updatedAt)`.
fn saved_workflow(app: &AppHarness) -> (String, i64) {
    let path = app.paths().user_data.join("subagent-runs-v2/runs.json");
    let database: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let workflow = &database["workflows"][0];
    (workflow["state"].as_str().unwrap().to_owned(), workflow["updatedAt"].as_i64().unwrap())
}

/// rust-only: a workflow that a crash cut off an hour ago goes to a turn in its own chat that may
/// resume it (Electron covers it with its service test only)
#[test]
fn a_workflow_cut_off_an_hour_ago_goes_on_when_a_person_opens_aiden() {
    let mut app = reopened(opened_by_a_person(true), HOUR_MS, |_| {});
    app.wait_until("a turn is asked to resume the workflow", asked_to_resume);
}

/// rust-only: a workflow that stopped weeks ago stays interrupted, with the time it stopped
#[test]
fn a_workflow_cut_off_weeks_ago_does_not_start_by_itself() {
    let stopped_at = std::cell::Cell::new(0);
    let mut app = reopened(opened_by_a_person(true), 21 * 24 * HOUR_MS, |profile| {
        edit_json(&profile.paths.user_data.join("subagent-runs-v2/runs.json"), |database| {
            stopped_at.set(database["workflows"][0]["updatedAt"].as_i64().unwrap());
        });
    });
    work_in_another_chat(&mut app);
    assert!(!asked_to_resume(&app));
    assert_eq!(saved_workflow(&app), ("interrupted".to_owned(), stopped_at.get()));
}

/// rust-only: with "Resume workflows on reopen" off, nothing starts by itself
#[test]
fn the_setting_keeps_a_cut_off_workflow_stopped() {
    let mut app = reopened(opened_by_a_person(false), HOUR_MS, |_| {});
    work_in_another_chat(&mut app);
    assert!(!asked_to_resume(&app));
}

/// rust-only: with `AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED=0` nothing starts by itself
#[test]
fn the_kill_switch_keeps_a_cut_off_workflow_stopped() {
    let off = |name: &str| (name.to_owned(), "0".to_owned());
    let app = opened_by_a_person(true)
        .relaunch_with_env(vec![off("AIDEN_E2E"), off("AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED")]);
    let mut app = reopened(app, HOUR_MS, |_| {});
    work_in_another_chat(&mut app);
    assert!(!asked_to_resume(&app));
}

/// rust-only: deleting a chat takes its workflows along, and a record that a crash in the middle of
/// it left behind starts nothing and brings no chat back
#[test]
fn a_workflow_of_a_deleted_chat_never_goes_on() {
    let mut app = opened_by_a_person(true);
    let runs = app.paths().user_data.join("subagent-runs-v2/runs.json");
    let workflows = || {
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&runs).unwrap()).unwrap();
        saved["workflows"].clone()
    };
    let left_behind = workflows();
    let chat_id = left_behind[0]["chatId"].as_str().unwrap().to_owned();
    app.h.update(|s, _| aiden_shell::host::SidebarHost::delete_chat(s, &chat_id).expect("the chat is deleted"));
    app.wait_until("the chat's workflow is deleted with it", |_| workflows().as_array().is_none_or(Vec::is_empty));

    let now = aiden_core::Clock::now_ms(&*app.clock);
    let put_back = |profile: &Profile, edit: fn(&mut Value)| {
        edit_json(&runs, |database| database["workflows"] = left_behind.clone());
        cut_off(profile, now, HOUR_MS, edit);
    };
    let mut app = app.relaunch_with(|profile| put_back(profile, |_| {}));
    work_in_another_chat(&mut app);
    assert!(!asked_to_resume(&app));

    // Nor does one that would first wait for approval ask for it.
    let mut app = app.relaunch_with(|profile| {
        put_back(profile, may_change_files);
        workspace_asks(profile);
    });
    work_on(&mut app, "Work in one more chat");
    assert!(app.state().subagents_ui.paused_workflows.is_empty(), "nothing waits for approval");
    assert!(!asked_to_resume(&app));
    assert!(app.state().services.chats.get_meta(&chat_id).unwrap().is_none(), "the chat stays deleted");
}

/// rust-only: a start with nobody at the window (tests, CI, smoke, `--profile-dir`) resumes nothing
#[test]
fn an_automated_start_resumes_nothing() {
    let app = run_blocked_pipeline();
    let now = aiden_core::Clock::now_ms(&*app.clock);
    let mut app = app.relaunch_with(|profile| cut_off(profile, now, HOUR_MS, |_| {}));
    work_in_another_chat(&mut app);
    assert!(!asked_to_resume(&app));
    assert_eq!(saved_workflow(&app).0, "interrupted");
}

/// rust-only: where the workspace asks first and a step may still change files, the workflow
/// waits: its chat asks for approval and says so, and no turn starts
#[test]
fn a_workflow_that_may_change_files_waits_for_approval() {
    let app = opened_by_a_person(true);
    let now = aiden_core::Clock::now_ms(&*app.clock);
    let mut app = app.relaunch_with(|profile| {
        cut_off(profile, now, HOUR_MS, may_change_files);
        workspace_asks(profile);
    });
    app.wait_until("the chat waits for approval", |a| {
        a.state().sidebar.chats.iter().any(|chat| chat.state == ChatRowState::NeedsApproval)
    });
    let chat = app.state().sidebar.chats.iter().find(|chat| chat.state == ChatRowState::NeedsApproval).unwrap();
    let chat_id = chat.id.clone();
    app.wait_until("the notice is saved in the chat", |a| {
        let saved = a.state().services.chats.get(&chat_id).ok().flatten();
        saved.is_some_and(|chat| {
            aiden_json::to_string(&chat.into()).contains("is paused waiting for fresh approval before resuming")
        })
    });
    work_in_another_chat(&mut app);
    assert!(!asked_to_resume(&app));
}

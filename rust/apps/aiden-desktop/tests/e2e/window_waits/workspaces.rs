//! Removing a workspace and changing its access, while a job there takes four seconds to stop.

use aiden_desktop::terminal::{TERMINAL_NEW_TAB_KEY, TERMINAL_TOGGLE_KEY};
use aiden_desktop::workspace_remove::REMOVE_WORKSPACE_TITLE;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::workspace_settings::WORKSPACE_ACCESS_KEY;
use aiden_json::json;

use super::background_jobs::chat_with_a_stubborn_job;
use super::timed;

fn job_runs(app: &AppHarness, (chat, job): &(String, String)) -> bool {
    app.state().services.background_jobs.get(chat, job).is_some_and(|job| job.state.as_str() == "running")
}

#[test]
fn removing_a_workspace_keeps_its_question_open_until_its_work_has_stopped() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let job = chat_with_a_stubborn_job(&mut app);
    let other = app.root().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let record = json!({
        "id": "other-workspace", "name": "Other", "folderPath": other.to_string_lossy().as_ref(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1,
    });
    app.h.update(move |s, _| {
        s.services.stores.save_workspace(&record, None).expect("save the second workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    crate::workspace_remove::open_confirmation(&mut app, "Actions for Aiden E2E workspace");

    timed(&mut app, "removing a workspace", |app| {
        app.click_button("Remove");
        app.pump();
    });
    assert!(job_runs(&app, &job), "the window did not wait for the job to end");
    assert!(app.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_some(), "the question stays while it is removed");
    app.wait_until("the workspace to go", |a| !a.state().workspaces.iter().any(|w| w.id == E2E_WORKSPACE_ID));
    app.wait_until("the question to close", |a| a.role("alertdialog", REMOVE_WORKSPACE_TITLE).is_none());
    assert!(!job_runs(&app, &job));
}

#[test]
fn changing_a_workspaces_access_leaves_the_window_free() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let job = chat_with_a_stubborn_job(&mut app);
    app.h.click(aiden_shell::top_bar::CHIP_KEY);
    app.pump();
    app.click_role("menuitem", "Workspace settings…");
    app.wait_until("Workspace settings", |a| a.role("dialog", "Workspace settings").is_some());
    app.h.click(WORKSPACE_ACCESS_KEY);
    app.pump();
    timed(&mut app, "changing a workspace's access", |app| {
        app.click_role("option", "Chat only");
        app.pump();
    });
    assert!(job_runs(&app, &job), "the window did not wait for the job to end");
    assert!(app.is_disabled("combobox", "Folder access"), "the choice is shown while it is saved");
    assert!(app.is_disabled("switch", "Use memory in this workspace"));
    app.wait_until("the new access", |a| a.state().workspace_permission_for(E2E_WORKSPACE_ID) == "none");
    assert!(!job_runs(&app, &job));
    app.wait_until("the choice to be free again", |a| !a.is_disabled("combobox", "Folder access"));
}

const CHANGING: &str = "The workspace is changing. Try again in a moment.";

/// Picks "Chat only" for the open workspace's folder and closes its settings.
fn take_access_away(app: &mut AppHarness) {
    app.h.click(aiden_shell::top_bar::CHIP_KEY);
    app.pump();
    app.click_role("menuitem", "Workspace settings…");
    app.wait_until("Workspace settings", |a| a.role("dialog", "Workspace settings").is_some());
    app.h.click(WORKSPACE_ACCESS_KEY);
    app.pump();
    app.click_role("option", "Chat only");
    app.pump();
    app.press("Escape");
    app.wait_until("the settings to close", |a| a.role("dialog", "Workspace settings").is_none());
}

/// `llm-client.ts` refuses to prepare a reply while `workspaceMutationGate.isChanging`.
#[test]
fn no_reply_starts_in_a_workspace_while_its_access_is_taken_away() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let job = chat_with_a_stubborn_job(&mut app);
    let asked = app.provider.requests().len();

    take_access_away(&mut app);
    app.send("List the files here");
    app.wait_until("the refusal", |a| a.has_text_containing(CHANGING));
    assert!(job_runs(&app, &job), "the change was still under way");
    assert!(app.state().turns.live.is_empty());
    assert!(app.has_text_containing("List the files here"), "the message is kept");

    app.wait_until("the new access", |a| a.state().workspace_permission_for(E2E_WORKSPACE_ID) == "none");
    assert!(app.state().turns.live.is_empty());
    assert_eq!(app.provider.requests().len(), asked, "no model was asked with the old access");
    app.send("And now without the folder");
    app.wait_for_reply("And now without the folder");
    assert!(app.provider.requests().len() > asked, "the chat goes on with its new access");
}

/// `terminal:create` takes `workspaceMutationGate.admit`.
#[test]
fn no_terminal_opens_in_a_workspace_while_its_access_is_taken_away() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let job = chat_with_a_stubborn_job(&mut app);
    app.click_key(TERMINAL_TOGGLE_KEY);
    app.wait_until("a terminal", |a| a.state().terminal.panes.len() == 1);

    take_access_away(&mut app);
    app.wait_until("its terminals to close", |a| a.state().terminal.panes.is_empty());
    let shells = |app: &AppHarness| app.state().terminal.all_panes().count();
    // Another tab; then the terminal put away and brought back.
    for presses in [&[TERMINAL_NEW_TAB_KEY][..], &[TERMINAL_TOGGLE_KEY, TERMINAL_TOGGLE_KEY]] {
        presses.iter().for_each(|key| app.click_key(key));
        assert!(job_runs(&app, &job), "the change was still under way");
        assert_eq!(shells(&app), 0, "{presses:?} started a shell");
        assert!(app.state().live_toasts().iter().any(|toast| toast.contains(CHANGING)), "{presses:?}");
    }

    app.wait_until("the job to end", |a| !job_runs(a, &job));
    app.wait_until("the new access", |a| a.state().workspace_permission_for(E2E_WORKSPACE_ID) == "none");
    if app.h.by_key(TERMINAL_NEW_TAB_KEY).is_some() {
        app.click_key(TERMINAL_NEW_TAB_KEY);
    }
    assert_eq!(shells(&app), 0, "a workspace without access has no terminal");
}

/// The settings card of a chat changes the same workspace.
#[test]
fn a_chats_settings_card_is_drawn_as_saving_while_the_workspaces_work_stops() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let job = chat_with_a_stubborn_job(&mut app);
    app.with_app(|s| {
        SettingsHost::save_settings(s, &json!({ "memoryEnabled": true, "appControlPolicy": "safe" })).unwrap()
    });
    let topic = json!({ "topic": "memory" });
    let prompt = "Show the memory settings here.";
    let scenario = ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall {
            name: "aiden_show_controls".to_owned(),
            arguments: topic.as_object().cloned().unwrap(),
        }],
        final_text: "Here they are.".to_owned(),
    };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("the script");
    app.send(prompt);
    app.wait_until("the card", |a| scenario.state().completed && a.role("region", "memory controls").is_some());
    let switch = |app: &AppHarness| {
        let named = |node: &aiden_rune_test::Node| node.name().is_some_and(|name| name.starts_with("Workspace memory"));
        app.all("switch").into_iter().find(named).and_then(|node| node.name().map(str::to_owned)).expect("the row")
    };
    let switch = switch(&app);

    timed(&mut app, "changing a workspace's memory on a chat's card", |app| {
        app.click_role("switch", &switch);
        app.pump();
    });
    assert!(job_runs(&app, &job), "the window did not wait for the job to end");
    assert!(app.is_disabled("switch", &switch));
    assert!(app.has_text("Saving…"));
    app.wait_until("the change to be saved", |a| a.has_text_containing("Saved."));
    assert!(!app.is_disabled("switch", &switch) && !app.has_state("switch", &switch, "checked"));
}

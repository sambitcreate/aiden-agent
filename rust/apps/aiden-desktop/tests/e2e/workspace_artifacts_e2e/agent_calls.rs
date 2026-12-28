//! What a chat must ask before its agent deletes a saved page or runs the page's commands
//! (`workspaceArtifactCallApproval` in the desktop turn, `llm-client.ts:9210-9234`), and what a page
//! still shows once its file may not be read (`fileSourceAllowed` in `workspace-artifacts/main.ts`).

use std::path::PathBuf;

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Value, json};

use super::{MARKUP, on_e2e_thread};
use crate::remote_window_approval::{get, launch_and_pair};

fn call(arguments: Value) -> ScriptedCall {
    let Value::Object(arguments) = arguments else { panic!("arguments are an object") };
    ScriptedCall { name: "workspace_artifact".to_owned(), arguments }
}

/// A chat in a workspace with this access. Asking always means the person: no judge answers.
fn launch(permission: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Demo")
            .with_workspace_permission(permission)
            .with_env("AIDEN_ANALYTICS", "0"),
    );
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        aiden_feature_composer::ComposerHost::change_workspace_approvals(
            s,
            aiden_feature_composer::ComposerApprovalsPatch { approval_mode: Some(None), permission: None },
        )
        .expect("the workspace follows the global mode");
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("the approval mode is saved");
    });
    app.pump();
    app
}

/// Sends `prompt`, whose reply makes `calls`.
fn ask(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>, final_text: &str) -> ToolScenarioHandle {
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: final_text.to_owned() };
    let handle = app.provider.enqueue_tool_scenario(scenario).expect("enqueue the scenario");
    app.send(prompt);
    handle
}

/// Saving a page opens the Artifacts sheet, which lies over the right half of the approval card.
fn close_the_sheet(app: &mut AppHarness) {
    app.click_button("Close environment panel");
    app.wait_until("the sheet closed", |a| a.role("complementary", "Environment work surface").is_none());
}

fn last_result(handle: &ToolScenarioHandle) -> String {
    aiden_json::to_string(&handle.state().results.last().expect("a tool result").1)
}

fn pages(app: &AppHarness) -> Vec<aiden_artifacts::types::WorkspaceArtifactView> {
    app.state().services.artifacts.list_sync(E2E_WORKSPACE_ID).expect("list the pages")
}

fn ran(app: &AppHarness, name: &str) -> PathBuf {
    app.workspace_dir().join(name)
}

/// How the tool calls of the open chat's last reply ended, as the chat keeps them.
fn saved_steps(app: &AppHarness) -> Vec<String> {
    let s = app.state();
    let chat = s.services.chats.get(&s.transcript.chat_id).expect("read the chat").expect("the chat");
    let chat: serde_json::Value = serde_json::from_str(&aiden_json::to_string(&chat.into())).unwrap();
    let reply = chat["messages"].as_array().unwrap().last().expect("the reply");
    let steps = reply["timeline"]["steps"].as_array().unwrap_or_else(|| panic!("no steps in {reply}"));
    steps.iter().map(|step| step["status"].as_str().unwrap_or_default().to_owned()).collect()
}

/// A page the agent saves without any commands asks nothing.
fn save_plain_page(app: &mut AppHarness) -> String {
    let create = call(json!({ "operation": "create", "title": "Release metrics", "markup": MARKUP }));
    let handle = ask(app, "Save the release page.", vec![create], "Saved the page.");
    app.wait_for_reply("Saved the page.");
    let listed = pages(app);
    assert_eq!(listed.len(), 1, "{:?}", handle.state().results);
    close_the_sheet(app);
    listed[0].artifact.id.clone()
}

#[test]
fn an_agent_deletes_a_saved_page_only_after_the_person_allows_it() {
    on_e2e_thread("artifact-delete-card", || {
        // Full access runs everything else without a card.
        let mut app = launch("full");
        let id = save_plain_page(&mut app);
        let delete = || vec![call(json!({ "operation": "delete", "id": id }))];

        let refused = ask(&mut app, "Delete the release page.", delete(), "Kept the page.");
        app.wait_until("the delete card", |a| a.button("Deny").is_some());
        assert!(app.has_text_containing("Delete the artifact \"Release metrics\" from this workspace."));
        assert_eq!(pages(&app).len(), 1, "nothing is deleted before the answer");
        app.click_button("Deny");
        app.wait_for_reply("Kept the page.");
        assert_eq!(pages(&app).len(), 1, "a denied delete keeps the page");
        assert!(last_result(&refused).to_lowercase().contains("denied"), "{}", last_result(&refused));

        ask(&mut app, "Really delete the release page.", delete(), "Deleted the page.");
        app.wait_until("the second delete card", |a| a.button("Deny").is_some());
        app.click_button("Allow once");
        app.wait_for_reply("Deleted the page.");
        assert!(pages(&app).is_empty());
    });
}

#[test]
fn a_page_with_commands_is_approved_on_the_card_that_names_them() {
    on_e2e_thread("artifact-command-cards", || {
        let mut app = launch("ask");
        let page = json!({
            "operation": "create", "title": "Release metrics", "markup": MARKUP,
            "actions": [{ "name": "mark", "label": "Mark it", "command": "echo marked > marked.txt" }]
        });
        ask(&mut app, "Save a page with a button.", vec![call(page)], "Saved the button.");
        app.wait_until("the save card", |a| a.button("Deny").is_some());
        assert!(app.has_text_containing("echo marked > marked.txt"), "the card names the command");
        assert!(pages(&app).is_empty(), "nothing is saved before the answer");
        app.click_button("Allow once");
        app.wait_for_reply("Saved the button.");
        let saved = pages(&app).remove(0);
        assert_eq!(saved.artifact.approved_digest.as_deref(), Some(saved.digest.as_str()), "Allow approved it");
        close_the_sheet(&mut app);

        // A run of the approved button asks once more, for the exact command.
        let run = || vec![call(json!({ "operation": "run", "id": saved.artifact.id, "action": "mark" }))];
        ask(&mut app, "Press the button.", run(), "Did not press it.");
        app.wait_until("the run card", |a| a.button("Deny").is_some());
        assert!(app.has_text("echo marked > marked.txt"), "the card shows the exact command");
        app.click_button("Deny");
        app.wait_for_reply("Did not press it.");
        assert!(!ran(&app, "marked.txt").exists());

        let pressed = ask(&mut app, "Press the button now.", run(), "Pressed it.");
        app.wait_until("the second run card", |a| a.button("Deny").is_some());
        app.click_button("Allow once");
        app.wait_for_reply("Pressed it.");
        assert!(ran(&app, "marked.txt").exists(), "{}", last_result(&pressed));

        // Trying out new commands asks as well, and Allow lets exactly those run.
        let check = call(json!({
            "operation": "check",
            "sources": [{ "name": "pulls", "kind": "shell", "command": "echo tried > tried.txt; echo four", "parse": "text" }]
        }));
        let checked = ask(&mut app, "Try the numbers.", vec![check], "Tried them.");
        app.wait_until("the check card", |a| a.button("Deny").is_some());
        assert!(!ran(&app, "tried.txt").exists());
        app.click_button("Allow once");
        app.wait_for_reply("Tried them.");
        assert!(ran(&app, "tried.txt").exists(), "{}", last_result(&checked));
    });
}

#[test]
fn a_page_that_cannot_be_read_for_the_card_is_not_touched() {
    on_e2e_thread("artifact-unreadable", || {
        let mut app = launch("full");
        let id = save_plain_page(&mut app);
        let file = app.paths().user_data.join(format!("workspace-artifacts/{E2E_WORKSPACE_ID}.json"));
        let readable = std::fs::metadata(&file).expect("the pages file").permissions();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        let delete = vec![call(json!({ "operation": "delete", "id": id }))];
        let handle = ask(&mut app, "Delete the release page.", delete, "Could not delete it.");
        app.wait_for_reply("Could not delete it.");
        assert!(app.button("Deny").is_none(), "nobody is asked about a page nobody can read");
        assert!(!last_result(&handle).contains("Deleted"), "{}", last_result(&handle));
        // Refused before the tool ran: a tool that fails at reading the page is "failed".
        assert_eq!(saved_steps(&app), ["blocked"]);
        std::fs::set_permissions(&file, readable).unwrap();
        assert_eq!(pages(&app).len(), 1);
    });
}

/// A page keeps what its file held. Once the workspace has no folder, neither the window nor a phone
/// may show it any more.
#[test]
fn a_page_hides_a_files_text_once_the_workspace_loses_its_folder() {
    on_e2e_thread("artifact-file-policy", || {
        let (mut app, port, credential) = launch_and_pair();
        // What a phone's page would draw: the data its read of the list leaves in the profile.
        let snapshots = app.paths().user_data.join(format!("workspace-artifacts/{E2E_WORKSPACE_ID}.snapshots.json"));
        let phone = || {
            let (status, listed) = get(port, &format!("/workspaces/{E2E_WORKSPACE_ID}/artifacts"), &credential);
            assert_eq!(status, 200, "{listed:?}");
            assert!(aiden_json::to_string(&listed).contains("\"Numbers\""), "{listed:?}");
            std::fs::read_to_string(&snapshots).expect("the pages' data")
        };
        std::fs::write(ran(&app, "numbers.txt"), "four open pulls").unwrap();
        let page = json!({
            "operation": "create", "title": "Numbers",
            "markup": "<Visual title=\"Numbers\"><Text>{$sources.numbers}</Text></Visual>",
            "sources": [{ "name": "numbers", "kind": "file", "file": "numbers.txt", "parse": "text" }]
        });
        let handle = ask(&mut app, "Save the numbers page.", vec![call(page)], "Saved the numbers.");
        app.wait_for_reply("Saved the numbers.");
        let shown = |app: &AppHarness| {
            let view = pages(app).pop().expect("the page");
            serde_json::to_string(&view.snapshot).unwrap()
        };
        assert!(shown(&app).contains("four open pulls"), "{} {}", shown(&app), last_result(&handle));
        assert!(phone().contains("four open pulls"));

        app.with_app(|s| {
            s.services
                .stores
                .local
                .mutate(|config| {
                    let list =
                        config.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut);
                    for workspace in list.into_iter().flatten() {
                        if let Some(workspace) = workspace.as_object_mut() {
                            workspace.remove("folderPath");
                        }
                    }
                    Ok(())
                })
                .expect("the workspace loses its folder");
        });
        // The phone asks first, so its answer cannot come from what the window already hid.
        assert!(!phone().contains("four open pulls"));
        assert!(!shown(&app).contains("four open pulls"), "{}", shown(&app));
    });
}

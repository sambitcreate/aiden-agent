//! port-of: renderer/components/workspace-folder-missing-notice.test.tsx
//!
//! The real notice above the real composer. The two "every action waits" cases are excluded: here
//! the new chat and the folder change finish within the press, so there is no waiting state to show.

use aiden_desktop::attach_workspace::ATTACH_DIALOG_KEY;
use aiden_desktop::workspace_folder::{
    CONTINUE_IN_NEW_CHAT_KEY, MISSING_FOLDER_NOTICE_KEY, MissingWorkspaceFolder, MissingWorktreeOptions,
    refresh_for_open_chat,
};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;

/// A chat in "parser", whose folder is then taken away.
fn missing_folder() -> AppHarness {
    let options = Options::default().with_workspace("parser").with_workspace("api").with_workspace("site");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    // The Chats home every real profile has; the harness seeds project workspaces only.
    app.h.update(|s, _| {
        aiden_desktop::workspaces::create_no_workspace(s).expect("the Chats home");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    app.send("Hello before the folder goes");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let folder = app.workspace_dir().to_path_buf();
    std::fs::rename(&folder, folder.with_file_name("taken-away")).expect("take the folder away");
    app.h.update(|s, _| {
        refresh_for_open_chat(s);
        s.sync();
    });
    app.pump();
    assert!(app.h.by_key(MISSING_FOLDER_NOTICE_KEY).is_some(), "the notice is shown");
    app
}

/// The notice for a deleted worktree of the same chat.
fn show_worktree(app: &mut AppHarness, restorable: bool, main: Option<&str>) {
    let worktree = MissingWorktreeOptions {
        branch: "aiden/fix".to_owned(),
        restorable,
        repository_path: "/repos/api".into(),
        worktree_path: "/data/worktrees/fix".into(),
        main_workspace_id: main.map(str::to_owned),
        main_workspace_name: main.map(str::to_owned),
    };
    app.h.update(move |s, _| {
        let missing = s.workspace_folder.missing.clone().expect("the missing folder");
        s.workspace_folder.missing = Some(MissingWorkspaceFolder { worktree: Some(worktree), ..missing });
        s.sync();
    });
    app.pump();
}

fn actions(app: &AppHarness) -> Vec<String> {
    let notice = app.h.by_key(MISSING_FOLDER_NOTICE_KEY).expect("the notice");
    app.within(&notice.info.path, "button").iter().filter_map(|button| button.name().map(str::to_owned)).collect()
}

fn workspace_id(app: &AppHarness, name: &str) -> String {
    app.state().workspaces.iter().find(|w| w.name == name).map(|w| w.id.clone()).expect("a workspace")
}

fn chat_workspace(app: &AppHarness) -> Option<String> {
    aiden_desktop::workspaces::open_chat_workspace_id(app.state())
}

/// ts: Continue in a new chat lists No workspace first, then the workspaces, and starts the chosen one
#[test]
fn continue_in_a_new_chat_lists_no_workspace_first_then_the_workspaces_and_starts_the_chosen_one() {
    let mut app = missing_folder();
    app.click_key(CONTINUE_IN_NEW_CHAT_KEY);
    app.wait_until("the menu", |a| !a.all("menuitem").is_empty());
    let items: Vec<_> = app.all("menuitem").iter().filter_map(|item| item.name().map(str::to_owned)).collect();
    assert_eq!(items, ["No workspace", "api", "site"]);
    app.click_role("menuitem", "api");
    assert_eq!(chat_workspace(&app), Some(workspace_id(&app, "api")));
}

/// ts: with nowhere else to go, or no handler, the notice offers only Check again
#[test]
fn with_nowhere_else_to_go_or_no_handler_the_notice_offers_only_check_again() {
    let mut app = missing_folder();
    show_worktree(&mut app, false, None);
    app.h.update(|s, _| s.workspaces.retain(|w| w.name == "parser"));
    app.pump();
    let shown = actions(&app);
    assert!(!shown.iter().any(|name| name == "Continue in a new chat"), "{shown:?}");
    assert!(shown.iter().any(|name| name == "Check again"), "{shown:?}");
}

/// ts: a deleted worktree keeps Restore worktree as the main action next to Continue
#[test]
fn a_deleted_worktree_keeps_restore_worktree_as_the_main_action_next_to_continue() {
    let mut app = missing_folder();
    let api = workspace_id(&app, "api");
    show_worktree(&mut app, true, Some(&api));
    // The TS case passes no move handler; the app always has one.
    let shown: Vec<String> = actions(&app).into_iter().filter(|name| name != "Move chat…").collect();
    assert_eq!(shown, ["Check again", "Continue in a new chat", "New chat in main checkout", "Restore worktree"]);
}

/// ts: a missing workspace folder offers Change folder and Move chat; a missing worktree offers no Change folder
#[test]
fn a_missing_workspace_folder_offers_change_folder_and_move_chat_a_missing_worktree_offers_no_change_folder() {
    let mut app = missing_folder();
    app.click_button("Move chat…");
    assert!(app.h.by_key(ATTACH_DIALOG_KEY).is_some(), "Move chat opens the workspace dialog");
    app.press("Escape");
    app.wait_until("the dialog is gone", |a| a.h.by_key(ATTACH_DIALOG_KEY).is_none());

    show_worktree(&mut app, true, None);
    let shown = actions(&app);
    assert!(!shown.iter().any(|name| name == "Change folder…"), "{shown:?}");
    assert!(shown.iter().any(|name| name == "Restore worktree"), "{shown:?}");

    app.h.update(|s, _| {
        refresh_for_open_chat(s);
        s.sync();
    });
    app.pump();
    let chosen = app.root().join("parser-again");
    std::fs::create_dir(&chosen).expect("the folder to change to");
    app.click_button("Change folder…");
    app.answer_file_dialog(Some(chosen.clone()));
    app.wait_until("the notice goes", |a| a.h.by_key(MISSING_FOLDER_NOTICE_KEY).is_none());
    let id = chat_workspace(&app).expect("the chat's workspace");
    let saved = aiden_desktop::workspace_folder::workspace_record_value(app.state(), &id).expect("its record");
    let folder = saved.get("folderPath").and_then(Value::as_str).expect("a folder");
    assert_eq!(std::fs::canonicalize(folder).unwrap(), std::fs::canonicalize(chosen).unwrap());
}

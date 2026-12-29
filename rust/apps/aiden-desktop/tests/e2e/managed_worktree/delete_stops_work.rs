//! rust-only: whatever still works in a managed worktree is stopped before its folder goes
//! (`workspace-worktree-application-service.ts` `remove` over the host steps of
//! `workspace-worktree-application-service-main.ts:167-179`), and starts again when it stays.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_chat_orchestration::background_jobs::StartJobInput;
use aiden_chats::NewChat;
use aiden_core::Clock as _;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, ScriptedCall, ToolScenario};
use aiden_json::Value;
use aiden_worktrees::ManagedWorktreeRecord;

use crate::design_app_server::helpers::{self, allow_and_run, answers, canvas, seed_app, send_first_message, slash};
use crate::follow_through_lifecycle::{alive, off_the_window};
use crate::managed_worktree::setup_hooks::{
    git, hook_log, launch_with_repository, logging, long_running, pids, save_hook, save_setup_hook,
};

/// A worktree on `branch` as the window makes it, set up and listed.
fn make_worktree(app: &mut AppHarness, branch: &str) -> (String, PathBuf) {
    let name = branch.to_owned();
    let workspace = off_the_window(app, move |worktrees| {
        worktrees.create(None, E2E_WORKSPACE_ID, &name, None).expect("the worktree")
    });
    app.h.update(|s, _| {
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    let text = |key: &str| workspace.get(key).and_then(Value::as_str).expect("saved worktree").to_owned();
    (text("id"), text("folderPath").into())
}

/// Deletes the worktree while the window goes on.
fn delete(app: &mut AppHarness, workspace_id: &str) {
    let id = workspace_id.to_owned();
    off_the_window(app, move |worktrees| worktrees.remove(None, &id, None)).expect("delete");
}

/// Opens a new chat in the worktree.
fn open_chat_in(app: &mut AppHarness, workspace_id: &str) {
    app.h.update(|s, _| {
        s.new_chat(Some(workspace_id));
        s.sync();
    });
    app.pump();
}

fn pid_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

fn follow_state(app: &AppHarness, chat_id: &str) -> (String, Option<String>) {
    let follows = app.state().follow_through_for(chat_id).pull_requests;
    let follow = follows.first().expect("the follow");
    (follow.state.as_str().to_owned(), follow.ended_reason.as_deref().map(str::to_owned))
}

/// A follow and the background commands of a worktree's chat. A refused delete has stopped the
/// commands and lets the follow go on; a delete ends both.
#[test]
fn a_worktrees_background_command_and_follow_end_with_it_and_its_git_watch_closes() {
    let mut app = launch_with_repository("ask");
    let (id, folder) = make_worktree(&mut app, "feature/follow");
    let mut chat_id = String::new();
    app.h.update(|s, _| {
        let chat = s.services.chats.create(NewChat { workspace_id: Some(id.clone()), ..NewChat::default() });
        chat_id = chat.expect("chat").get("id").and_then(Value::as_str).expect("chat id").to_owned();
    });
    let now = app.clock.now_ms();
    let followed = chat_id.clone();
    let mut app = app.relaunch_with(move |profile| {
        let dir = profile.paths.user_data.join("follow-through");
        std::fs::create_dir_all(&dir).expect("follow-through");
        let state = serde_json::json!({
            "version": 1,
            "checks": [],
            "follows": [{
                "version": 1, "chatId": followed, "host": "github.com", "repository": "example/repo", "number": 1,
                "url": "https://github.com/example/repo/pull/1", "startedBy": "person", "state": "following",
                "startedAt": now, "lastActivityAt": now, "nextCheckAt": now + 3_600_000,
                "noticesSent": 0, "readFailures": 0, "seenCommentIds": []
            }]
        });
        std::fs::write(dir.join("state.json"), state.to_string()).expect("state.json");
    });
    assert_eq!(follow_state(&app, &chat_id).0, "following");
    open_chat_in(&mut app, &id);
    app.wait_until("the worktree's repository is watched", |a| a.state().git_watch.watching() == Some(id.as_str()));

    let start = |app: &AppHarness, name: &str| {
        let command = format!("echo $$ > {name}; exec sleep 60");
        let input = StartJobInput {
            chat_id: &chat_id,
            workspace_id: &id,
            cwd: &folder,
            command: &command,
            description: None,
            env: Vec::new(),
            stop_when_chat_settles: false,
        };
        app.state().services.background_jobs.start(input).expect("the job starts")
    };
    drop(start(&app, "first.pid"));
    app.wait_until("the first job", |_| pid_in(&folder.join("first.pid")).is_some());
    let first = pid_in(&folder.join("first.pid")).expect("pid");

    // Files Git ignores make Delete refuse, after everything in the folder was stopped.
    std::fs::write(folder.join(".gitignore"), "keep.local\n").expect(".gitignore");
    std::fs::write(folder.join("keep.local"), "keep me").expect("keep.local");
    let deleted = id.clone();
    let refused = off_the_window(&mut app, move |worktrees| worktrees.remove(None, &deleted, None));
    let refused = refused.expect_err("ignored files").message;
    assert!(refused.to_ascii_lowercase().contains("ignored files"), "{refused}");
    assert!(!alive(first), "the command stopped before Delete looked at the folder");
    assert_eq!(follow_state(&app, &chat_id), ("following".to_owned(), None), "the follow goes on");

    drop(start(&app, "second.pid"));
    app.wait_until("the second job", |_| pid_in(&folder.join("second.pid")).is_some());
    let second = pid_in(&folder.join("second.pid")).expect("pid");
    std::fs::remove_file(folder.join("keep.local")).expect("the ignored file goes");
    delete(&mut app, &id);
    app.wait_until("its watch closes", |a| a.state().git_watch.watching() != Some(id.as_str()));
    assert!(!alive(second));
    assert!(!folder.exists());
    assert_eq!(follow_state(&app, &chat_id).1.as_deref(), Some("access-changed"));
}

/// Main leaves a background hook running in the folder it deletes; Aiden stops it.
#[test]
fn a_background_hook_in_a_worktree_stops_before_the_worktree_goes() {
    let mut app = launch_with_repository("ask");
    let log = hook_log(&app);
    let pid_file = app.root().join("async-hook.pid");
    let command = logging(&log, &format!("echo $$ > '{}'; exec sleep 60", pid_file.display()));
    save_setup_hook(&app, &command, true);
    let (id, folder) = make_worktree(&mut app, "feature/async-hook");
    app.wait_until("the background hook", |_| pid_in(&pid_file).is_some());
    let pid = pid_in(&pid_file).expect("pid");
    assert!(alive(pid), "it goes on after the worktree was set up");
    delete(&mut app, &id);
    assert!(!alive(pid), "the hook ended first");
    assert!(!folder.exists());
}

/// The reply that still works in the worktree ends its command as the worktree is deleted, and that
/// starts the person's PostToolUse hook. None may work in the folder any more.
#[test]
fn a_reply_that_ends_with_its_worktree_starts_no_background_hook_there() {
    let mut app = launch_with_repository("full");
    let (id, folder) = make_worktree(&mut app, "feature/live-reply");
    open_chat_in(&mut app, &id);
    let hooks = app.root().join("after-tool.pids");
    save_hook(&app, "PostToolUse", &long_running(&hooks), true);
    let run = |command: &str| ScriptedCall {
        name: "run_command".to_owned(),
        arguments: aiden_json::json!({ "command": command, "description": "Works on" })
            .as_object()
            .expect("object")
            .clone(),
    };
    let prompt = "Delete e2e: work in this worktree.";
    let calls = vec![run("true"), run("touch at-work; exec sleep 60")];
    let reply = ToolScenario { prompt: prompt.to_owned(), calls, final_text: "Done.".to_owned() };
    drop(app.provider.enqueue_tool_scenario(reply).expect("the reply"));
    app.send_with_button(prompt);
    app.wait_until("the hook of the first command and the second command", |_| {
        pids(&hooks).len() == 1 && folder.join("at-work").exists()
    });
    delete(&mut app, &id);
    assert!(!folder.exists());
    let working = app.state().hooks.dispatcher().background_hook_count();
    assert_eq!(working, 0, "no hook works in the deleted folder: {:?}", pids(&hooks));
    assert!(pids(&hooks).into_iter().all(|pid| !alive(pid)));
}

/// A worktree made for a started chat that cannot move into it goes again, and what the person's
/// hooks still do there ends first (`child-chats-main.ts:97-101`).
#[test]
fn a_worktree_its_chat_never_moved_into_goes_only_after_its_background_hook() {
    let mut app = launch_with_repository("full");
    let (hooks, go_on) = (app.root().join("unused.pids"), app.root().join("go-on"));
    save_setup_hook(&app, &long_running(&hooks), true);
    // The setup that is waited for: the person deletes the empty chat meanwhile.
    let waits = format!("while [ ! -e '{}' ]; do sleep 0.05; done", go_on.display());
    save_setup_hook(&app, &waits, false);
    let before: Vec<String> = chat_ids(&app);
    let prompt = "Delete e2e: start a chat in its own worktree.";
    let arguments = aiden_json::json!({
        "action": "start",
        "chats": [{ "title": "Never starts", "task": "E2E never starts.", "workspace": "new_worktree" }]
    });
    let calls = vec![ScriptedCall {
        name: "child_chats".to_owned(),
        arguments: arguments.as_object().expect("object").clone(),
    }];
    let lead = ToolScenario { prompt: prompt.to_owned(), calls, final_text: "It did not start.".to_owned() };
    let lead = app.provider.enqueue_tool_scenario(lead).expect("the lead");
    app.send_with_button(prompt);
    app.wait_until("the background hook", |_| pids(&hooks).len() == 1);
    let pid = pids(&hooks)[0];
    let folder = made_worktree(&app).expect("the new worktree");
    let started = chat_ids(&app).into_iter().find(|id| !before.contains(id)).expect("the started chat");
    app.state().services.chats.remove(&started).expect("the person deletes it");
    std::fs::write(&go_on, "").expect("the setup goes on");
    app.wait_until("the unused worktree goes", |_| !folder.exists());
    assert!(!alive(pid), "the hook ended before its folder went");
    app.wait_until("the lead's answer", |_| lead.state().completed);
    assert!(made_worktree(&app).is_none(), "its record goes too");
}

fn chat_ids(app: &AppHarness) -> Vec<String> {
    let chats = app.state().services.chats.list(None).expect("chats");
    chats.iter().filter_map(|chat| chat.get("id").and_then(Value::as_str)).map(str::to_owned).collect()
}

/// The folder of the profile's managed worktree, if it has one.
fn made_worktree(app: &AppHarness) -> Option<PathBuf> {
    let workspaces = app.state().services.stores.list_workspaces().expect("workspaces");
    let made = workspaces.iter().find(|workspace| workspace.get("managedWorktree").is_some())?;
    made.get("folderPath").and_then(Value::as_str).map(PathBuf::from)
}

/// The dev server design mode runs in a worktree, the canvas and the chat's access to its files.
#[test]
fn a_worktrees_design_app_canvas_and_grant_go_with_it() {
    let mut app = helpers::launch(&[]);
    let repository = app.workspace_dir().to_path_buf();
    seed_app(&repository, "node server.mjs", None);
    git(&repository, &["init", "-q", "-b", "main"]);
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "-q", "-m", "The app"]);
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    app.resize((1440.0, 900.0));
    let (id, folder) = make_worktree(&mut app, "feature/design");
    seed_app(&folder, "node server.mjs", None);
    open_chat_in(&mut app, &id);
    send_first_message(&mut app, "Design the landing page");
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    slash(&mut app, "/design");
    app.wait_until("the design canvas", |a| canvas(a).is_some());
    let origin = allow_and_run(&mut app, &chat_id);
    assert!(answers(&origin));

    let design = Arc::clone(&app.state().services.design);
    let root = design.grants.issue(&chat_id, &folder.to_string_lossy());
    assert!(design.grants.resolve(&root).is_some());
    let canvas_file = app.paths().user_data.join("design-canvases").join(format!("{id}.json"));
    app.wait_until("the canvas is saved", |_| canvas_file.is_file());

    delete(&mut app, &id);
    assert!(!answers(&origin), "the dev server stopped before its folder went");
    assert!(!folder.exists());
    assert!(design.grants.resolve(&root).is_none(), "the chat's design grant is revoked");
    assert!(!canvas_file.exists(), "the canvas goes with the workspace");
}

/// Aiden ended between the folder's removal and the record's: the next launch finishes the deletion,
/// the design canvas included.
#[test]
fn a_launch_that_finishes_a_deletion_removes_the_design_canvas_too() {
    let mut app = launch_with_repository("ask");
    let (id, folder) = make_worktree(&mut app, "feature/interrupted");
    let record = app.state().services.stores.get_workspace(&id).expect("read").expect("record");
    let managed = ManagedWorktreeRecord::from_workspace(&record).expect("managed");
    let service = Arc::clone(&app.state().services.git);
    let canvas_name = format!("{id}.json");
    let app = app.relaunch_with(move |profile| {
        let canvases = profile.paths.user_data.join("design-canvases");
        std::fs::create_dir_all(&canvases).expect("canvases");
        std::fs::write(canvases.join(&canvas_name), "{}").expect("a canvas");
        let deleted = service.delete_managed_worktree(
            &managed.repository_path,
            &managed.worktree_path,
            &managed.branch,
            managed.created_from_head.as_deref().unwrap_or_default(),
            managed.worktree_git_dir.as_deref(),
            managed.ownership_token.as_deref(),
            managed.worktree_device,
            managed.worktree_inode,
            true,
            None,
        );
        assert!(deleted.is_ok(), "the folder goes; its journal stays");
    });
    assert!(!folder.exists());
    assert!(app.state().services.stores.get_workspace(&id).expect("read").is_none(), "the record is gone");
    assert!(!app.paths().user_data.join("design-canvases").join(format!("{id}.json")).exists());
}

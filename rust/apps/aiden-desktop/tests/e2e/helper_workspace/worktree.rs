//! A helper never works in a folder that is no longer the worktree Aiden made
//! (`validateWorkspaceForRun`, `subagent-foreground-persistence-v2.ts:888-906`, over
//! `assertManagedWorktreeAdmission`).

use std::path::{Path, PathBuf};

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, ToolScenarioHandle};
use aiden_json::Value;

use super::{allow_button, call, script, write_file};
use crate::follow_through_lifecycle::{alive, off_the_window};
use crate::managed_worktree::setup_hooks::{
    git, hook_log, launch_with_repository, logging, long_running, pids, runs, save_setup_hook, worktree_on,
};

const WORKER: &str = "E2E helper in a worktree";

/// Sets the folder aside and puts an ordinary one in its place.
fn replace(folder: &Path) {
    let aside = folder.with_file_name(format!("{}-aside", folder.file_name().expect("name").to_string_lossy()));
    std::fs::rename(folder, aside).expect("set aside");
    std::fs::create_dir(folder).expect("an ordinary folder");
}

/// Starts a foreground implementer in the open chat and waits for its first card.
fn start_worker(app: &mut AppHarness, calls: Vec<aiden_e2e::ScriptedCall>, worktree: &str) -> ToolScenarioHandle {
    let child = script(app, WORKER, calls, "Done.");
    let prompt = "Worktree helper: hand this over.";
    let arguments = aiden_json::json!({
        "execution": "foreground",
        "capabilities": { "workspaceRead": true, "workspaceWrite": true, "shell": true, "web": false, "mcp": [] },
        "tasks": [{
            "role": "implementer", "label": "Worker", "task": WORKER, "acceptance": "none",
            "worktree": { "mode": worktree }
        }]
    });
    script(app, prompt, vec![call("subagent", arguments)], "The lead is done.");
    app.send_with_button(prompt);
    app.wait_until("the helper's card", |a| allow_button(a).is_some());
    child
}

/// Allows every card until the lead has its answer.
fn finish(app: &mut AppHarness) {
    loop {
        app.wait_until("a card or the end", |a| {
            allow_button(a).is_some() || a.has_text_containing("The lead is done.")
        });
        let Some(label) = allow_button(app) else { return };
        app.click_button(label);
        app.pump();
    }
}

fn open_worktree_chat(app: &mut AppHarness, branch: &str) -> PathBuf {
    let name = branch.to_owned();
    let created = off_the_window(app, move |worktrees| {
        worktrees.create(None, E2E_WORKSPACE_ID, &name, None).expect("the worktree")
    });
    let id = created.get("id").and_then(Value::as_str).expect("id").to_owned();
    app.h.update(|s, _| {
        s.reload_workspaces();
        s.new_chat(Some(&id));
        s.sync();
    });
    app.pump();
    worktree_on(app, branch).expect("the saved worktree").1
}

/// The chat's own worktree was replaced while the helper's card waited: the allowed change and the
/// command after it are refused, and the folder that took its place stays as it is.
#[test]
fn a_helper_changes_nothing_in_a_folder_that_replaced_its_chats_worktree() {
    let mut app = launch_with_repository("ask");
    let folder = open_worktree_chat(&mut app, "feature/helper");
    let child = start_worker(
        &mut app,
        vec![
            write_file("note.md", "written by the helper\n"),
            call("run_command", aiden_json::json!({ "command": "touch command-ran" })),
        ],
        "none",
    );
    assert!(app.has_text("Worktree"), "the card says which worktree the helper changes");
    replace(&folder);
    finish(&mut app);
    let results = child.state().results;
    assert!(results.iter().any(|(name, _)| name == "write_file"), "{:?}", child.state());
    let left: Vec<_> = std::fs::read_dir(&folder).expect("the folder").flatten().map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "nothing was written: {left:?}; {results:?}");
}

/// The same for the worktree a helper was given for itself.
#[test]
fn a_helper_changes_nothing_in_a_folder_that_replaced_its_own_worktree() {
    let mut app = launch_with_repository("ask");
    let child = start_worker(&mut app, vec![write_file("note.md", "written by the helper\n")], "isolated");
    let listed = git(app.workspace_dir(), &["worktree", "list", "--porcelain"]);
    let main_folder = std::fs::canonicalize(app.workspace_dir()).expect("the repository");
    let own = listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .find(|path| std::fs::canonicalize(path).is_ok_and(|path| path != main_folder))
        .expect("the helper's worktree");
    replace(&own);
    finish(&mut app);
    let left: Vec<_> = std::fs::read_dir(&own).expect("the folder").flatten().map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "nothing was written: {left:?}; {:?}", child.state().results);
    assert!(!app.workspace_dir().join("note.md").exists());
}

/// Every helper worktree of a workspace is set up by the person's hooks (main sets up only the
/// first: its key for the hook run is the workspace alone, `agent-surface-hooks.ts:307`).
#[test]
fn each_helper_worktree_is_set_up_before_the_helper_works_in_it() {
    let mut app = launch_with_repository("full");
    let log = hook_log(&app);
    save_setup_hook(&app, &logging(&log, "echo ready > set-up.txt"), false);
    let command = || vec![call("run_command", aiden_json::json!({ "command": "cat set-up.txt" }))];
    let (first, second) = ("E2E first worktree helper", "E2E second worktree helper");
    let children = [script(&app, first, command(), "One."), script(&app, second, command(), "Two.")];
    let task = |label: &str, task: &str| {
        aiden_json::json!({
            "role": "implementer", "label": label, "task": task, "acceptance": "none", "worktree": { "mode": "isolated" }
        })
    };
    let arguments = aiden_json::json!({
        "execution": "foreground",
        "capabilities": { "workspaceRead": true, "workspaceWrite": true, "shell": true, "web": false, "mcp": [] },
        "tasks": [task("One", first), task("Two", second)]
    });
    let told = super::lead_turn(&mut app, "Worktree helpers: hand these over.", arguments);
    let told_hooks = runs(&log);
    assert_eq!(told_hooks.len(), 2, "one run for each worktree: {told_hooks:?}; {told}");
    assert_ne!(told_hooks[0]["worktree_path"], told_hooks[1]["worktree_path"]);
    for child in children {
        let state = child.state();
        let output = state.results.first().map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
        assert!(output.contains("ready"), "the helper finds what the hook made: {state:?}");
    }
}

/// A helper that changed nothing leaves no worktree. The background hook that still sets the worktree
/// up ends before the folder goes.
#[test]
fn a_helpers_unused_worktree_goes_only_after_its_background_hook() {
    let mut app = launch_with_repository("full");
    let hooks = app.root().join("helper-setup.pids");
    save_setup_hook(&app, &long_running(&hooks), true);
    let go_on = app.root().join("go-on");
    let waits = format!("while [ ! -e '{}' ]; do sleep 0.05; done; pwd", go_on.display());
    let child =
        script(&app, WORKER, vec![call("run_command", aiden_json::json!({ "command": waits }))], "Nothing to do.");
    let arguments = aiden_json::json!({
        "execution": "background",
        "tasks": [{ "role": "implementer", "label": "Idle worker", "task": WORKER, "acceptance": "none" }]
    });
    super::lead_turn(&mut app, "Worktree helper: nothing to do.", arguments);
    app.wait_until("the background hook", |_| pids(&hooks).len() == 1);
    let pid = pids(&hooks)[0];
    let listed = git(app.workspace_dir(), &["worktree", "list", "--porcelain"]);
    let own = listed.lines().filter_map(|line| line.strip_prefix("worktree ")).nth(1).map(PathBuf::from);
    let own = own.expect("the helper's own worktree");
    std::fs::write(&go_on, "").expect("the helper goes on");
    app.wait_until("the unused worktree goes", |_| !own.exists());
    assert!(!alive(pid), "the hook ended before its folder went");
    assert!(child.state().error.is_none(), "{:?}", child.state());
    let run = super::ended_run(&mut app, "Idle worker", &[]);
    assert_eq!(run.snapshot.state, aiden_subagents::wire::SubagentRunStateV2::Completed, "{:?}", run.snapshot);
}

//! The person's hooks do not outlive the app (`hook-service-main.ts:64-71`, `before-quit`).

use aiden_desktop::environment_ui::WorktreeForm;
use aiden_e2e::{ScriptedCall, ToolScenario};

use crate::follow_through_lifecycle::alive;
use crate::managed_worktree::setup_hooks::{launch_with_repository, long_running, pids, save_hook, save_setup_hook};

/// A new worktree's hooks: the one in the background and the one the window still waits for.
#[test]
fn the_hooks_that_set_up_a_worktree_end_with_the_app() {
    let mut app = launch_with_repository("ask");
    let (background, waited) = (app.root().join("background.pids"), app.root().join("waited.pids"));
    save_setup_hook(&app, &long_running(&background), true);
    save_setup_hook(&app, &long_running(&waited), false);
    app.h.update(|s, _| {
        s.create_worktree_from_branch("feature/quit", WorktreeForm::Menu);
    });
    app.wait_until("both hooks", |_| pids(&background).len() == 1 && pids(&waited).len() == 1);
    drop(app.relaunch_with(|_| {
        assert!(!alive(pids(&background)[0]), "the background hook ended before the app did");
        assert!(!alive(pids(&waited)[0]), "so did the one that was waited for");
    }));
}

/// The quit ends the reply's command, and that starts its PostToolUse hook once more.
#[test]
fn a_reply_the_quit_cut_off_leaves_no_background_hook_behind() {
    let mut app = launch_with_repository("full");
    let hooks = app.root().join("after-tool.pids");
    save_hook(&app, "PostToolUse", &long_running(&hooks), true);
    let run = |command: &str| ScriptedCall {
        name: "run_command".to_owned(),
        arguments: aiden_json::json!({ "command": command, "description": "Works on" })
            .as_object()
            .expect("object")
            .clone(),
    };
    let prompt = "Quit e2e: work until the app quits.";
    let calls = vec![run("true"), run("touch at-work; exec sleep 60")];
    let reply = ToolScenario { prompt: prompt.to_owned(), calls, final_text: "Done.".to_owned() };
    drop(app.provider.enqueue_tool_scenario(reply).expect("the reply"));
    app.send_with_button(prompt);
    let at_work = app.workspace_dir().join("at-work");
    app.wait_until("the hook of the first command and the second command", |_| {
        pids(&hooks).len() == 1 && at_work.exists()
    });
    let dispatcher = app.state().hooks.dispatcher().clone();
    drop(app.relaunch_with(|_| {
        assert!(pids(&hooks).into_iter().all(|pid| !alive(pid)), "{:?}", pids(&hooks));
        assert_eq!(dispatcher.background_hook_count(), 0);
    }));
}

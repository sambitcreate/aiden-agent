//! rust-only: the person's WorktreeSetup hooks run in every new worktree Aiden makes, whoever asked
//! for it, and only once they are approved (`runWorktreeSetupHooksWithResult` behind
//! `workspace-worktree-application-service-main.ts` and `background-subagent-main.ts`).

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::environment_ui::WorktreeForm;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_WORKSPACE_ID, Options, ScriptedCall, ToolScenario};
use aiden_json::Value;

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt")
}

/// Where a test hook writes what it was told, outside every checkout.
pub(crate) fn hook_log(app: &AppHarness) -> PathBuf {
    app.root().join("worktree-setup.log")
}

/// A hook command that logs its input, one line for each run, and then runs `then`.
pub(crate) fn logging(log: &Path, then: &str) -> String {
    format!("{{ tr -d '\\n'; echo; }} >> '{}'; {then}", log.display())
}

/// A hook the owner added, which is approved with that. A background one is not waited for.
pub(crate) fn save_setup_hook(app: &AppHarness, command: &str, background: bool) {
    save_hook(app, "WorktreeSetup", command, background);
}

/// [`save_setup_hook`] for any event.
pub(crate) fn save_hook(app: &AppHarness, event: &str, command: &str, background: bool) {
    let saved = runtime().block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: event.to_owned(),
        matcher: None,
        handler: Some(serde_json::json!({ "type": "command", "command": command, "async": background })),
        name: Some("Set up".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(saved.is_ok(), "the owner's hook saves");
}

/// A hook command that writes its process id to `file`, one line for each run, and then works on for
/// much longer than a test takes.
pub(crate) fn long_running(file: &Path) -> String {
    format!("echo $$ >> '{}'; exec sleep 300", file.display())
}

/// The processes that wrote their id to `file`.
pub(crate) fn pids(file: &Path) -> Vec<u32> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines().filter_map(|line| line.trim().parse().ok()).collect()
}

/// What each run so far was told.
pub(crate) fn runs(log: &Path) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines().map(|line| serde_json::from_str(line).expect("the hook's input")).collect()
}

/// The saved worktree on `branch`: its workspace id and folder.
pub(crate) fn worktree_on(app: &AppHarness, branch: &str) -> Option<(String, PathBuf)> {
    app.state().services.stores.list_workspaces().ok()?.into_iter().find_map(|workspace| {
        let managed = workspace.get("managedWorktree")?;
        (managed.get("branch").and_then(Value::as_str) == Some(branch)).then(|| {
            let text = |key: &str| workspace.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            (text("id"), PathBuf::from(text("folderPath")))
        })
    })
}

/// A repository in the workspace and one answered message, with the sidebar's Git state read again.
pub(crate) fn launch_with_repository(permission: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission(permission),
    );
    let repository = app.workspace_dir().to_path_buf();
    git(&repository, &["init", "-q", "-b", "main"]);
    git(&repository, &["commit", "-q", "--allow-empty", "-m", "Initial commit"]);
    app.finish_lm_studio_onboarding();
    app.send("Start the session");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    app.wait_until("the turn settles", |a| a.button("Stop generating").is_none());
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    app
}

fn assert_told_of(told: &serde_json::Value, app: &AppHarness, branch: &str) {
    let (_, folder) = worktree_on(app, branch).expect("the saved worktree");
    let canonical = |path: &Path| std::fs::canonicalize(path).expect("the folder");
    let path = |key: &str| canonical(Path::new(told[key].as_str().unwrap_or_default()));
    assert_eq!(told["branch"], branch);
    assert_eq!(path("worktree_path"), canonical(&folder));
    assert_eq!(path("cwd"), canonical(&folder), "it runs in the new worktree");
    assert_eq!(path("source_root"), canonical(app.workspace_dir()));
}

/// A repository's own hook is someone else's code until the person approves it.
#[test]
fn a_repository_hook_sets_up_a_slash_worktree_only_once_it_is_approved() {
    let mut app = launch_with_repository("ask");
    let log = hook_log(&app);
    let hooks = app.workspace_dir().join(".aiden").join("hooks.json");
    std::fs::create_dir_all(hooks.parent().unwrap()).unwrap();
    let command = logging(&log, "true");
    let file = serde_json::json!({
        "hooks": { "WorktreeSetup": [{ "hooks": [{ "type": "command", "command": command }] }] }
    });
    std::fs::write(&hooks, file.to_string()).unwrap();

    app.send("/worktree feature/not-approved");
    app.wait_until("the first worktree", |a| {
        a.state().live_toasts().iter().any(|toast| toast == "Isolated worktree created")
    });
    assert!(worktree_on(&app, "feature/not-approved").is_some());
    assert!(runs(&log).is_empty(), "an unapproved hook never runs: {:?}", runs(&log));

    let scopes =
        [aiden_hooks::HookScope::Workspace { workspace_root: app.workspace_dir().to_string_lossy().into_owned() }];
    let service = app.state().hooks.clone();
    let rt = runtime();
    let listed = rt.block_on(service.list_hooks(Some(&scopes))).expect("hooks").hooks;
    let hook = listed.iter().find(|hook| hook.handler.command == command).expect("the repository's hook");
    rt.block_on(service.approve_digest(&hook.id, &hook.digest)).expect("approve");

    // The first worktree opened in a new chat; the approved hook belongs to the source project.
    app.h.update(|s, _| {
        s.new_chat(Some(E2E_WORKSPACE_ID));
        s.refresh_workspace_git_probe();
        let opened = s.create_worktree_from_branch("feature/approved", WorktreeForm::Menu);
        assert_eq!(opened, Some(false), "the worktree opens once its hooks are done");
        assert!(s.environment_ui.git_busy);
        s.sync();
    });
    app.wait_until("the worktree opens", |a| {
        let id = worktree_on(a, "feature/approved").map(|(id, _)| id);
        !a.state().environment_ui.git_busy && a.state().composer_snap.active_workspace_id == id
    });
    let told = runs(&log);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_told_of(&told[0], &app, "feature/approved");
}

/// The first message in a new worktree waits for its setup, and a hook that fails costs nothing: the
/// worktree stays and the message is answered in it.
#[test]
fn a_first_message_waits_for_its_worktrees_hooks_and_survives_one_that_fails() {
    let mut app = launch_with_repository("ask");
    let log = hook_log(&app);
    save_setup_hook(&app, &logging(&log, "echo ready > set-up.txt; exit 1"), false);

    app.h.update(|s, _| {
        s.new_chat(Some(E2E_WORKSPACE_ID));
        s.refresh_workspace_git_probe();
        aiden_desktop::worktree_send::select_new_worktree(s);
    });
    app.wait_until("the base branch is known", |a| {
        a.has_text("A new worktree from main will be created when you send")
    });
    let before = app.provider.requests().len();
    app.send("Fix the login bug");
    app.wait_until("the hook ran", |_| !runs(&log).is_empty());
    app.wait_until("the message is answered", |a| {
        a.provider.requests().len() > before
            && a.button("Stop generating").is_none()
            && a.has_text_containing(E2E_ASSISTANT_RESPONSE)
    });
    let told = runs(&log);
    assert_eq!(told.len(), 1, "{told:?}");
    let branch = told[0]["branch"].as_str().expect("branch").to_owned();
    assert_told_of(&told[0], &app, &branch);
    let (id, folder) = worktree_on(&app, &branch).expect("the worktree stays");
    assert_eq!(std::fs::read_to_string(folder.join("set-up.txt")).unwrap(), "ready\n");
    assert_eq!(app.state().composer_snap.active_workspace_id, Some(id));
}

/// A chat an agent starts in its own worktree has it set up before it works there.
#[test]
fn a_started_chats_worktree_is_set_up() {
    let mut app = launch_with_repository("full");
    let log = hook_log(&app);
    save_setup_hook(&app, &logging(&log, "true"), false);
    let task = "E2E started chat in a worktree: check the tests.";
    let started = ToolScenario { prompt: task.to_owned(), calls: vec![], final_text: "All pass.".to_owned() };
    let started = app.provider.enqueue_tool_scenario(started).expect("the started chat");
    let prompt = "Worktree e2e: check the tests in a chat of its own.";
    let arguments = aiden_json::json!({
        "action": "start",
        "chats": [{ "title": "Run tests", "task": task, "workspace": "new_worktree" }]
    });
    let lead = ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall {
            name: "child_chats".to_owned(),
            arguments: arguments.as_object().expect("object").clone(),
        }],
        final_text: "Started it.".to_owned(),
    };
    let lead = app.provider.enqueue_tool_scenario(lead).expect("the lead");
    app.send(prompt);
    app.wait_until("the started chat answers", |_| started.state().completed);
    assert!(lead.state().error.is_none(), "{:?}", lead.state().error);
    let told = runs(&log);
    assert_eq!(told.len(), 1, "{told:?}; {:?}", lead.state().results);
    let branch = told[0]["branch"].as_str().expect("branch").to_owned();
    assert_told_of(&told[0], &app, &branch);
}

/// A hook that still works in a worktree stops before the worktree is deleted.
#[test]
fn deleting_a_worktree_stops_the_hook_that_still_sets_it_up() {
    let mut app = launch_with_repository("ask");
    let log = hook_log(&app);
    let pid_file = app.root().join("hook.pid");
    let command = logging(&log, &format!("echo $$ > '{}'; exec sleep 60", pid_file.display()));
    save_setup_hook(&app, &command, false);
    app.send("/worktree feature/slow");
    app.wait_until("the hook is at work", |_| {
        std::fs::read_to_string(&pid_file).is_ok_and(|pid| pid.trim().parse::<u32>().is_ok())
    });
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(crate::follow_through_lifecycle::alive(pid));
    assert_eq!(app.state().composer.edit.text, "", "the command was carried out");
    let (id, folder) = worktree_on(&app, "feature/slow").expect("the worktree");
    app.h.update(|s, _| {
        aiden_desktop::worktree_delete::remove(s, &id, false).expect("delete");
    });
    assert!(!crate::follow_through_lifecycle::alive(pid), "the hook ended first");
    assert!(!folder.exists());
    app.wait_until("the window is free again", |a| !a.state().environment_ui.git_busy);
    assert_ne!(app.state().composer_snap.active_workspace_id, Some(id), "a deleted worktree does not open");
}

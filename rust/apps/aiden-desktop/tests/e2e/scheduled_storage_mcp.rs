//! End-to-end desktop tests for G-sched:
//! - Settings → Storage (real profile scan + review + cleanup)
//! - Settings → Connections → Apps using Aiden (real loopback `/mcp` server + token + revoke)
//! - Settings → Scheduled tasks & ScheduledViewHost persistence (`schedules.json`)

use aiden_core::Clock as _;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::{ScheduledSettingsHost, ScheduledViewHost};
use aiden_worktrees::git_remover::remove_directory;

use crate::terminal::hosting::{app_executable, is_running, open_terminal, run, show_workspace};

#[test]
fn settings_storage_measures_profile_and_reviews_cleanup() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Storage E2E workspace"));
    app.finish_lm_studio_onboarding();

    // NOTE R-sched-C: a real log in the scratch profile, cleared through the React copy
    // (`storage-settings.tsx`): "Clear…" opens "Clear logs and diagnostics?" and "Clear logs" runs it.
    let logs_dir = app.paths().user_data.join("logs");
    std::fs::create_dir_all(&logs_dir).expect("create logs dir");
    // One of Aiden's own log names: Clear logs removes what Aiden wrote, never other files.
    let log_file = logs_dir.join("subagent-runtime.log");
    let foreign_file = logs_dir.join("not-aiden.txt");
    std::fs::write(&foreign_file, "kept").expect("write a file Aiden does not own");
    std::fs::write(&log_file, "a".repeat(64 * 1024)).expect("write log file");

    open_storage(&mut app);
    app.wait_until("the measured logs", |a| a.role("group", "Logs and diagnostics").is_some());
    storage_snap(&mut app, "storage-ready-logs");
    app.click_button("Clear…");
    app.wait_until("the logs review", |a| a.has_text("Clear logs and diagnostics?"));
    app.click_button("Clear logs");
    app.wait_until("the cleanup outcome", |a| a.has_text_containing("Freed "));
    assert!(!log_file.exists(), "Clear logs removes Aiden's log file");
    assert!(foreign_file.exists(), "Clear logs leaves files Aiden did not write");
}

/// "Clear it through the live store so pending debounced writes cannot recreate what this just
/// reported as freed" (storage-usage-main.ts:132): an open terminal writes only what comes after.
#[test]
fn cleared_terminal_output_stays_gone_while_its_terminal_goes_on() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    open_terminal(&mut app);
    run(&mut app, "echo secret-$((40 + 2))", "secret-42");
    let history = aiden_desktop::terminal::history_file_path(&app.paths().user_data, aiden_e2e::E2E_WORKSPACE_ID);
    let written = |history: &std::path::Path| std::fs::read_to_string(history).unwrap_or_default();
    app.wait_until("the saved output", |_| written(&history).contains("secret-42"));

    open_storage(&mut app);
    app.click_button("Clear…");
    app.wait_until("the logs review", |a| a.has_text("Clear logs and diagnostics?"));
    app.click_button("Clear logs");
    app.wait_until("the cleanup outcome", |a| a.has_text_containing("Freed "));
    assert!(!written(&history).contains("secret-42"));

    app.h.update(|s, _| s.terminal.panes[0].write_input(b"echo later-$((50 + 1))\n"));
    app.wait_until("the new output", |_| written(&history).contains("later-51"));
    assert!(!written(&history).contains("secret-42"), "{}", written(&history));
}

/// Offscreen screenshot for review when `AIDEN_SNAP_DIR` is set; a no-op otherwise.
fn storage_snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        drop(std::fs::create_dir_all(&dir));
        // Let the page's and any overlay's motion finish before the capture.
        for _ in 0..400 {
            app.pump();
        }
        app.h.settle();
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

/// Settings → Storage, once its first measurement has landed (no scan before the page opens).
pub(crate) fn open_storage(app: &mut AppHarness) {
    assert!(!app.state().storage_measured(), "nothing is measured before Storage opens");
    app.wait_for_toasts_to_clear();
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Storage);
    app.wait_until("the measured total", |a| {
        a.has_text("used by Aiden") && a.state().storage_measured() && a.button("Measure again").is_some()
    });
}

fn git(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=Aiden E2E", "-c", "user.email=e2e@example.invalid", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A worktree Aiden made on branch `aiden/<name>`, saved as a workspace the way New worktree saves
/// one. Clean-up deletes it through the worktree service (`storage-usage-main.ts:88`), which refuses a
/// folder without Aiden's own marks (`git.ts`, "no verifiable Aiden ownership marker").
pub(crate) fn seed_managed_worktree(
    app: &mut AppHarness,
    repo: &std::path::Path,
    name: &str,
) -> (String, std::path::PathBuf) {
    let root = app.paths().user_data.join("worktrees");
    std::fs::create_dir_all(&root).expect("create worktrees root");
    let branch = format!("aiden/{name}");
    let made = app
        .state()
        .services
        .git
        .create_managed_worktree(repo, &root, &branch, None)
        .unwrap_or_else(|error| panic!("create {name}: {}", error.message));
    let id = format!("storage-worktree-{name}");
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    let workspace = aiden_json::json!({
        "id": id.as_str(),
        "name": name,
        "folderPath": text(&made.workspace_path),
        "permission": "full",
        "createdAt": app.state().now() as f64,
        "managedWorktree": {
            "repositoryPath": text(&made.repository_path),
            "worktreePath": text(&made.path),
            "branch": branch.as_str(),
            "createdFromHead": made.created_from_head.as_str(),
            "worktreeGitDir": text(&made.worktree_git_dir),
            "ownershipToken": made.ownership_token.as_str(),
            "worktreeDevice": made.worktree_device as f64,
            "worktreeInode": made.worktree_inode as f64,
        },
    });
    app.state().services.stores.save_workspace(&workspace, None).expect("save the worktree workspace");
    (id, made.path)
}

fn chat_ids(app: &AppHarness) -> Vec<String> {
    let index = app.paths().user_data.join("chats").join("index.json");
    aiden_e2e::read_optional_json(&index)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|e| e.get("botId").is_none())
        .filter_map(|e| e.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
        .collect()
}

/// A repository pushed to a remote, so a clean worktree has nothing unpushed.
pub(crate) fn pushed_repository(app: &AppHarness) -> std::path::PathBuf {
    let root = app.root().join("storage-git");
    let (remote, repo) = (root.join("remote.git"), root.join("repo"));
    std::fs::create_dir_all(&repo).expect("create repo");
    git(&root, &["init", "--bare", &remote.to_string_lossy()]);
    git(&repo, &["init"]);
    std::fs::write(repo.join("README.md"), "storage e2e\n").expect("write readme");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    git(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(&repo, &["push", "-u", "origin", "main"]);
    repo
}

/// rust-only: main counts only the terminals a window shows (terminal.ts:1417), so a clean-up can
/// end shells that still run behind another workspace.
#[test]
fn storage_keeps_a_worktree_whose_terminal_runs_out_of_sight() {
    let options = Options::default().with_workspace("Website").with_executable(app_executable());
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let repo = pushed_repository(&app);
    let (worktree, _) = seed_managed_worktree(&mut app, &repo, "in-use");
    app.h.update(|s, _| s.reload_workspaces());
    show_workspace(&mut app, &worktree);
    let shell = open_terminal(&mut app);
    show_workspace(&mut app, aiden_e2e::E2E_WORKSPACE_ID);
    app.wait_until("the drawer to close", |a| a.state().terminal.panes.is_empty());
    assert!(is_running(shell));

    open_storage(&mut app);
    app.wait_until("the reason it is kept", |a| a.has_text_containing("A terminal is open in it"));
    assert!(app.button("Remove in-use").is_none(), "it cannot be removed");
}

/// rust-only: which workspaces the last app's terminals belong to is known only once they arrive.
#[test]
fn storage_keeps_every_worktree_while_terminals_may_still_arrive() {
    let options = Options::default().with_workspace("Website").with_executable(app_executable());
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let repo = pushed_repository(&app);
    seed_managed_worktree(&mut app, &repo, "maybe-in-use");
    let sockets = tempfile::Builder::new().prefix("aiden").tempdir_in("/tmp").expect("tempdir");
    let mut helper = None;
    let mut app = app.relaunch_with(|profile| {
        helper = Some(leave_a_silent_helper(&profile.paths.user_data, sockets.path()));
    });
    app.h.update(|s, _| s.reload_workspaces());
    open_storage(&mut app);
    app.wait_until("the reason it is kept", |a| a.has_text_containing("A terminal is open in it"));
    assert!(app.button("Remove maybe-in-use").is_none(), "it cannot be removed");
    let mut helper = helper.expect("the helper");
    drop(helper.stdin.take());
    helper.wait().expect("the helper ends");
}

/// Aiden's own Git, with `remove` in place of what takes a worktree's folder away.
fn remove_directories_with(
    app: &mut AppHarness,
    remove: impl Fn(&aiden_git::managed::RemovalRequest<'_>) -> Result<(), aiden_git::managed::ManagedRemoverError>
    + Send
    + Sync
    + 'static,
) {
    app.h.update(|s, _| {
        let git = aiden_desktop::workspace_folder::git_service_from_env(&s.env);
        s.services.git = std::sync::Arc::new(git.with_worktree_directory_remover(std::sync::Arc::new(remove)));
    });
}

/// rust-only: a large worktree takes its time to go. In main the window is another process
/// (`storage-usage-main.ts:88`), so the person goes on meanwhile.
#[test]
fn the_window_goes_on_while_storage_removes_a_worktree() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let repo = pushed_repository(&app);
    let (id, folder) = seed_managed_worktree(&mut app, &repo, "large");
    app.h.update(|s, _| s.reload_workspaces());
    app.clock.advance(20 * 24 * 60 * 60 * 1_000);
    open_storage(&mut app);
    app.wait_until("the idle worktree", |a| a.button("Remove large").is_some());
    app.click_button("Remove large");
    app.wait_until("the review", |a| a.starting_with("button", "Remove 1 \u{b7} ").is_some());
    // Git sets the folder aside before its files go, then its own record of the worktree.
    let set_aside = std::sync::Arc::new(std::sync::OnceLock::new());
    let (go_on, held) = std::sync::mpsc::channel::<()>();
    let (began, held) = (std::sync::Arc::clone(&set_aside), std::sync::Mutex::new(held));
    remove_directories_with(&mut app, move |request| {
        began.get_or_init(|| request.path.to_path_buf());
        // A window that waits for this fails its test instead of hanging it.
        held.lock().expect("the gate").recv_timeout(std::time::Duration::from_secs(20)).ok();
        remove_directory(request)
    });
    app.click_starting("button", "Remove 1 \u{b7} ");
    app.wait_until("the removal", |_| set_aside.get().is_some());
    app.wait_until("the window says so", |a| a.has_text("Removing\u{2026}"));
    let known = |app: &AppHarness| app.state().services.stores.get_workspace(&id).expect("workspaces").is_some();
    let files = set_aside.get().expect("the folder that goes");
    assert!(known(&app) && files.exists(), "it is still being removed while the window draws");
    drop(go_on);
    app.wait_until("the worktree to go", |app| !known(app) && !folder.exists() && !files.exists());
}

/// rust-only: a clean-up that stops half-way (a quit, a crash, a stuck disk) is finished at the next
/// launch, as the sidebar's own delete is: no half-deleted folder and no project without files stay.
#[test]
fn a_storage_removal_stopped_half_way_is_finished_at_the_next_launch() {
    use aiden_worktrees::remover::native::{PauseAction, with_pauses};
    let mut app = AppHarness::launch(Options::default().with_workspace("Website"));
    app.finish_lm_studio_onboarding();
    let repo = pushed_repository(&app);
    std::fs::write(repo.join("SECOND.md"), "second\n").expect("second file");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "second"]);
    git(&repo, &["push"]);
    let (id, folder) = seed_managed_worktree(&mut app, &repo, "stopped");
    app.h.update(|s, _| s.reload_workspaces());
    app.clock.advance(20 * 24 * 60 * 60 * 1_000);
    open_storage(&mut app);
    app.wait_until("the idle worktree", |a| a.button("Remove stopped").is_some());
    app.click_button("Remove stopped");
    app.wait_until("the review", |a| a.starting_with("button", "Remove 1 \u{b7} ").is_some());
    remove_directories_with(&mut app, |request| {
        let stop_after_the_first = |pause: &str, entry: &str| match (pause, entry) {
            ("AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK", "README.md") => PauseAction::Kill,
            _ => PauseAction::Continue,
        };
        with_pauses(stop_after_the_first, || remove_directory(request))
    });
    app.click_starting("button", "Remove 1 \u{b7} ");
    app.wait_until("the outcome", |a| a.has_text_containing("It remains quarantined for retry."));
    let known = |app: &AppHarness| app.state().services.stores.get_workspace(&id).expect("workspaces").is_some();
    assert!(known(&app), "the worktree is still known, so the deletion can be finished");
    let left = || -> Vec<String> {
        let entries = std::fs::read_dir(folder.parent().expect("its parent")).expect("worktrees").flatten();
        entries.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
    };
    assert!(left().iter().any(|name| name.starts_with(".aiden-")), "{:?}", left());

    let app = app.relaunch();
    assert!(!known(&app), "{:?}", left());
    assert_eq!(left(), Vec::<String>::new());
}

/// What an app leaves when it restarts for an update, with a helper that runs but does not answer.
/// It ends with its stdin.
fn leave_a_silent_helper(user_data: &std::path::Path, sockets: &std::path::Path) -> std::process::Child {
    use aiden_terminal::helper::protocol::{IMPLEMENTATION, PROTOCOL_VERSION, REVISION};
    use std::os::unix::fs::PermissionsExt as _;
    let private = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("permissions");
    };
    let root = user_data.join("pty-helper");
    let folder = root.join("44444444-4444-4444-8444-444444444444");
    std::fs::create_dir_all(&folder).expect("the helper's folder");
    [root.as_path(), &folder, sockets].into_iter().for_each(|path| private(path, 0o700));
    let socket = sockets.join("pty.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("socket"));
    let mut helper = std::process::Command::new("/bin/sh");
    helper.args(["-c", "read _", "aiden-pty", "--runtime-dir"]).arg(&folder).stdin(std::process::Stdio::piped());
    let helper = aiden_core::spawn_lock::spawn(&mut helper).expect("the helper");
    let registration = serde_json::json!({
        "instance_id": "i", "pid": helper.id(), "protocol": PROTOCOL_VERSION, "socket": socket, "token": "t",
        "features": [], "implementation": IMPLEMENTATION, "revision": REVISION,
    });
    let handoff = serde_json::json!({
        "version": 1, "directory": folder, "instanceId": "i", "ticket": "t",
        "expiresAt": aiden_core::SystemClock::new().now_ms() + 120_000,
    });
    for (path, value) in [(folder.join("service.json"), registration), (root.join("handoff.json"), handoff)] {
        std::fs::write(&path, value.to_string()).expect("write");
        private(&path, 0o600);
    }
    private(&socket, 0o600);
    helper
}

#[test]
fn settings_storage_cleans_idle_chats_and_worktrees_but_keeps_protected_and_changed_ones() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Storage cleanup workspace"));
    app.finish_lm_studio_onboarding();

    // A chat that will be idle, and some logs.
    app.send("Tell me about storage");
    app.wait_until("the reply", |a| a.state().turns.live.is_empty() && !chat_ids(a).is_empty());
    let chat_id = chat_ids(&app).into_iter().next().expect("the chat");
    let chat_file = app.paths().user_data.join("chats").join(format!("{chat_id}.json"));
    assert!(chat_file.exists());
    let logs_dir = app.paths().user_data.join("logs");
    std::fs::create_dir_all(&logs_dir).expect("create logs dir");
    std::fs::write(logs_dir.join("main.log"), "l".repeat(32 * 1024)).expect("write log");

    let repo = pushed_repository(&app);
    let (idle_id, idle_path) = seed_managed_worktree(&mut app, &repo, "idle-clean");
    let (changed_id, changed_path) = seed_managed_worktree(&mut app, &repo, "changes-later");
    let (dirty_id, dirty_path) = seed_managed_worktree(&mut app, &repo, "dirty");
    std::fs::write(idle_path.join("payload.bin"), vec![7_u8; 256 * 1024]).expect("payload");
    git(&idle_path, &["add", "."]);
    git(&idle_path, &["commit", "-m", "payload"]);
    git(&idle_path, &["push", "-u", "origin", "aiden/idle-clean"]);
    std::fs::write(dirty_path.join("work-in-progress.txt"), "unsaved work").expect("dirty file");
    app.h.update(|s, _| s.reload_workspaces());

    // Everything goes unused for longer than the 14-day window.
    // The app's clock only: animation frames do not need to run through 20 days.
    app.clock.advance(20 * 24 * 60 * 60 * 1_000);
    app.pump();

    open_storage(&mut app);
    app.wait_until("the measured worktrees", |a| {
        a.role("group", "Worktrees").is_some() && a.has_text("Largest worktrees")
    });
    // The dirty worktree is listed with its reason and never offered for removal.
    app.wait_until("the kept dirty worktree", |a| a.has_text_containing("Has changes not committed to Git"));
    assert!(app.button("Remove dirty").is_none(), "a protected worktree has no Remove button");
    assert!(app.button("Remove idle-clean").is_some(), "an idle clean worktree can be removed alone");
    storage_snap(&mut app, "storage-ready");

    // Review unused worktrees: both clean ones are listed, the dirty one is kept.
    app.click_button("Review…");
    app.wait_until("the worktree review", |a| a.has_text("Remove unused worktrees?"));
    assert!(app.has_text("Kept (1)"), "the dirty worktree is kept");
    assert!(app.starting_with("button", "Remove 2 \u{b7} ").is_some(), "both idle worktrees are offered");
    storage_snap(&mut app, "storage-review");

    // A change lands in one of them after the review and before Remove: the recheck keeps it.
    std::fs::write(changed_path.join("new-notes.txt"), "written after the review").expect("late change");
    app.click_starting("button", "Remove 2 \u{b7} ");
    app.wait_until("the cleanup outcome", |a| a.has_text_containing("1 item was kept or could not be removed."));

    assert!(!idle_path.exists(), "the idle clean worktree is removed");
    assert!(changed_path.join("new-notes.txt").exists(), "a worktree changed after the review is not deleted");
    assert!(dirty_path.join("work-in-progress.txt").exists(), "the protected dirty worktree survives");
    let ids: Vec<String> = app
        .state()
        .services
        .stores
        .list_workspaces()
        .expect("workspaces")
        .iter()
        .filter_map(|w| w.get("id").and_then(aiden_json::Value::as_str).map(str::to_owned))
        .collect();
    assert!(!ids.contains(&idle_id), "the removed worktree's workspace is gone: {ids:?}");
    assert!(ids.contains(&changed_id) && ids.contains(&dirty_id), "kept worktrees keep their workspaces: {ids:?}");

    // Delete the idle chat through its row: the chat application service removes it.
    app.wait_until("the refreshed page", |a| a.button("Measure again").is_some());
    let delete = app
        .starting_with("button", "Delete ")
        .and_then(|n| n.name().map(str::to_owned))
        .expect("the chat's Delete button");
    app.click_button(&delete);
    app.wait_until("the chat review", |a| a.has_text("Delete this chat?"));
    app.click_starting("button", "Delete \u{b7} ");
    app.wait_until("the chat is gone", |a| !chat_ids(a).contains(&chat_id));
    assert!(!chat_file.exists(), "the chat's file is deleted");
}

#[test]
fn settings_connections_apps_using_aiden_starts_loopback_mcp_and_issues_token() {
    let _mcp_ports = aiden_e2e::hold_mcp_port_range();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    app.click_button("Settings");
    app.click_button("Connections");
    app.click_role("tab", "Apps using Aiden");
    app.pump();

    app.wait_until("Apps using Aiden off state", |a| a.has_text("Let apps use Aiden") && a.has_text("Off"));

    // Turn on the real loopback MCP server.
    app.h.click("aiden-mcp-enable-switch");
    app.pump();
    app.wait_until("MCP server listening on loopback port", |a| {
        a.has_text_containing("Listening on port ") && a.has_text("Address")
    });

    // Add an app and verify one-time token + Claude Code / Codex commands appear.
    // NOTE R-sched-B: the React dialogs (`aiden-mcp-settings.tsx`): "Add an app", then "Connect {name}".
    app.h.click("aiden-mcp-add-app");
    app.pump();
    app.wait_until("Add app dialog", |a| a.has_text("Add an app"));
    app.h.focus("aiden-mcp-add-name");
    app.type_text("Claude Code");
    app.h.click("aiden-mcp-add-dialog-confirm");
    app.pump();
    app.wait_until("Connect Claude Code token dialog", |a| {
        a.has_text("Connect Claude Code")
            && a.has_text("Token")
            && a.has_text("Then add Aiden. Claude Code reads the token from that variable:")
            && a.has_text("Then add Aiden. Codex reads the token from that variable:")
    });

    app.h.click("aiden-mcp-credential-dialog-cancel");
    app.pump();
    app.wait_until("Connected app listed", |a| a.has_text("Claude Code") && !a.has_text("Connect Claude Code"));

    // Turn off the server cleanly.
    app.h.click("aiden-mcp-enable-switch");
    app.pump();
    app.wait_until("MCP server stopped", |a| a.has_text("Off"));
}

#[test]
fn settings_scheduled_tasks_and_schedule_store_persist() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ScheduledTasks);
    app.pump();

    app.wait_until("Scheduled tasks settings groups", |a| {
        a.has_text("Background execution") && a.has_text("Keep this computer awake while Aiden works")
    });

    // Exercise real ScheduleStore create -> pause -> resume through ScheduledViewHost.
    app.h.update(|s, _| {
        s.scheduled_open_new();
        s.scheduled_editor_set_name("Morning check".to_string());
        // NOTE R-sched-A2: an Ask Aiden task needs its prompt before Review (React's `valid`).
        s.scheduled_editor_set_prompt("Check overnight messages.".to_string());
        s.scheduled_editor_review();
        s.scheduled_editor_save();
    });
    app.pump();

    let tasks = app.h.state().scheduled_view_state().tasks.clone();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].name, "Morning check");
    assert!(tasks[0].enabled);

    let id = tasks[0].id.clone();
    app.h.update(|s, _| s.scheduled_pause_task(id.clone()));
    app.pump();
    assert!(!app.h.state().scheduled_view_state().tasks[0].enabled);

    app.h.update(|s, _| s.scheduled_resume_task(id.clone()));
    app.pump();
    assert!(app.h.state().scheduled_view_state().tasks[0].enabled);
    assert!(
        app.paths().user_data.join("schedules.json").is_file(),
        "schedules.json should be persisted in the profile dir"
    );
}

/// rust-only: the field starts from the saved zone (scheduled-tasks-settings.tsx:64-69), so visiting it
/// writes nothing
#[test]
fn visiting_the_default_timezone_keeps_the_saved_one() {
    use aiden_feature_scheduled::ScheduledSettingsHost as _;
    use aiden_feature_scheduled::settings_page::{NEW_TASK_DEFAULTS_KEY, TIMEZONE_KEY};
    const SAVED: &str = "Pacific/Chatham";
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.scheduled_settings_set_timezone(SAVED.to_owned());
    });
    let mut app = app.relaunch();
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ScheduledTasks);
    crate::open_settings_card(&mut app, NEW_TASK_DEFAULTS_KEY);
    app.wait_until("the saved zone", |a| {
        a.h.by_key(TIMEZONE_KEY).is_some() && a.state().scheduled_settings_state().timezone_edit.text == SAVED
    });
    let settings = app.paths().user_data.join("settings.json");
    let before = std::fs::read_to_string(&settings).unwrap();
    assert!(before.contains(SAVED), "{before}");
    app.h.focus(TIMEZONE_KEY);
    app.pump();
    app.h.focus("sched-enable");
    app.pump();
    assert!(!app.state().scheduled_settings_state().timezone_focused);
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), before);
}

// ── R-sched-A1: scheduled tasks run in the app ─────────────────────────────────────────────────

/// Saves a chat task through the Scheduled view's editor; returns its id and next fire time.
pub(crate) fn save_scheduled_task(app: &mut AppHarness, name: &str, prompt: &str) -> (String, i64) {
    let (name, prompt) = (name.to_owned(), prompt.to_owned());
    app.h.update(|s, _| {
        s.scheduled_open_new();
        s.scheduled_editor_set_name(name.clone());
        s.scheduled_editor_set_prompt(prompt.clone());
        s.scheduled_editor_review();
        s.scheduled_editor_save();
    });
    app.pump();
    let task = app
        .h
        .state()
        .scheduled_view_state()
        .tasks
        .iter()
        .find(|t| t.name == name)
        .cloned()
        .unwrap_or_else(|| panic!("the saved task {name:?} is listed"));
    assert!(task.enabled, "a new task starts on");
    let next = task.next_run_at.expect("a saved task is armed for its next time");
    assert!(next > app.clock.now_ms(), "the next fire is ahead of now");
    (task.id, next)
}

/// The task records in `<profile>/schedules.json`.
pub(crate) fn stored_tasks(user_data: &std::path::Path) -> Vec<aiden_json::Value> {
    let Some(file) = aiden_e2e::read_optional_json(&user_data.join("schedules.json")) else { return Vec::new() };
    file.get("tasks").and_then(aiden_json::Value::as_array).cloned().expect("schedules.json lists tasks")
}

/// The task's recorded runs from `schedule-runs-v1.sqlite`.
pub(crate) fn recorded_runs(app: &AppHarness, task_id: &str) -> Vec<aiden_json::Value> {
    let folder = &app.paths().user_data;
    if !folder.join(aiden_schedule::run_ledger::SCHEDULE_RUNS_DB_FILE).exists() {
        return Vec::new();
    }
    let runs = aiden_schedule::run_ledger::RunLedger::at(folder, std::sync::Arc::new(|| 0));
    let runs = runs.list(task_id, usize::MAX).expect("the run history");
    runs.into_iter().map(|stored| aiden_json::Value::Object(stored.record)).collect()
}

pub(crate) fn run_field<'a>(run: &'a aiden_json::Value, key: &str) -> Option<&'a str> {
    run.get(key).and_then(aiden_json::Value::as_str)
}

/// The chat's stored messages, as JSON text.
fn chat_text(app: &AppHarness, chat_id: &str) -> String {
    let chat = app.state().services.chats.get(chat_id).expect("read chat").expect("the run's chat exists");
    aiden_json::to_string(&aiden_json::Value::Object(chat))
}

fn prompt_was_sent(app: &AppHarness, prompt: &str) -> bool {
    app.provider.requests().iter().any(|r| aiden_json::to_string(&r.body).contains(prompt))
}

#[test]
fn a_saved_scheduled_task_fires_on_its_time_and_its_run_lands_in_its_chat_and_history() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let prompt = "Scheduled e2e: summarize the morning.";
    let (task_id, next) = save_scheduled_task(&mut app, "Morning summary", prompt);
    assert!(recorded_runs(&app, &task_id).is_empty());

    // The app's clock reaches the task's time: the timer fires it unattended.
    // Only the app's clock jumps (frames would replay the whole wait).
    app.clock.advance(u64::try_from(next - app.clock.now_ms()).unwrap() + 1_000);
    app.pump();
    app.wait_until("the scheduled run to be recorded", |a| {
        recorded_runs(a, &task_id).iter().any(|r| run_field(r, "result") == Some("success"))
    });
    assert!(prompt_was_sent(&app, prompt), "the task's prompt went to the model");

    let runs = recorded_runs(&app, &task_id);
    assert_eq!(runs.len(), 1, "one fire, one run");
    let chat_id = run_field(&runs[0], "chatId").expect("the run names its chat").to_owned();
    assert!(!run_field(&runs[0], "id").unwrap_or_default().starts_with("manual-"), "an automatic run");
    app.wait_until("the reply in the task's chat", |a| {
        chat_text(a, &chat_id).contains(aiden_e2e::E2E_ASSISTANT_RESPONSE)
    });
    let chat = chat_text(&app, &chat_id);
    assert!(chat.contains(prompt), "the prompt is a user message in the task's own chat");

    // The task moved on to its next time and shows its last result. The view re-reads the task
    // list when the run's `Finished` event reaches the window (TS: the `schedule:updated`
    // broadcast, then the renderer's refetch), which can land after the reply under load.
    let view_task = |a: &AppHarness| a.h.state().scheduled_view_state().tasks.iter().find(|t| t.id == task_id).cloned();
    app.wait_until("the Scheduled view to show the run's result", |a| {
        view_task(a).is_some_and(|t| t.last_result == Some(aiden_schedule::types::ScheduledRunResult::Success))
    });
    let task = view_task(&app).expect("the task is listed");
    assert!(task.next_run_at.is_some_and(|at| at > next), "the task is armed for its next fire");
}

#[test]
fn run_now_runs_a_scheduled_task_into_its_chat_right_away() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let prompt = "Scheduled e2e: run this one now.";
    let (task_id, next) = save_scheduled_task(&mut app, "Run me now", prompt);

    let id = task_id.clone();
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the manual run to be recorded", |a| {
        recorded_runs(a, &task_id).iter().any(|r| run_field(r, "result") == Some("success"))
    });
    let runs = recorded_runs(&app, &task_id);
    assert_eq!(runs.len(), 1);
    assert!(run_field(&runs[0], "id").unwrap_or_default().starts_with("manual-"), "a run started by hand");
    let chat_id = run_field(&runs[0], "chatId").expect("the run names its chat").to_owned();
    app.wait_until("the reply in the task's chat", |a| {
        chat_text(a, &chat_id).contains(aiden_e2e::E2E_ASSISTANT_RESPONSE)
    });
    assert!(prompt_was_sent(&app, prompt));
    // Running by hand does not use up the next scheduled fire.
    let task = app.h.state().scheduled_view_state().tasks.iter().find(|t| t.id == task_id).cloned().unwrap();
    assert_eq!(task.next_run_at, Some(next));
}

/// rust-only: pausing a task that is answering cancels the run by hand: its record names the chat and
/// the chat says so (main/services/schedule-execution.ts:567-572, 955, 982)
#[test]
fn a_run_cancelled_by_hand_is_said_in_its_chat_and_named_in_its_record() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let prompt = "Scheduled e2e: this one is cancelled.";
    let (task_id, next) = save_scheduled_task(&mut app, "Cancelled by hand", prompt);
    app.provider.hold_completions();
    app.clock.advance(u64::try_from(next - app.clock.now_ms()).unwrap() + 1_000);
    app.wait_until("the run's request", |a| prompt_was_sent(a, prompt));

    // The open list knows the running task's revision, so its Pause is not refused as out of date.
    app.h.update(|s, _| s.scheduled_pause_task(task_id.clone()));
    let paused = app.h.state().scheduled_view_state().tasks.iter().any(|task| task.id == task_id && !task.enabled);
    assert!(paused, "{:?}", app.state().toasts);
    app.wait_until("the cancelled run to be recorded", |a| !recorded_runs(a, &task_id).is_empty());
    let runs = recorded_runs(&app, &task_id);
    assert_eq!(runs.len(), 1);
    assert_eq!(run_field(&runs[0], "result"), Some("blocked"));
    assert_eq!(runs[0].get("cancelled").and_then(aiden_json::Value::as_bool), Some(true));
    let chat_id = run_field(&runs[0], "chatId").expect("the run names its chat").to_owned();
    app.wait_until("the chat to say the run was cancelled", |a| {
        chat_text(a, &chat_id).contains("Scheduled task was cancelled.")
    });
    app.provider.release_completions();
}

#[test]
fn with_scheduled_tasks_switched_off_a_due_task_does_not_fire() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let prompt = "Scheduled e2e: this must not run while off.";
    let (task_id, next) = save_scheduled_task(&mut app, "Switched off", prompt);

    app.h.update(|s, _| s.scheduled_settings_set_enabled(false));
    app.pump();
    let settings = aiden_e2e::read_json(&app.paths().user_data.join("settings.json"));
    assert_eq!(
        settings.get("settings").and_then(|s| s.get("scheduledTasksEnabled")).and_then(aiden_json::Value::as_bool),
        Some(false),
        "the kill switch is saved"
    );

    // Only the app's clock jumps (frames would replay the whole wait).
    app.clock.advance(u64::try_from(next - app.clock.now_ms()).unwrap() + 1_000);
    app.pump();
    let fired = app.try_wait_until(1_500, &|a| !recorded_runs(a, &task_id).is_empty() || prompt_was_sent(a, prompt));
    assert!(!fired, "a task does not fire while scheduled tasks are off");

    // Back on: the missed fire is not caught up; the task waits for its next time.
    app.h.update(|s, _| s.scheduled_settings_set_enabled(true));
    let fired = app.try_wait_until(1_500, &|a| !recorded_runs(a, &task_id).is_empty() || prompt_was_sent(a, prompt));
    assert!(!fired, "switching back on does not run the fire missed while off");
    app.wait_until("the task to be re-armed for its next time", |a| {
        a.h.state()
            .scheduled_view_state()
            .tasks
            .iter()
            .any(|t| t.id == task_id && t.next_run_at.is_some_and(|at| at > next))
    });
}

// ── R-sched-A2: the Scheduled view, driven like a person ──────────────────────────────────────

/// The saved tasks' names in `<profile>/schedules.json`.
fn stored_task_names(app: &AppHarness) -> Vec<String> {
    stored_tasks(&app.paths().user_data)
        .iter()
        .filter_map(|t| t.get("name").and_then(aiden_json::Value::as_str).map(str::to_owned))
        .collect()
}

/// Offscreen review screenshot once motion has settled, when `AIDEN_SNAP_DIR` is set.
pub(crate) fn scheduled_snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        // Let enter/exit motion finish so the picture shows the resting UI.
        for _ in 0..6 {
            app.advance_clock(200);
        }
        app.h.settle();
        drop(std::fs::create_dir_all(&dir));
        drop(app.h.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

#[test]
fn the_scheduled_view_creates_pauses_resumes_and_deletes_a_task_through_its_controls() {
    // `AIDEN_SNAP_DARK` renders the review screenshots in the dark appearance.
    let dark = crate::snap_env("AIDEN_SNAP_DARK").is_some();
    let mut app = AppHarness::launch(Options { dark, ..Options::default() });
    app.finish_lm_studio_onboarding();
    let theme = if dark { "dark" } else { "light" };

    // React opens /scheduled from the sidebar's Scheduled entry.
    app.click_button("Scheduled");
    app.wait_until("the Scheduled view", |a| a.has_text("Scheduled tasks") && a.button("Create with Aiden").is_some());
    // Its own title and buttons are the window's header, not a second one under a chat's
    // (`scheduled-tasks-view.tsx:767`).
    assert!(app.h.by_key(aiden_shell::top_bar::TITLE_KEY).is_none(), "no chat title above the page's own");
    assert_eq!(app.h.by_key("scheduled-toolbar").expect("the page's header").info.rect[1], 0.0);

    // "More ways to create a scheduled task" → "Set up with controls" opens the editor.
    app.click_button("More ways to create a scheduled task");
    app.click_role("menuitem", "Set up with controls");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-name").is_some());
    app.fill("sched-editor-name", "Inbox sweep");
    app.fill("sched-editor-prompt", "Summarize anything new in my inbox.");
    scheduled_snap(&mut app, &format!("scheduled-editor-{theme}"));
    app.click_button("Review task");
    app.wait_until("the review step", |a| a.button("Create task").is_some());
    scheduled_snap(&mut app, &format!("scheduled-editor-review-{theme}"));
    app.click_button("Create task");
    app.wait_until("the editor to close and the task to be listed", |a| {
        a.h.by_key("sched-editor-name").is_none() && a.role("switch", "Pause Inbox sweep").is_some()
    });
    assert!(app.button("Inbox sweep").is_some(), "the new task has a row");
    assert_eq!(stored_task_names(&app), ["Inbox sweep"], "the task is saved to schedules.json");
    scheduled_snap(&mut app, &format!("scheduled-view-{theme}"));
    if crate::snap_env("AIDEN_SNAP_DIR").is_some() {
        app.click_button("Inbox sweep");
        app.wait_until("the task details", |a| {
            a.role("complementary", "Details for Inbox sweep").is_some() || a.has_text("Details for Inbox sweep")
        });
        scheduled_snap(&mut app, &format!("scheduled-view-details-{theme}"));
        app.click_button("Close task details");
    }

    // The row's switch pauses and resumes it.
    app.click_role("switch", "Pause Inbox sweep");
    app.wait_until("the task to pause", |a| a.role("switch", "Resume Inbox sweep").is_some());
    assert!(app.h.state().scheduled_view_state().tasks.iter().all(|t| !t.enabled), "paused in the store");
    app.click_role("switch", "Resume Inbox sweep");
    app.wait_until("the task to resume", |a| a.role("switch", "Pause Inbox sweep").is_some());
    assert!(app.h.state().scheduled_view_state().tasks.iter().all(|t| t.enabled), "resumed in the store");

    // Actions → Delete asks first, then removes it from the list and the file.
    app.click_button("Actions for Inbox sweep");
    app.click_role("menuitem", "Delete");
    app.wait_until("the delete confirmation", |a| a.has_text("Delete this scheduled task?"));
    app.click_button("Delete");
    app.wait_until("the task to be gone", |a| {
        a.role("switch", "Pause Inbox sweep").is_none() && a.h.state().scheduled_view_state().tasks.is_empty()
    });
    assert!(stored_task_names(&app).is_empty(), "the task is removed from schedules.json");

    if crate::snap_env("AIDEN_SNAP_DIR").is_some() {
        crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ScheduledTasks);
        app.wait_until("Scheduled tasks settings", |a| a.has_text("Background execution"));
        scheduled_snap(&mut app, &format!("settings-scheduled-tasks-{theme}"));
    }
}

// --- R-sched-B: Apps using Aiden over the real loopback MCP server ---------------------------

/// One `/mcp` POST over loopback the way an outside app sends it (Host `127.0.0.1:<port>`).
fn mcp_post(port: u16, token: &str, method: &str, params: serde_json::Value) -> (u16, serde_json::Value) {
    use std::io::{Read, Write};
    let body = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("the MCP server accepts on loopback");
    stream.set_read_timeout(Some(std::time::Duration::from_secs(20))).expect("read timeout");
    let request = format!(
        "POST /mcp HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("send");
    let mut bytes = Vec::new();
    drop(stream.read_to_end(&mut bytes));
    let text = String::from_utf8_lossy(&bytes).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body.split("\r\n").skip(1).step_by(2).collect::<String>()
    } else {
        body.to_owned()
    };
    let json = body.lines().find_map(|line| line.strip_prefix("data: ")).unwrap_or(&body).to_owned();
    (status, serde_json::from_str(&json).unwrap_or(serde_json::Value::Null))
}

fn mcp_tool_names(port: u16, token: &str) -> Vec<String> {
    let (status, listed) = mcp_post(port, token, "tools/list", serde_json::json!({}));
    assert_eq!(status, 200);
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().unwrap_or_default().to_owned())
        .collect();
    names.sort();
    names
}

fn open_apps_using_aiden(app: &mut AppHarness) {
    app.click_button("Settings");
    app.click_button("Connections");
    app.click_role("tab", "Apps using Aiden");
    app.pump();
    app.wait_until("Apps using Aiden", |a| a.has_text("Let apps use Aiden"));
}

/// Adds an app through the React flow (`AddAppDialog`) and returns its one-time token.
fn add_mcp_app(app: &mut AppHarness, name: &str, supervised: bool) -> String {
    use aiden_feature_scheduled::mcp_apps_page::McpAppsPageHost;
    app.h.click("aiden-mcp-add-app");
    app.pump();
    app.wait_until("Add an app", |a| a.has_text("Add an app"));
    app.h.focus("aiden-mcp-add-name");
    app.type_text(name);
    if supervised {
        app.h.click("aiden-mcp-access-supervised");
        app.pump();
        assert_eq!(
            app.state().mcp_apps_page().add.as_ref().map(|add| add.access),
            Some(aiden_mcp_server::AidenMcpAccessLevel::Supervised)
        );
    }
    app.h.click("aiden-mcp-add-dialog-confirm");
    app.pump();
    let title = format!("Connect {name}");
    app.wait_until("the one-time token", |a| a.has_text(&title));
    let token = app.state().mcp_apps_page().issued.as_ref().expect("issued").credential.clone();
    assert!(app.has_text(&token), "the token is shown once");
    scheduled_snap(app, &format!("apps-using-aiden-token-{}", name.to_lowercase().replace(' ', "-")));
    app.h.click("aiden-mcp-credential-dialog-cancel");
    app.pump();
    app.wait_until("the token dialog closes", |a| !a.has_text(&title));
    assert!(app.state().mcp_apps_page().issued.is_none(), "closing the dialog forgets the token");
    token
}

// An `AppHarness` is about 120 KB in debug builds and `relaunch` → `mount` keeps several on the
// stack (~1.4 MB for one relaunch); two relaunches overflow the 2 MB test thread, so this test runs
// on its own thread with room for them. Its phases are split into functions for the same reason.
#[test]
fn apps_using_aiden_serves_real_chats_over_loopback_with_tokens_and_survives_a_restart() {
    let run = std::thread::Builder::new()
        .name("apps-using-aiden-e2e".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(apps_using_aiden_end_to_end)
        .expect("spawn the test thread");
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

fn apps_using_aiden_end_to_end() {
    let _mcp_ports = aiden_e2e::hold_mcp_port_range();
    let mut app = AppHarness::launch(Options::default().with_workspace("MCP E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.send("Hello from the window");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let (port, supervised) = apps_using_aiden_serve_and_revoke(&mut app);
    let app = apps_using_aiden_restart_off(app, port);
    apps_using_aiden_restart_on(app, port, &supervised);
}

/// Off by default, turned on, two apps added, real chats served, the Read app revoked, then off.
fn apps_using_aiden_serve_and_revoke(app: &mut AppHarness) -> (u16, String) {
    use aiden_feature_scheduled::mcp_apps_page::McpAppsPageHost;

    // Off by default: no Remote state file, no listener.
    open_apps_using_aiden(app);
    assert!(app.has_text("Off"));
    assert!(app.has_text("No apps yet"));
    scheduled_snap(app, "apps-using-aiden-off");
    assert!(!app.paths().user_data.join("aiden-remote-v1.json").exists(), "nothing is written before it's turned on");

    app.h.click("aiden-mcp-enable-switch");
    app.pump();
    app.wait_until("listening", |a| a.has_text_containing("Listening on port "));
    let status = app.state().mcp_apps_page().status.clone().expect("status");
    let port = status.port.expect("port");
    assert_eq!(status.url.as_deref(), Some(format!("http://127.0.0.1:{port}/mcp").as_str()));
    assert!(app.has_text(&format!("http://127.0.0.1:{port}/mcp")));
    // Loopback only: the address is 127.0.0.1 and the port answers there.
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    let supervised = add_mcp_app(app, "Claude Code", true);
    scheduled_snap(app, "apps-using-aiden-on-one-app");
    let read = add_mcp_app(app, "Reader", false);
    assert!(app.has_text("Supervised") && app.has_text("Read only"));

    let (status, init) = mcp_post(
        port,
        &supervised,
        "initialize",
        serde_json::json!({
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}),
    );
    assert_eq!(status, 200);
    assert_eq!(init["result"]["serverInfo"]["name"], "aiden");
    assert_eq!(
        mcp_tool_names(port, &supervised),
        [
            "aiden_chat_list",
            "aiden_chat_read",
            "aiden_chat_send",
            "aiden_chat_start",
            "aiden_chat_stop",
            "aiden_chat_wait",
            "aiden_server_info",
            "aiden_workspace_list"
        ]
    );
    assert_eq!(
        mcp_tool_names(port, &read),
        ["aiden_chat_list", "aiden_chat_read", "aiden_chat_wait", "aiden_server_info", "aiden_workspace_list"]
    );

    // The chat sent from the window is listed and readable.
    let (status, listed) =
        mcp_post(port, &read, "tools/call", serde_json::json!({"name": "aiden_chat_list", "arguments": {}}));
    assert_eq!(status, 200);
    let chats = listed["result"]["structuredContent"]["chats"].as_array().expect("chats").clone();
    assert_eq!(chats.len(), 1, "{listed}");
    let chat_id = chats[0]["id"].as_str().expect("id").to_owned();
    let (_, read_chat) = mcp_post(
        port,
        &read,
        "tools/call",
        serde_json::json!({"name": "aiden_chat_read", "arguments": {"chatId": chat_id}}),
    );
    let messages = read_chat["result"]["structuredContent"]["messages"].as_array().expect("messages").clone();
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["text"], "Hello from the window");
    // A Read app cannot start a turn.
    let (_, refused) = mcp_post(
        port,
        &read,
        "tools/call",
        serde_json::json!({"name": "aiden_chat_send",
        "arguments": {"clientRequestId": "e2e-read-send-1", "chatId": chat_id, "text": "Hi"}}),
    );
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "This app is connected to Aiden with Read access, so it cannot start, send or stop turns."
    );

    // Revoke the Read app: its token stops working at once.
    let reader_id = app.state().mcp_apps_page().apps.iter().find(|a| a.name == "Reader").expect("Reader").id.clone();
    app.h.click(&format!("aiden-mcp-revoke-{reader_id}"));
    app.pump();
    app.wait_until("the revoke confirmation", |a| a.has_text("Revoke Reader?"));
    app.h.click("aiden-mcp-revoke-dialog-confirm");
    app.pump();
    app.wait_until("Reader is gone", |a| !a.has_text("Reader"));
    assert_eq!(mcp_post(port, &read, "tools/list", serde_json::json!({})).0, 401);
    assert_eq!(mcp_post(port, &supervised, "tools/list", serde_json::json!({})).0, 200);

    // Turned off: the port closes.
    app.h.click("aiden-mcp-enable-switch");
    app.pump();
    app.wait_until("off", |a| a.has_text("Off"));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "the listener is closed");

    (port, supervised)
}

/// Restart over the same profile: the app is still listed and the server is as it was left (off).
/// Then it is left on for the next restart.
fn apps_using_aiden_restart_off(app: AppHarness, port: u16) -> AppHarness {
    let mut app = app.relaunch();
    open_apps_using_aiden(&mut app);
    assert!(app.has_text("Off"));
    assert!(app.has_text("Claude Code") && !app.has_text("Reader"));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    app.h.click("aiden-mcp-enable-switch");
    app.pump();
    app.wait_until("listening again", |a| a.has_text(&format!("Listening on port {port}")));
    app
}

/// Left on, it listens again after a restart on the same port, the token still works, and
/// quitting stops the server.
fn apps_using_aiden_restart_on(app: AppHarness, port: u16, supervised: &str) {
    let mut app = app.relaunch();
    open_apps_using_aiden(&mut app);
    app.wait_until("listening after restart", |a| a.has_text(&format!("Listening on port {port}")));
    assert_eq!(mcp_post(port, supervised, "tools/list", serde_json::json!({})).0, 200);
    drop(app);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "quitting closes the listener");
}

// ── R-sched-A1 follow-up: `schedule_task` through its card, and script watches ────────────────

fn schedule_call(arguments: serde_json::Value) -> aiden_e2e::ScriptedCall {
    let arguments = aiden_json::parse(&arguments.to_string()).expect("JSON arguments");
    aiden_e2e::ScriptedCall {
        name: "schedule_task".to_owned(),
        arguments: arguments.as_object().cloned().expect("an object"),
    }
}

fn stored_task(app: &AppHarness, name: &str) -> Option<aiden_schedule::types::ScheduledTask> {
    app.h.state().scheduled_view_state().tasks.iter().find(|t| t.name == name).cloned()
}

#[test]
fn schedule_task_from_the_model_shows_its_card_and_saves_exactly_the_approved_task() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Schedule tool E2E"));
    app.finish_lm_studio_onboarding();
    let prompt = "Schedule my morning digest.";
    app.provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![schedule_call(serde_json::json!({
                "action": "create",
                "name": "Morning digest",
                "cron": "0 9 * * *",
                "timezone": "UTC",
                "prompt": "Summarize what changed overnight."
            }))],
            final_text: "Your digest is scheduled.".to_owned(),
        })
        .expect("enqueue the schedule scenario");

    app.send(prompt);
    app.wait_until("the scheduled-task card", |a| a.button("Deny").is_some());
    assert!(app.has_text_containing("Morning digest"), "the card names the task");
    assert!(stored_task(&app, "Morning digest").is_none(), "nothing is saved before approval");
    app.click_button("Allow once");
    app.wait_for_reply("Your digest is scheduled.");

    app.wait_until("the saved task", |a| stored_task(a, "Morning digest").is_some());
    let task = stored_task(&app, "Morning digest").unwrap();
    assert_eq!(task.cron, "0 9 * * *");
    assert_eq!(task.timezone, "UTC");
    assert_eq!(task.prompt.as_deref(), Some("Summarize what changed overnight."));
    assert_eq!(task.permission, aiden_schedule::types::ScheduledTaskPermission::ReadOnly);
    assert!(task.enabled);
    let origin = task.origin_chat_id.clone().expect("a task made in a workspace chat posts into it");
    assert!(chat_text(&app, &origin).contains(prompt), "it posts into the chat it was made in");
    assert!(task.workspace_id.is_some(), "it keeps the chat's workspace");
    let tool_result = app.provider.requests().iter().any(|r| {
        let body = aiden_json::to_string(&r.body);
        body.contains("Morning digest") && body.contains(&task.id)
    });
    assert!(tool_result, "the model hears the saved task back");
}

#[test]
fn a_script_watch_whose_output_changes_runs_its_task_once() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Watch E2E"));
    app.finish_lm_studio_onboarding();
    // The check prints only the first time (it remembers in its private state file).
    let scripts = app.workspace_dir().join(".aiden").join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let script = scripts.join("check-build.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nif [ ! -s \"$AIDEN_CHECK_STATE\" ]; then echo seen > \"$AIDEN_CHECK_STATE\"; echo \"build turned red\"; fi\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let prompt = "Watch the build for me.";
    app.provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![schedule_call(serde_json::json!({
                "action": "create",
                "name": "Build watch",
                "prompt": "Tell me what the check saw.",
                "permission": "full",
                "post_in_chat": false,
                "trigger": { "kind": "watch", "source": { "type": "script", "script": "check-build.sh" }, "everyMinutes": 5 }
            }))],
            final_text: "Watching the build.".to_owned(),
        })
        .expect("enqueue the watch scenario");
    app.send(prompt);
    app.wait_until("the watch's card", |a| a.button("Deny").is_some());
    app.click_button("Allow once");
    app.wait_for_reply("Watching the build.");
    app.wait_until("the saved watch", |a| stored_task(a, "Build watch").is_some());
    let task = stored_task(&app, "Build watch").unwrap();
    assert!(task.script_binding.is_some(), "the reviewed script is bound");

    // Its first check prints, so the task runs with what the check saw.
    app.wait_until("the watch's run", |a| {
        recorded_runs(a, &task.id).iter().any(|r| run_field(r, "result") == Some("success"))
    });
    let runs = recorded_runs(&app, &task.id);
    assert_eq!(runs.len(), 1);
    assert!(run_field(&runs[0], "id").unwrap_or_default().starts_with("event:"), "a watch run");
    assert!(prompt_was_sent(&app, "build turned red"), "the run carries what the check printed");
    let chat_id = run_field(&runs[0], "chatId").expect("the run's chat").to_owned();
    app.wait_until("the reply in the watch's chat", |a| {
        chat_text(a, &chat_id).contains(aiden_e2e::E2E_ASSISTANT_RESPONSE)
    });

    // Later checks print nothing: no further run.
    for _ in 0..2 {
        app.clock.advance(6 * 60_000);
        assert!(!app.try_wait_until(1_000, &|a| recorded_runs(a, &task.id).len() > 1), "a quiet check runs nothing");
    }
    let state_dir = app.paths().user_data.join("scheduled-task-check-state");
    assert!(state_dir.join(format!("{}.state", task.id)).is_file(), "the check keeps its private state");
}

/// A Full scheduled task "Inbox digest" approved for the MCP server `mcp-inbox` under a binding
/// that no longer matches the server, relaunched so the scheduler reads it.
pub(crate) fn launch_with_an_mcp_bound_task() -> (AppHarness, String, &'static str) {
    use aiden_mcp::server::{McpServer, McpTransport};
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let prompt = "Scheduled e2e: read my inbox.";
    let (task_id, _) = save_scheduled_task(&mut app, "Inbox digest", prompt);

    // The approved server; its loopback URL is never contacted (the check fails first).
    let server = McpServer {
        id: "mcp-inbox".to_owned(),
        name: "Inbox".to_owned(),
        transport: McpTransport::Http,
        url: Some("http://127.0.0.1:9/mcp".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let value = server.to_value();
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", aiden_json::Value::Array(vec![value.clone()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");

    // The task was confirmed against a different configuration of that server.
    let id = task_id.clone();
    let app = app.relaunch_with(move |profile| {
        let path = profile.paths.user_data.join("schedules.json");
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("schedules.json")).expect("JSON");
        let tasks = file["tasks"].as_array_mut().expect("tasks");
        let task = tasks.iter_mut().find(|t| t["id"] == id.as_str()).expect("the saved task");
        let task = task.as_object_mut().expect("task object");
        task.insert("permission".into(), "full".into());
        task.remove("workspaceId");
        task.insert("mcpServerIds".into(), serde_json::json!(["mcp-inbox"]));
        task.insert(
            "mcpServerBindings".into(),
            serde_json::json!([{ "id": "mcp-inbox", "fingerprint": "0".repeat(64) }]),
        );
        std::fs::write(&path, serde_json::to_string(&file).expect("json")).expect("write schedules.json");
    });
    (app, task_id, prompt)
}

/// rust-only (S-final2): `tools.ts` `assertScheduledMcpServerBindings` — a Full task bound to an
/// MCP server whose configuration changed after the task was confirmed fails before its prompt
/// reaches the model.
#[test]
fn a_scheduled_run_whose_approved_mcp_server_changed_fails_before_it_starts() {
    let (mut app, task_id, prompt) = launch_with_an_mcp_bound_task();
    let stored = app.h.state().scheduled_view_state().tasks.iter().find(|t| t.id == task_id).cloned();
    assert!(stored.is_some(), "the bound task survives the reload");

    let id = task_id.clone();
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the run to be recorded", |a| !recorded_runs(a, &task_id).is_empty());
    let runs = recorded_runs(&app, &task_id);
    assert_eq!(run_field(&runs[0], "result"), Some("error"), "{runs:?}");
    assert_eq!(
        run_field(&runs[0], "error"),
        Some(
            "An approved MCP server changed after this automation was confirmed. Review and approve its connector scope again."
        )
    );
    assert!(!prompt_was_sent(&app, prompt), "the prompt never reached the model");
    app.wait_until("the person to hear why", |a| {
        a.has_text_containing("An approved MCP server changed after this automation was confirmed.")
    });
}

/// rust-only: the task editor lists no connector that is limited to some workspaces.
#[test]
fn the_task_editor_lists_no_connector_limited_to_some_workspaces() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let server = |id: &str, workspaces: &[&str]| {
        let server = aiden_mcp::server::McpServer {
            id: id.to_owned(),
            name: id.to_owned(),
            transport: aiden_mcp::server::McpTransport::Http,
            url: Some("http://127.0.0.1:9/mcp".to_owned()),
            enabled: true,
            allowed_workspace_ids: workspaces.iter().map(|id| (*id).to_owned()).collect(),
            ..Default::default()
        };
        server.to_value()
    };
    let servers = aiden_json::Value::Array(vec![server("inbox", &[]), server("client", &["workspace-1"])]);
    let save = |doc: &mut aiden_json::Value| {
        if let Some(doc) = doc.as_object_mut() {
            doc.insert("mcpServers", servers.clone());
        }
        Ok(())
    };
    app.state().services.stores.portable.update(save, &|| true, None).expect("save mcpServers");
    app.h.update(|s, _| s.scheduled_open_new());
    app.pump();
    let listed: Vec<String> = app.state().scheduled_view_state().mcp_servers.iter().map(|s| s.id.clone()).collect();
    assert_eq!(listed, ["inbox"]);
}

/// rust-only (S-final2): the editor's `submitOnEnter` (`shouldSubmitDialogOnEnter`) — Enter in the
/// prompt never submits, Enter in a single-line field reviews the task, plain Enter on a button
/// stays the button's, and Mod+Enter on a focused control runs the footer's action.
#[test]
fn enter_in_a_field_or_mod_enter_on_a_control_submits_the_scheduled_task_editor() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app.click_button("Scheduled");
    app.wait_until("the Scheduled view", |a| a.button("Create with Aiden").is_some());
    app.click_button("More ways to create a scheduled task");
    app.click_role("menuitem", "Set up with controls");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-name").is_some());
    app.fill("sched-editor-name", "Enter sweep");
    app.fill("sched-editor-prompt", "First line");

    // Enter in the prompt never submits: it starts a line, as in any `<textarea>`
    // (`dialog-enter.ts` leaves multi-line text its plain Enter).
    app.press("Enter");
    app.type_text("Second line");
    app.pump();
    let prompt = app.state().scheduled_view_state().editor.as_ref().map(|ed| ed.prompt.text.clone()).unwrap();
    assert_eq!(prompt, "First line\nSecond line");
    assert!(app.button("Review task").is_some(), "still on the form");

    // Enter in the name reviews the task.
    app.h.focus("sched-editor-name");
    app.press("Enter");
    app.wait_until("the review step", |a| a.button("Create task").is_some());

    app.click_button("Create task");
    app.wait_until("the task to be created", |a| {
        a.h.by_key("sched-editor-name").is_none() && a.role("switch", "Pause Enter sweep").is_some()
    });

    // A second task: plain Enter on a focused control stays the control's; Mod+Enter reviews.
    app.click_button("More ways to create a scheduled task");
    app.click_role("menuitem", "Set up with controls");
    app.wait_until("the task editor", |a| a.h.by_key("sched-editor-name").is_some());
    app.fill("sched-editor-name", "Mod enter sweep");
    app.fill("sched-editor-prompt", "Check the inbox");
    app.h.focus("sched-editor-mode-llm");
    app.press("Enter");
    app.pump();
    assert!(app.button("Review task").is_some(), "Enter on a button presses the button, never the footer");
    app.press("mod+Enter");
    app.wait_until("the review step again", |a| a.button("Create task").is_some());
}

/// rust-only (S-final2): Apps using Aiden's add dialog submits on Enter (`submitOnEnter`).
#[test]
fn enter_in_the_add_app_name_adds_the_app() {
    let _mcp_ports = aiden_e2e::hold_mcp_port_range();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    open_apps_using_aiden(&mut app);
    app.h.click("aiden-mcp-enable-switch");
    app.pump();
    app.wait_until("listening", |a| a.has_text_containing("Listening on port "));
    app.h.click("aiden-mcp-add-app");
    app.pump();
    app.wait_until("Add app dialog", |a| a.has_text("Add an app"));
    app.h.focus("aiden-mcp-add-name");
    // A blank name never submits.
    app.press("Enter");
    app.pump();
    assert!(app.has_text("Add an app"), "a blank name keeps the dialog open");
    app.type_text("Reader");
    app.press("Enter");
    app.wait_until("Connect Reader token dialog", |a| a.has_text("Connect Reader"));
    app.h.click("aiden-mcp-enable-switch");
}

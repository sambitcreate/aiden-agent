//! port-of: tests/e2e/follow-through-lifecycle.spec.ts

use std::fs;
use std::process::{Command, Stdio};

use aiden_chat_orchestration::goal::{GoalCause, GoalStatus};
use aiden_chats::NewChat;
use aiden_core::Clock;
use aiden_desktop::worktree_delete::ManagedWorktrees;
use aiden_e2e::{AppHarness, E2E_MODEL_ID, E2E_WORKSPACE_ID, LM_STUDIO_PROVIDER_ID, Options};
use aiden_json::Value;

pub(crate) fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let status = Command::new("/bin/kill").args(["-0", &pid.to_string()]).status();
        let running = status.is_ok_and(|s| s.success());
        // A zombie still answers `kill -0` on Linux; it is not alive.
        #[cfg(target_os = "linux")]
        let running =
            running && !fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.contains(") Z "));
        running
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn create_chat(app: &mut AppHarness, workspace_id: &str, with_model: bool) -> String {
    fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let receipt = app.paths().user_data.join("empty-workspace-chats-migration-v1.json");
    if !receipt.exists() {
        fs::write(&receipt, r#"{"version":1,"pending":null,"complete":true}"#).expect("write migration receipt");
    }
    let mut id = String::new();
    app.h.update(|s, _| {
        let mut new_chat = NewChat { workspace_id: Some(workspace_id.to_owned()), ..NewChat::default() };
        if with_model {
            new_chat.provider_id = Some(LM_STUDIO_PROVIDER_ID.to_owned());
            new_chat.model = Some(E2E_MODEL_ID.to_owned());
        }
        let chat = s.services.chats.create(new_chat).expect("create chat");
        id = chat.get("id").and_then(Value::as_str).expect("chat id").to_owned();
        s.reload_chats();
        s.sync();
    });
    app.pump();
    id
}

/// ts: a crashed check is reaped before new work, and its goal comes back paused
#[test]
fn a_crashed_check_is_reaped_before_new_work_and_its_goal_comes_back_paused() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let chat_id = create_chat(&mut app, E2E_WORKSPACE_ID, true);
    let mut dest_id = String::new();
    app.h.update(|s, _| {
        dest_id = aiden_desktop::workspaces::create(s, "Another workspace", None).expect("create dest workspace");
    });

    let cmd = "trap '' TERM; echo $$ >>check.pid && exec sleep 60";
    let pid_file = app.workspace_dir().join("check.pid");
    app.h.update(|s, _| {
        s.set_goal_check(&chat_id, cmd).expect("set check");
    });
    app.wait_until("check.pid written", |_| {
        fs::read_to_string(&pid_file).is_ok_and(|s| s.trim().parse::<u32>().is_ok())
    });
    let pid: u32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(alive(pid), "check process {pid} should be alive");

    let mut move_err = None;
    app.h.update(|s, _| {
        move_err = s.move_empty_chat_to_workspace(&chat_id, &dest_id).err();
    });
    let err = move_err.expect("move should refuse while check is running");
    assert!(
        ["stop this chat's check", "pause or clear this chat's goal"]
            .iter()
            .any(|refusal| err.to_lowercase().replace('’', "'").contains(refusal)),
        "unexpected error: {err}"
    );

    // Simulate SIGKILL crash + inject damaged null neighbor in running.json before relaunch.
    let mut app = app.relaunch_after_crash(|profile| {
        let ledger = profile.paths.user_data.join("background-jobs").join("running.json");
        let raw = fs::read_to_string(&ledger).expect("running.json exists");
        let mut doc: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
        doc.get_mut("jobs").and_then(|j| j.as_array_mut()).expect("jobs array").insert(0, serde_json::Value::Null);
        fs::write(&ledger, serde_json::to_string(&doc).unwrap()).expect("write damaged running.json");
    });

    assert!(!alive(pid), "crashed check process {pid} must be reaped on launch");
    let restored = app.state().goal_for(&chat_id).expect("goal restored");
    assert_eq!(restored.status, GoalStatus::Paused);
    assert_eq!(restored.cause, Some(GoalCause::Restart));
    assert_eq!(restored.rounds, 1);
    assert_eq!(restored.check.as_ref().map(|c| c.command.as_str()), Some(cmd));
    assert_eq!(fs::read_to_string(&pid_file).unwrap(), format!("{pid}\n"));

    // First new check owns its own group; even a backgrounded child with closed pipes is reaped on exit.
    let leftover_file = app.workspace_dir().join("leftover.pid");
    app.h.update(|s, _| {
        s.set_goal_check(&chat_id, "sleep 60 >/dev/null 2>&1 & echo $! >leftover.pid").expect("set second check");
    });
    app.wait_until("second check done", |a| a.state().goal_for(&chat_id).is_some_and(|g| g.status == GoalStatus::Done));
    let leftover_pid: u32 = fs::read_to_string(&leftover_file).unwrap().trim().parse().unwrap();
    assert!(!alive(leftover_pid), "leftover child {leftover_pid} must be reaped when check finishes");
}

/// Git and the end of what works in a worktree take their time, so its service runs apart from the window.
pub(crate) fn off_the_window<T: Send + 'static>(
    app: &mut AppHarness,
    work: impl FnOnce(ManagedWorktrees) -> T + Send + 'static,
) -> T {
    let worktrees = ManagedWorktrees::of(app.state());
    let working = std::thread::spawn(move || work(worktrees));
    app.wait_until("the worktree service", |_| working.is_finished());
    working.join().expect("the worktree service answers")
}

/// ts: checks refuse a replaced worktree and drain before its original checkout is removed
#[test]
fn checks_refuse_a_replaced_worktree_and_drain_before_its_original_checkout_is_removed() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws_dir = app.workspace_dir().to_path_buf();
    let git = |args: &[&str]| {
        let status = Command::new("git").arg("-C").arg(&ws_dir).args(args).status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    git(&["-c", "user.name=E2E", "-c", "user.email=e2e@example.invalid", "commit", "--allow-empty", "-m", "fixture"]);

    let created = off_the_window(&mut app, |worktrees| {
        worktrees.create(None, E2E_WORKSPACE_ID, "check-cleanup", None).expect("create worktree")
    });
    let text = |key: &str| created.get(key).and_then(Value::as_str).expect("saved worktree").to_owned();
    let (wt_id, wt_folder) = (text("id"), std::path::PathBuf::from(text("folderPath")));
    app.h.update(|s, _| s.reload_workspaces());
    let chat_id = create_chat(&mut app, &wt_id, true);

    // Replace worktree folder with a plain directory.
    let original = wt_folder.with_file_name(format!("{}-original", wt_folder.file_name().unwrap().to_string_lossy()));
    fs::rename(&wt_folder, &original).expect("rename worktree away");
    fs::create_dir(&wt_folder).expect("create fake dir");

    let mut replaced_err = None;
    app.h.update(|s, _| {
        replaced_err = s.set_goal_check(&chat_id, "touch unexpected").err();
    });
    fs::remove_dir(&wt_folder).expect("remove fake dir");
    fs::rename(&original, &wt_folder).expect("restore original worktree");

    let err = replaced_err.expect("check must refuse replaced worktree");
    assert!(err.to_ascii_lowercase().contains("managed worktree"), "unexpected error: {err}");
    assert!(!wt_folder.join("unexpected").exists());

    // Start a real check inside the restored worktree.
    let pid_file = wt_folder.join("check.pid");
    app.h.update(|s, _| {
        s.set_goal_check(&chat_id, "echo $$ >check.pid && exec sleep 60").expect("start check");
    });
    app.wait_until("worktree check.pid written", |_| {
        fs::read_to_string(&pid_file).is_ok_and(|s| s.trim().parse::<u32>().is_ok())
    });
    let pid: u32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

    // Unprovisioned ignored file makes ordinary removal refuse, after draining the check.
    fs::write(wt_folder.join(".gitignore"), "keep.local\n").expect("write .gitignore");
    fs::write(wt_folder.join("keep.local"), "keep me").expect("write keep.local");

    let id = wt_id.clone();
    let refused = off_the_window(&mut app, move |worktrees| worktrees.remove(None, &id, None));
    let err = refused.expect_err("delete should refuse due to ignored files").message;
    assert!(err.to_ascii_lowercase().contains("ignored files"), "unexpected error: {err}");
    assert!(!alive(pid), "check process {pid} must be stopped before worktree removal refuses");
    let paused = app.state().goal_for(&chat_id).expect("goal present");
    assert_eq!(paused.status, GoalStatus::Paused);
    assert!(
        paused.reason.as_deref().unwrap_or_default().to_ascii_lowercase().contains("stopped before it finished"),
        "unexpected reason: {:?}",
        paused.reason
    );

    fs::remove_file(wt_folder.join("keep.local")).expect("the ignored file goes");
    let removed = off_the_window(&mut app, move |worktrees| worktrees.remove(None, &wt_id, None));
    removed.expect("delete worktree");
    assert!(!wt_folder.exists() && !alive(pid));
}

/// ts: revoking folder access ends a restored pull request follow across relaunch
#[test]
fn revoking_folder_access_ends_a_restored_pull_request_follow_across_relaunch() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let chat_id = create_chat(&mut app, E2E_WORKSPACE_ID, false);
    let now = app.clock.now_ms();
    let chat_for_seed = chat_id.clone();
    let mut app = app.relaunch_with(move |profile| {
        let dir = profile.paths.user_data.join("follow-through");
        fs::create_dir_all(&dir).expect("mkdir follow-through");
        let state = serde_json::json!({
            "version": 1,
            "checks": [],
            "follows": [{
                "version": 1,
                "chatId": chat_for_seed,
                "host": "github.com",
                "repository": "example/repo",
                "number": 1,
                "url": "https://github.com/example/repo/pull/1",
                "startedBy": "person",
                "state": "following",
                "startedAt": now,
                "lastActivityAt": now,
                "nextCheckAt": now + 3_600_000,
                "noticesSent": 0,
                "readFailures": 0,
                "seenCommentIds": []
            }]
        });
        fs::write(dir.join("state.json"), serde_json::to_string(&state).unwrap()).expect("write state.json");
    });

    assert_eq!(
        app.state().follow_through_for(&chat_id).pull_requests.first().map(|p| p.state.as_str()),
        Some("following")
    );
    app.h.update(|s, _| s.set_workspace_permission(E2E_WORKSPACE_ID, "none"));
    app.wait_until("folder access to be revoked", |a| a.state().workspace_permission_for(E2E_WORKSPACE_ID) == "none");
    assert_eq!(
        app.state().follow_through_for(&chat_id).pull_requests.first().and_then(|p| p.ended_reason.as_deref()),
        Some("access-changed")
    );

    let app = app.relaunch();
    assert_eq!(
        app.state().follow_through_for(&chat_id).pull_requests.first().and_then(|p| p.ended_reason.as_deref()),
        Some("access-changed")
    );
}

/// ts: moving an empty chat retries a retained check after its last process exits
#[test]
fn moving_an_empty_chat_retries_a_retained_check_after_its_last_process_exits() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let chat_id = create_chat(&mut app, E2E_WORKSPACE_ID, false);
    let mut dest_id = String::new();
    app.h.update(|s, _| {
        dest_id = aiden_desktop::workspaces::create(s, "Destination", None).expect("create destination");
    });

    // Spawn a detached shell without AIDEN_BACKGROUND_JOB; it exits leaving an unmarked child in its pgid.
    let retained_pid_file = app.workspace_dir().join("retained.pid");
    let mut shell_cmd = Command::new("/bin/sh");
    shell_cmd
        .args(["-c", "sleep 120 </dev/null >/dev/null 2>&1 & echo $! > retained.pid"])
        .current_dir(app.workspace_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        shell_cmd.process_group(0);
    }
    let mut shell = shell_cmd.spawn().expect("spawn detached shell");
    let shell_pid = shell.id();
    let status = shell.wait().expect("wait shell");
    assert!(status.success());
    let child_pid: u32 = fs::read_to_string(&retained_pid_file).unwrap().trim().parse().unwrap();

    struct KillOnDrop(u32);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if alive(self.0) {
                drop(Command::new("/bin/kill").args(["-KILL", &self.0.to_string()]).status());
            }
        }
    }
    let _guard = KillOnDrop(child_pid);

    let chat_for_seed = chat_id.clone();
    let mut app = app.relaunch_with(move |profile| {
        let dir = profile.paths.user_data.join("background-jobs");
        fs::create_dir_all(&dir).expect("mkdir background-jobs");
        let running = serde_json::json!({
            "version": 1,
            "jobs": [{
                "id": "job_abcdefab",
                "pid": shell_pid,
                "check": { "chatId": chat_for_seed, "workspaceId": E2E_WORKSPACE_ID }
            }]
        });
        fs::write(dir.join("running.json"), serde_json::to_string(&running).unwrap()).expect("write running.json");
    });

    let mut first_err = None;
    app.h.update(|s, _| {
        first_err = s.move_empty_chat_to_workspace(&chat_id, &dest_id).err();
    });
    let err = first_err.expect("move should refuse while retained child is alive");
    assert!(
        err.to_ascii_lowercase().contains("confirm") && err.to_ascii_lowercase().contains("check stopped"),
        "unexpected error: {err}"
    );
    assert!(alive(child_pid), "unattributed child must NOT be killed by crash recovery");

    drop(Command::new("/bin/kill").args(["-KILL", &child_pid.to_string()]).status());
    app.wait_until("child exited", |_| !alive(child_pid));

    let mut moved_ws = None;
    app.h.update(|s, _| {
        let updated = s.move_empty_chat_to_workspace(&chat_id, &dest_id).expect("move succeeds after child exits");
        moved_ws = updated.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
    });
    assert_eq!(moved_ws.as_deref(), Some(dest_id.as_str()));
}

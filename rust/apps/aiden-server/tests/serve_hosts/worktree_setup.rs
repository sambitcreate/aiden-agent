//! rust-only: the person's WorktreeSetup hooks in the worktrees `aiden serve` gives its helpers.

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_server::serve_hosts::{CliBackgroundSubagents, CliBackgroundSubagentsOptions};
use aiden_subagents::agent_discovery::DiscoverWorkspace;

use crate::support::{MemorySubagentStorageFactory, alive, pid_written_to, save_background_setup_hook};

fn git(repo: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// What a background hook in a helper's worktree still does ends before the folder goes, and the hooks
/// are the server's own, so they end with the server too.
#[tokio::test(flavor = "multi_thread")]
async fn a_helpers_worktree_goes_only_after_its_background_hook() {
    let dir = tempfile::tempdir().unwrap();
    let (agent_dir, repo) = (dir.path().join("agent"), dir.path().join("repo"));
    std::fs::create_dir_all(agent_dir.join("hooks")).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let deps = aiden_hooks::HookServiceDeps::new(agent_dir.join("hooks"), agent_dir.clone());
    let hooks = Arc::new(aiden_hooks::HookService::new(deps));
    hooks.load().await.unwrap();
    let pid_file = dir.path().join("hook.pid");
    save_background_setup_hook(&hooks, &pid_file).await;
    let options = CliBackgroundSubagentsOptions {
        storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
        hooks: Some(Arc::clone(&hooks)),
        ..Default::default()
    };
    let bg = CliBackgroundSubagents::new(agent_dir, options).unwrap();
    let made = bg.worktree_manager.allocate_for_run("run-wt", "chat-wt", "ws", &repo).await.unwrap();
    let pid = pid_written_to(&pid_file).await;
    assert_eq!(hooks.dispatcher().background_hook_count(), 1, "the server's own hooks ran it");

    bg.worktree_manager.discard_worktree("run-wt", "chat-wt", "ws", true).await.unwrap();
    assert!(!alive(pid), "the hook ended first");
    assert!(!made.worktree_root.exists());
    bg.shutdown(500).await.unwrap();
}

/// Worktree setup hooks receive the real `workspace_id` and forward their notices.
#[tokio::test(flavor = "multi_thread")]
async fn worktree_setup_hooks_receive_real_workspace_id_and_forward_notices() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    // Initialize a real git repo with one commit.
    let git = |args: &[&str]| git(&repo, args);
    git(&["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    // Install a WorktreeSetup hook via HookService that records its received JSON payload and prints a notice.
    let payload_file = dir.path().join("hook-payload.json");
    let hooks_dir = agent_dir.join("hooks");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    let hook_script = format!(
        "cat > '{}' && pwd >> '{}' && printf '%s\\n' '{{\"systemMessage\":\"worktree hook ran\"}}'",
        payload_file.display(),
        dir.path().join("hook-folders").display()
    );
    let setup_hooks = aiden_hooks::HookService::new(aiden_hooks::HookServiceDeps::new(hooks_dir, agent_dir.clone()));
    setup_hooks.load().await.unwrap();
    setup_hooks
        .save_hook(aiden_hooks::HookProposalInput {
            scope: aiden_hooks::HookScope::Global,
            event: "WorktreeSetup".to_owned(),
            matcher: None,
            handler: Some(serde_json::json!({ "type": "command", "command": hook_script })),
            name: Some("Test worktree setup".to_owned()),
            existing_id: None,
            delete: false,
            origin: aiden_hooks::HookOrigin::Owner,
        })
        .await
        .unwrap();
    setup_hooks.flush().await;

    let notices: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let notices_cb = Arc::clone(&notices);
    let bg = CliBackgroundSubagents::new(
        agent_dir,
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            workspaces: vec![DiscoverWorkspace {
                workspace_id: Some("ws-real-wt-id".to_owned()),
                workspace_name: Some("repo".to_owned()),
                workspace_root: repo.clone(),
            }],
            on_worktree_hook_notice: Some(Arc::new(move |msg: &str| {
                notices_cb.lock().unwrap().push(msg.to_owned());
            })),
            ..Default::default()
        },
    )
    .unwrap();

    let created =
        bg.worktree_manager.allocate_for_run("run-wt-hook-1", "chat-wt-1", "ws-real-wt-id", &repo).await.unwrap();
    assert!(created.worktree_root.exists());

    let raw_payload = std::fs::read_to_string(&payload_file).expect("WorktreeSetup hook should have run");
    let parsed: serde_json::Value = serde_json::from_str(&raw_payload).unwrap();
    assert_eq!(parsed.get("session_id").and_then(|v| v.as_str()), Some("ws-real-wt-id"));
    assert!(
        notices.lock().unwrap().iter().any(|n| n.contains("worktree hook ran")),
        "hook notices must be forwarded, got: {:?}",
        notices.lock().unwrap()
    );

    // The hook sets up the new worktree, not the project, and every helper of the workspace gets its
    // own setup.
    let second =
        bg.worktree_manager.allocate_for_run("run-wt-hook-2", "chat-wt-1", "ws-real-wt-id", &repo).await.unwrap();
    let folders = std::fs::read_to_string(dir.path().join("hook-folders")).unwrap();
    let real = |path: &Path| path.canonicalize().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        folders.lines().collect::<Vec<_>>(),
        [real(&created.worktree_root), real(&second.worktree_root)],
        "each worktree's hook runs in it"
    );

    drop(bg.worktree_manager.discard_worktree("run-wt-hook-2", "chat-wt-1", "ws-real-wt-id", true).await);
    drop(bg.worktree_manager.discard_worktree("run-wt-hook-1", "chat-wt-1", "ws-real-wt-id", true).await);
    bg.shutdown(500).await.unwrap();
}

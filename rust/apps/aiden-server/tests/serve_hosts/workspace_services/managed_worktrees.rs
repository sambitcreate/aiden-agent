//! `createCliRemoteWorktrees` as `aiden serve` wires it (`packages/cli/src/remote-worktrees.ts`).

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use aiden_json::{Value, json};
use aiden_remote_proto::Capability;

use super::changes::asked;
use super::{Phone, Project, Serving, confirmed, git, refused, route, text};
use crate::support::{
    HOST_ANALYTICS_LOCK, WORKSPACE_ID, alive, fake_provider, pid_written_to, save_background_setup_hook,
};

/// The folder of workspace `id`, from the server's own records: a phone never learns it.
fn folder_of(project: &Project, id: &str) -> Option<PathBuf> {
    let saved = std::fs::read_to_string(project.serve.agent_dir.join("workspaces.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let rows = saved.as_array().or_else(|| saved["workspaces"].as_array()).unwrap();
    rows.iter().find(|row| row["id"] == id).map(|row| PathBuf::from(row["folderPath"].as_str().unwrap()))
}

fn worktree_input(branch: &str) -> Value {
    confirmed(&[("branch", branch), ("name", "Try it")])
}

async fn create(serving: &Serving, phone: &Phone, key: &str, branch: &str) -> (u16, Value) {
    serving.change(phone, &route("git/worktrees"), key, &worktree_input(branch)).await
}

async fn remove(serving: &Serving, phone: &Phone, id: &str, key: &str, revision: &str) -> (u16, Value) {
    let headers = [("idempotency-key", key), ("if-match", revision)];
    let path = format!("/workspaces/{id}/git/managed-worktree");
    serving.send(phone, "DELETE", &path, &headers, Some(&confirmed(&[]))).await
}

/// Saves a hook that writes what it was told to `record`.
async fn save_setup_hook(project: &Project, record: &Path) {
    let agent_dir = &project.serve.agent_dir;
    let hooks =
        aiden_hooks::HookService::new(aiden_hooks::HookServiceDeps::new(agent_dir.join("hooks"), agent_dir.clone()));
    hooks.load().await.unwrap();
    let command = format!("cat > '{}' && printf '%s' '{{\"systemMessage\":\"worktree is ready\"}}'", record.display());
    hooks
        .save_hook(aiden_hooks::HookProposalInput {
            scope: aiden_hooks::HookScope::Global,
            event: "WorktreeSetup".to_owned(),
            matcher: None,
            handler: Some(serde_json::json!({ "type": "command", "command": command })),
            name: Some("Set up".to_owned()),
            existing_id: None,
            delete: false,
            origin: aiden_hooks::HookOrigin::Owner,
        })
        .await
        .unwrap();
    hooks.flush().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_makes_uses_and_removes_a_managed_worktree() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let told = project.serve.root.path().join("hook.json");
    save_setup_hook(&project, &told).await;
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;

    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    let branch = text(&made, &["result", "branch"]).to_owned();
    let folder = folder_of(&project, &id).unwrap();
    assert_eq!(git(&folder, &["branch", "--show-current"]), branch);
    // `ensureWorktreeRoot`: the server's own private folder, never inside the project.
    assert!(folder.starts_with(std::fs::canonicalize(project.serve.agent_dir.join("worktrees")).unwrap()));

    let hook: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&told).unwrap()).unwrap();
    assert_eq!(hook["session_id"], id);
    assert!(project.serve.log_text().contains("worktree is ready"), "{}", project.serve.log_text());

    // The same request again makes no second one.
    assert_eq!(create(&serving, &phone, "make-worktree-000001", "try-it").await, (202, made));
    let listed = serving.get(&phone, &route("git/worktrees")).await;
    let rows = listed.get("result").and_then(|result| result.get("worktrees")).and_then(Value::as_array).unwrap();
    let rows: Vec<_> =
        rows.iter().map(|row| (text(row, &["id"]), row.get("managed").and_then(Value::as_bool).unwrap())).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.contains(&(WORKSPACE_ID, false)) && rows.contains(&(id.as_str(), true)), "{rows:?}");

    // It is a workspace like any other.
    let files = serving.get(&phone, &format!("/workspaces/{id}/files")).await;
    assert!(!files.get("entries").and_then(Value::as_array).unwrap().is_empty());
    let row = serving.listed(&phone, &id).await.unwrap();
    assert_eq!(row.get("isManagedWorktree"), Some(&Value::Bool(true)));
    let revision = text(&row, &["revision"]).to_owned();

    // Only the worktree route removes it: the record alone would leave the checkout behind.
    let (status, _) =
        serving.send(&phone, "DELETE", &format!("/workspaces/{id}"), &[("if-match", &revision)], None).await;
    assert_eq!(status, 409);
    refused(remove(&serving, &phone, &id, "drop-worktree-stale1", "\"old\"").await, 409, "revision_conflict");
    assert!(folder.exists());

    let (status, removed) = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&removed));
    assert!(!folder.exists());
    assert_eq!(folder_of(&project, &id), None);
    assert_eq!(remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await, (202, removed));
    assert!(serving.listed(&phone, &id).await.is_none());
    serving.host.stop().await;
}

/// Main leaves the person's background hooks running in the folder it deletes.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_worktrees_background_hook_ends_before_its_folder_goes() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let pid_file = project.serve.root.path().join("hook.pid");
    let hooks = project.serve.agent_dir.join("hooks");
    let hooks =
        aiden_hooks::HookService::new(aiden_hooks::HookServiceDeps::new(hooks, project.serve.agent_dir.clone()));
    hooks.load().await.unwrap();
    save_background_setup_hook(&hooks, &pid_file).await;
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    let folder = folder_of(&project, &id).unwrap();
    let pid = pid_written_to(&pid_file).await;
    assert!(alive(pid));

    let revision = text(&serving.listed(&phone, &id).await.unwrap(), &["revision"]).to_owned();
    let (status, removed) = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&removed));
    assert!(!alive(pid), "the hook ended first");
    assert!(!folder.exists());
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_managed_worktree_needs_the_right_the_confirmation_and_the_checkout_aiden_made() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let reader = serving
        .pair("Reader", Some(vec![Capability::ServerRead, Capability::WorkspaceRead, Capability::GitRead]))
        .await;

    refused(create(&serving, &reader, "make-worktree-reader", "no").await, 403, "capability_denied");
    let unasked = json!({ "branch": "no", "name": "No", "confirmedForeground": false });
    let answer = serving.change(&phone, &route("git/worktrees"), "make-worktree-asked1", &unasked).await;
    refused(answer, 409, "permission_confirmation_required");
    refused(create(&serving, &phone, "make-worktree-badref", "..").await, 400, "invalid_request");
    assert_eq!(git(project.folder(), &["worktree", "list"]).lines().count(), 1);

    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    // Another folder stands where the worktree was: nothing in it is read, listed or removed.
    let folder = folder_of(&project, &id).unwrap();
    std::fs::rename(&folder, project.serve.root.path().join("moved")).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("private.txt"), "private\n").unwrap();
    let (status, _) = serving.send(&phone, "GET", &format!("/workspaces/{id}/files"), &[], None).await;
    assert_ne!(status, 200);
    let listed = serving.get(&phone, &route("git/worktrees")).await;
    assert!(!aiden_json::to_string(&listed).contains(&id), "{}", aiden_json::to_string(&listed));
    let revision = text(&serving.listed(&phone, &id).await.unwrap(), &["revision"]).to_owned();
    let answer = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    refused(answer, 409, "git_capability_denied");
    assert_eq!(std::fs::read_to_string(folder.join("private.txt")).unwrap(), "private\n");
    assert!(folder_of(&project, &id).is_some());
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_worktrees_reply_stops_before_its_folder_goes() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let project = Project::answered_by(Some(&provider.base_url()));
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    let folder = folder_of(&project, &id).unwrap();
    provider.enqueue_streamed_reply("Tell a story").unwrap().push("Once");
    let stream = serving.answering(&phone, &id, "story-000000000001", "Tell a story").await;
    asked(&provider, &["Tell a story"]).await;

    let revision = text(&serving.listed(&phone, &id).await.unwrap(), &["revision"]).to_owned();
    let (status, removed) = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&removed));
    assert!(!folder.exists());
    let ended = serving.get(&phone, &format!("/streams/{stream}")).await;
    assert!(!["queued", "running"].contains(&text(&ended, &["state"])), "{}", aiden_json::to_string(&ended));
    serving.host.stop().await;
}

/// `GitManagedWorktreeDeleteError` keeps Git's own code, so the phone hears a plain refusal. A 500
/// would make it repeat the same, already answered request for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_on_another_branch_is_kept_until_its_own_is_back() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    let branch = text(&made, &["result", "branch"]).to_owned();
    let folder = folder_of(&project, &id).unwrap();
    git(&folder, &["switch", "-c", "someone-elses"]);

    let revision = text(&serving.listed(&phone, &id).await.unwrap(), &["revision"]).to_owned();
    let answer = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    refused(answer, 409, "git_capability_denied");
    assert_eq!(folder_of(&project, &id), Some(folder.clone()));
    assert_eq!(git(&folder, &["branch", "--show-current"]), "someone-elses");

    git(&folder, &["switch", &branch]);
    let (status, removed) = remove(&serving, &phone, &id, "drop-worktree-000002", &revision).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&removed));
    assert!(!folder.exists());
    serving.host.stop().await;
}

/// `withWorkspaceScheduleRestoration`: a removal that moved nothing leaves the worktree's tasks on.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_that_moved_nothing_leaves_the_worktrees_task_on() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let project = Project::answered_by(Some(&provider.base_url()));
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    // Unattended work asks for full access, which the worktree takes over from its project.
    serving.workspace(&project, &["access", WORKSPACE_ID, "full"]).await.unwrap();
    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    let folder = folder_of(&project, &id).unwrap();
    let task = serving.add_task(&phone, &id, "Sum up the day").await;

    let revision = text(&serving.listed(&phone, &id).await.unwrap(), &["revision"]).to_owned();
    // The checkout can't be moved out of a folder that takes no changes.
    let parent = folder.parent().unwrap();
    let writable = std::fs::metadata(parent).unwrap().permissions();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o500)).unwrap();
    let answer = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    std::fs::set_permissions(parent, writable).unwrap();
    refused(answer, 409, "git_capability_denied");
    assert_eq!(folder_of(&project, &id), Some(folder.clone()));

    provider.enqueue_streamed_reply("Sum up the day").unwrap().push("One");
    let (status, started) = serving.run_task(&phone, &task, "run-0000000000000001").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&started));
    asked(&provider, &["Sum up the day"]).await;

    let (status, removed) = remove(&serving, &phone, &id, "drop-worktree-000002", &revision).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&removed));
    assert!(!folder.exists());
    serving.host.stop().await;
}

/// Files Git ignores (`node_modules`) that Aiden did not put there are kept. The refusal is plain, so
/// the phone does not repeat an already answered request for ever, and works again without them.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_with_ignored_files_is_kept_until_they_are_gone() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let (status, made) = create(&serving, &phone, "make-worktree-000001", "try-it").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&made));
    let id = text(&made, &["result", "workspaceId"]).to_owned();
    let folder = folder_of(&project, &id).unwrap();
    std::fs::write(folder.join(".gitignore"), "node_modules/\n").unwrap();
    git(&folder, &["add", ".gitignore"]);
    git(&folder, &["commit", "-m", "Ignore packages"]);
    std::fs::create_dir(folder.join("node_modules")).unwrap();
    std::fs::write(folder.join("node_modules/kept.js"), "kept\n").unwrap();

    let revision = text(&serving.listed(&phone, &id).await.unwrap(), &["revision"]).to_owned();
    let answer = remove(&serving, &phone, &id, "drop-worktree-000001", &revision).await;
    refused(answer, 409, "operation_stale");
    assert_eq!(std::fs::read_to_string(folder.join("node_modules/kept.js")).unwrap(), "kept\n");
    assert_eq!(folder_of(&project, &id), Some(folder.clone()));

    std::fs::remove_dir_all(folder.join("node_modules")).unwrap();
    let (status, removed) = remove(&serving, &phone, &id, "drop-worktree-000002", &revision).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&removed));
    assert!(!folder.exists());
    serving.host.stop().await;
}

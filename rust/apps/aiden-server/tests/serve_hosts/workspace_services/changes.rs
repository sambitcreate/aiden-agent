//! What a change of a workspace or a phone does to the work running there, and what a phone's
//! workspace list shows (`packages/cli/src/workspaces.ts`, `workspace-application.ts`).

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;
use aiden_remote_proto::Capability;

use super::{Phone, Project, Serving, confirmed, git, refused, route, text};
use crate::support::{HOST_ANALYTICS_LOCK, WORKSPACE_ID, fake_provider, issue_input, wait_until, write_json};

/// How long a stopped push may take to answer: far less than its remote holds it.
const SOON: Duration = Duration::from_secs(15);

/// Makes the project's remote hold every push until it is stopped; the file it writes when one has
/// reached it.
fn hold_pushes(project: &Project) -> PathBuf {
    let reached = project.serve.root.path().join("push-reached");
    let hook = project.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\nsleep 60\n", reached.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    reached
}

/// Pushes a new commit, does `stop` while the remote holds the push, and returns the push's answer.
async fn stopped_push<T>(
    project: &Project,
    serving: &Serving,
    phone: &Phone,
    stop: impl Future<Output = T>,
) -> ((u16, Value), T) {
    let reached = hold_pushes(project);
    git(project.folder(), &["commit", "--allow-empty", "-m", "Held"]);
    let offered = serving.get(phone, &route("git/push-capability")).await;
    let body = confirmed(&[
        ("snapshotId", text(&offered, &["snapshotId"])),
        ("remote", text(&offered, &["result", "remote"])),
        ("branch", text(&offered, &["result", "branch"])),
    ]);
    let path = route("git/push");
    let push = serving.change(phone, &path, "push-held-0000000001", &body);
    let stop = async {
        wait_until("the push to reach its remote", || async { reached.exists() }, |reached| *reached).await;
        stop.await
    };
    tokio::time::timeout(SOON, async { tokio::join!(push, stop) }).await.expect("the push stops")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_phones_push_stops() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let before = git(&project.origin, &["rev-parse", "main"]);
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let revoke = serving.host.revoke_device(&phone.device_id);
    let ((status, _), revoked) = stopped_push(&project, &serving, &phone, revoke).await;
    assert!(revoked.unwrap());
    assert_ne!(status, 202);
    assert_eq!(git(&project.origin, &["rev-parse", "main"]), before);
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_workspace_stops_the_push_running_in_it() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let before = git(&project.origin, &["rev-parse", "main"]);
    let serving = project.start().await;
    let (phone, other) = (serving.pair("Phone", None).await, serving.pair("Other", None).await);
    let closing = serving.workspace(&project, &["access", WORKSPACE_ID, "none"]);
    let ((status, _), closed) = stopped_push(&project, &serving, &phone, closing).await;
    assert_eq!(closed.unwrap()["access"], "none");
    assert_ne!(status, 202);
    assert_eq!(git(&project.origin, &["rev-parse", "main"]), before);

    // A phone that manages workspaces does the same.
    serving.workspace(&project, &["access", WORKSPACE_ID, "ask"]).await.unwrap();
    std::fs::remove_file(project.serve.root.path().join("push-reached")).unwrap();
    let revision = text(&serving.listed(&other, WORKSPACE_ID).await.unwrap(), &["revision"]).to_owned();
    let patch = json!({ "permission": "none", "confirmedForeground": true });
    let (path, headers) = (format!("/workspaces/{WORKSPACE_ID}"), [("if-match", revision.as_str())]);
    let phone_key = serving.pair("Third", None).await;
    let closing = serving.send(&other, "PATCH", &path, &headers, Some(&patch));
    let ((status, _), (closed, body)) = stopped_push(&project, &serving, &phone_key, closing).await;
    assert_eq!(closed, 200, "{}", aiden_json::to_string(&body));
    assert_ne!(status, 202);
    assert_eq!(git(&project.origin, &["rev-parse", "main"]), before);
    serving.host.stop().await;
}

/// rust-only: a server that is told to stop does not wait for a remote that holds a push.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopping_server_stops_a_running_push() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let before = git(&project.origin, &["rev-parse", "main"]);
    let reached = hold_pushes(&project);
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    git(project.folder(), &["commit", "--allow-empty", "-m", "Held"]);
    let offered = serving.get(&phone, &route("git/push-capability")).await;
    let body = confirmed(&[
        ("snapshotId", text(&offered, &["snapshotId"])),
        ("remote", text(&offered, &["result", "remote"])),
        ("branch", text(&offered, &["result", "branch"])),
    ]);
    let auth = format!("Bearer {}", phone.credential);
    let Serving { host, client } = serving;
    let push = tokio::spawn(async move {
        let headers = [
            ("authorization", auth.as_str()),
            ("aiden-protocol-version", "1"),
            ("content-type", "application/json"),
            ("idempotency-key", "push-held-0000000001"),
        ];
        let path = format!("/api/aiden/v1{}", route("git/push"));
        client.send("POST", &path, &headers, Some(aiden_json::to_string(&body).as_bytes())).await.status
    });
    let stop = async {
        wait_until("the push to reach its remote", || async { reached.exists() }, |reached| *reached).await;
        host.stop().await;
    };
    let (answer, ()) = tokio::time::timeout(SOON, async { tokio::join!(push, stop) }).await.expect("the server stops");
    // The connection may close before the refusal is written.
    assert!(answer.map_or(true, |status| status != 202));
    assert_eq!(git(&project.origin, &["rev-parse", "main"]), before);
}

/// Waits until the model at `provider` was asked every one of `prompts`.
pub(super) async fn asked(provider: &aiden_fake_provider::FakeProvider, prompts: &[&str]) {
    let all = || async {
        let requests: Vec<String> = provider.requests().iter().map(|request| format!("{request:?}")).collect();
        prompts.iter().all(|prompt| requests.iter().any(|request| request.contains(prompt)))
    };
    wait_until("the model to be asked", all, |all| *all).await;
}

/// `workspace-application.ts`: replies and scheduled tasks stop before the access is gone, and the
/// tasks run again once it is back.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_workspace_stops_its_reply_and_its_task_first() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let project = Project::answered_by(Some(&provider.base_url()));
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    // Unattended work asks for full access.
    serving.workspace(&project, &["access", WORKSPACE_ID, "full"]).await.unwrap();
    for prompt in ["Tell a story", "Sum up the day"] {
        provider.enqueue_streamed_reply(prompt).unwrap().push("One");
    }
    let stream = serving.answering(&phone, WORKSPACE_ID, "story-000000000001", "Tell a story").await;
    let task = serving.add_task(&phone, WORKSPACE_ID, "Sum up the day").await;
    let (status, started) = serving.run_task(&phone, &task, "run-0000000000000001").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&started));
    asked(&provider, &["Tell a story", "Sum up the day"]).await;

    tokio::time::timeout(SOON, serving.workspace(&project, &["access", WORKSPACE_ID, "none"])).await.unwrap().unwrap();
    // Nothing is left running when the command answers.
    let ended = serving.get(&phone, &format!("/streams/{stream}")).await;
    assert!(!["queued", "running"].contains(&text(&ended, &["state"])), "{}", aiden_json::to_string(&ended));
    assert!(!serving.host.scheduler.service.is_running(&task).await);

    serving.workspace(&project, &["access", WORKSPACE_ID, "full"]).await.unwrap();
    let before = provider.requests().len();
    let (status, again) = serving.run_task(&phone, &task, "run-0000000000000002").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&again));
    wait_until("the task to run again", || async { provider.requests().len() }, |now| *now > before).await;
    serving.host.stop().await;
}

/// `workspaceMutationGate.isChanging` (`llm-client.ts:6995`): while a workspace's access changes no
/// reply starts in it, and the change and the reply ask the same gate.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_starts_while_the_access_changes_is_refused() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let project = Project::answered_by(Some(&provider.base_url()));
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let chat = json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID });
    let (status, chat) = serving.change(&phone, "/chats", "chat-000000000001", &chat).await;
    assert_eq!(status, 201, "{}", aiden_json::to_string(&chat));
    let turns = format!("/chats/{}/turns", text(&chat, &["id"]));

    let changing = serving.host.chats.workspace_changes.begin(WORKSPACE_ID).unwrap();
    let refused = serving.workspace(&project, &["access", WORKSPACE_ID, "none"]).await.unwrap_err();
    assert_eq!(refused, "The workspace is already changing.");
    let (status, turn) = serving.change(&phone, &turns, "turn-000000000001", &json!({ "text": "Too soon" })).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&turn));
    let stream = serving.get(&phone, &format!("/streams/{}", text(&turn, &["streamId"]))).await;
    assert_eq!(text(&stream, &["state"]), "error", "{}", aiden_json::to_string(&stream));
    assert_eq!(provider.requests().len(), 0);

    // Nothing stays held: the next message is answered.
    drop(changing);
    provider.enqueue_streamed_reply("Now").unwrap().push("One");
    let (status, turn) = serving.change(&phone, &turns, "turn-000000000002", &json!({ "text": "Now" })).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&turn));
    asked(&provider, &["Now"]).await;
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phones_workspace_list_shows_branch_and_changes() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    std::fs::write(project.folder().join("notes.md"), "second\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    // The first listing only asks for the summary; it never waits for Git.
    let summary = wait_until(
        "the Git summary",
        || async { serving.listed(&phone, WORKSPACE_ID).await.unwrap().get("git").cloned() },
        Option::is_some,
    )
    .await
    .unwrap();
    assert_eq!(summary, json!({ "isRepo": true, "branch": "main", "uncommitted": 1 }));
    serving.host.stop().await;
}

/// `packages/cli/src/remote.ts` `hostFeed`: a paired desktop groups checkouts of one repository, and
/// hears a change made with the control command.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_desktop_hears_of_a_workspaces_repository_and_changes() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    // Only its name is read: nothing here contacts a remote.
    git(project.folder(), &["remote", "set-url", "origin", "https://git.example.invalid/team/project.git"]);
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let mut mac = issue_input("Mac", DeviceType::Mac, "test");
    mac.capabilities = Some(vec![Capability::ServerRead, Capability::WorkspaceRead, Capability::HostEvents]);
    mac.accepts_progress_capabilities = true;
    let mac = serving.host.registry().issue_device(mac).await.unwrap();
    // Listing asks for the Git facts the feed then has at hand.
    let listed = || async { serving.listed(&phone, WORKSPACE_ID).await.unwrap().get("git").is_some() };
    wait_until("the Git summary", listed, |known| *known).await;
    let feed = serving.client.open_sse("/api/aiden/v1/host/events", &mac.credential).await;
    let heard = |expected: &'static str| {
        let feed = &feed;
        wait_until(expected, move || async move { feed.text().contains(expected) }, |heard| *heard)
    };
    heard("\"canonicalKey\"").await;
    heard("\"permission\":\"ask\"").await;
    serving.workspace(&project, &["access", WORKSPACE_ID, "none"]).await.unwrap();
    heard("\"permission\":\"none\"").await;
    drop(feed);
    serving.host.stop().await;
}

/// The three identity fields of the picked folder are compared by the names the phone's selection
/// carries: before this wiring every selected folder was refused as changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_adds_a_folder_it_picked_below_an_approved_one() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let approved = project.serve.root.path().join("projects");
    std::fs::create_dir_all(approved.join("second")).unwrap();
    std::fs::write(approved.join("second/hello.md"), "hello\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let args = ["approve-root".to_owned(), approved.to_string_lossy().into_owned()];
    let env = EnvSnapshot::default().with("HOME", project.serve.home.to_string_lossy().as_ref());
    aiden_server::serve_lifetime::remote_daemon_command(&project.serve.agent_dir, "remote", &args, &env).await.unwrap();

    let roots = serving.get(&phone, "/workspace-browser/roots").await;
    let root = &roots.get("roots").and_then(Value::as_array).unwrap()[0];
    let children =
        serving.get(&phone, &format!("/workspace-browser/children?location={}", text(root, &["location"]))).await;
    let second = &children.get("entries").and_then(Value::as_array).unwrap()[0];
    assert_eq!(text(second, &["name"]), "second");
    let ask = json!({ "location": text(second, &["location"]) });
    let (status, picked) = serving.send(&phone, "POST", "/workspace-browser/selections", &[], Some(&ask)).await;
    assert_eq!(status, 201, "{}", aiden_json::to_string(&picked));
    let create = json!({ "mode": "selected-folder", "selection": text(&picked, &["selection"]) });
    let (status, created) = serving.change(&phone, "/workspaces", "add-folder-000000001", &create).await;
    assert_eq!(status, 201, "{}", aiden_json::to_string(&created));
    let id = text(&created, &["id"]);
    let files = serving.get(&phone, &format!("/workspaces/{id}/files")).await;
    assert_eq!(text(&files.get("entries").and_then(Value::as_array).unwrap()[0], &["displayPath"]), "hello.md");
    serving.host.stop().await;
}

/// `createFromFolder`: the command refuses a folder that is a workspace already, as a phone's choice
/// of it is refused, and changes nothing about it.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_already_a_workspace_is_not_added_again() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let folder = project.folder().to_string_lossy().into_owned();
    let before = serving.workspace(&project, &["list"]).await.unwrap();
    let refused = serving.workspace(&project, &["add", &folder]).await.unwrap_err();
    assert_eq!(refused, "That folder is already registered as an Aiden workspace.");
    assert_eq!(serving.workspace(&project, &["list"]).await.unwrap(), before);
    serving.host.stop().await;
}

/// `workspaces.json` belongs to every version that opens it.
#[tokio::test(flavor = "multi_thread")]
async fn fields_this_version_does_not_know_stay_in_the_file() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let file = project.serve.agent_dir.join("workspaces.json");
    let mut saved = aiden_json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let row = saved.as_array_mut().unwrap()[0].as_object_mut().unwrap();
    row.insert("fromLater", json!({ "kept": [1, 2] }));
    write_json(&file, &saved);
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let row = serving.listed(&phone, WORKSPACE_ID).await.unwrap();
    assert!(row.get("fromLater").is_none());
    let patch = json!({ "name": "Renamed", "confirmedForeground": true });
    let (path, stale) = (format!("/workspaces/{WORKSPACE_ID}"), [("if-match", "\"old\"")]);
    refused(serving.send(&phone, "PATCH", &path, &stale, Some(&patch)).await, 409, "revision_conflict");
    let headers = [("if-match", text(&row, &["revision"]))];
    let (status, changed) = serving.send(&phone, "PATCH", &path, &headers, Some(&patch)).await;
    assert_eq!(status, 200, "{}", aiden_json::to_string(&changed));
    serving.workspace(&project, &["access", WORKSPACE_ID, "full"]).await.unwrap();
    let saved = aiden_json::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let row = &saved.as_array().unwrap()[0];
    assert_eq!(row.get("fromLater"), Some(&json!({ "kept": [1, 2] })));
    assert_eq!((text(row, &["name"]), text(row, &["access"])), ("Renamed", "full"));
    serving.host.stop().await;
}

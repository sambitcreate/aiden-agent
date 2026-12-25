//! `AidenRemoteGitService` as `aiden serve` wires it.

use aiden_json::{Value, json};
use aiden_remote_proto::Capability;

use super::{Phone, Project, Serving, confirmed, git, refused, route, text};
use crate::support::{HOST_ANALYTICS_LOCK, WORKSPACE_ID};

/// Reviews the changes and commits them all; `key` names the request.
async fn commit(serving: &Serving, phone: &Phone, key: &str, message: &str) -> (Value, (u16, Value)) {
    let review = serving.get(phone, &route("git/review")).await;
    let body =
        confirmed(&[("snapshotId", text(&review, &["snapshotId"])), ("message", message), ("scope", "all-reviewed")]);
    let answer = serving.change(phone, &route("git/commit"), key, &body).await;
    (body, answer)
}

/// The push the computer offered this phone.
async fn offered_push(serving: &Serving, phone: &Phone) -> Value {
    let offered = serving.get(phone, &route("git/push-capability")).await;
    confirmed(&[
        ("snapshotId", text(&offered, &["snapshotId"])),
        ("remote", text(&offered, &["result", "remote"])),
        ("branch", text(&offered, &["result", "branch"])),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reviews_commits_and_pushes_to_the_projects_remote() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    std::fs::write(project.folder().join("notes.md"), "second\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;

    let review = serving.get(&phone, &route("git/review")).await;
    assert_eq!(text(&review, &["result", "branch"]), "main");
    let files = review.get("result").and_then(|result| result.get("files")).and_then(Value::as_array).unwrap();
    assert_eq!(files.iter().map(|file| text(file, &["displayPath"])).collect::<Vec<_>>(), ["notes.md"]);
    let ask = json!({ "snapshotId": text(&review, &["snapshotId"]), "fileId": text(&files[0], &["id"]) });
    let diff = serving.read(&phone, &route("git/diff"), &ask).await;
    assert!(text(&diff, &["result", "diff"]).contains("+second"), "{}", aiden_json::to_string(&diff));

    let (_, (status, committed)) = commit(&serving, &phone, "commit-from-phone-01", "Second").await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&committed));
    let head = git(project.folder(), &["rev-parse", "HEAD"]);
    assert_eq!(text(&committed, &["result", "commitId"]), head);
    assert_eq!(git(project.folder(), &["log", "-1", "--format=%s"]), "Second");

    let push = offered_push(&serving, &phone).await;
    let (status, pushed) = serving.change(&phone, &route("git/push"), "push-from-phone-0001", &push).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&pushed));
    assert_eq!(git(&project.origin, &["rev-parse", "main"]), head);
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_makes_switches_and_compares_branches() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;

    let made = confirmed(&[("name", "idea"), ("startPoint", "main")]);
    let (status, body) = serving.change(&phone, &route("git/branches"), "make-branch-00000001", &made).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&body));
    assert_eq!(git(project.folder(), &["branch", "--show-current"]), "idea");
    std::fs::write(project.folder().join("idea.md"), "an idea\n").unwrap();
    let (_, (status, _)) = commit(&serving, &phone, "commit-idea-00000001", "Idea").await;
    assert_eq!(status, 202);

    // rust-only: both phones send the branch as their person typed it; Electron takes full refs only.
    for base in ["refs/heads/main", "origin/main", "main"] {
        let compared = serving.read(&phone, &route("git/compare"), &json!({ "baseRef": base })).await;
        let files = compared.get("result").and_then(|result| result.get("files")).and_then(Value::as_array).unwrap();
        assert_eq!(files.iter().map(|file| text(file, &["displayPath"])).collect::<Vec<_>>(), ["idea.md"], "{base}");
    }
    for unknown in ["elsewhere", "--output=stolen", "HEAD"] {
        let body = json!({ "baseRef": unknown });
        let answer = serving.send(&phone, "POST", &route("git/compare"), &[], Some(&body)).await;
        refused(answer, 409, "git_capability_denied");
    }
    let compared = serving.read(&phone, &route("git/compare"), &json!({ "baseRef": "main" })).await;
    let files = compared.get("result").and_then(|result| result.get("files")).and_then(Value::as_array).unwrap();
    let ask = json!({
        "comparisonId": text(&compared, &["result", "comparisonId"]), "fileId": text(&files[0], &["id"]),
    });
    let diff = serving.read(&phone, &route("git/comparison-diff"), &ask).await;
    assert!(text(&diff, &["result", "diff"]).contains("+an idea"));

    let branches = serving.get(&phone, &route("git/branches")).await;
    assert_eq!(text(&branches, &["result", "current"]), "idea");
    let back = confirmed(&[("branch", "main"), ("snapshotId", text(&branches, &["snapshotId"]))]);
    let (status, body) = serving.change(&phone, &route("git/checkout"), "switch-branch-000001", &back).await;
    assert_eq!(status, 202, "{}", aiden_json::to_string(&body));
    assert_eq!(git(project.folder(), &["branch", "--show-current"]), "main");
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_refused_without_the_right_the_confirmation_or_what_was_reviewed() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    std::fs::write(project.folder().join("notes.md"), "second\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let other = serving.pair("Other", None).await;
    let blind = serving.pair("Blind", Some(vec![Capability::ServerRead, Capability::WorkspaceRead])).await;
    let reader = serving
        .pair("Reader", Some(vec![Capability::ServerRead, Capability::WorkspaceRead, Capability::GitRead]))
        .await;
    let (first, origin) = (git(project.folder(), &["rev-parse", "HEAD"]), git(&project.origin, &["rev-parse", "main"]));

    refused(serving.send(&blind, "GET", &route("git/review"), &[], None).await, 403, "capability_denied");
    let (_, answer) = commit(&serving, &reader, "commit-reader-000001", "No").await;
    refused(answer, 403, "capability_denied");

    let review = serving.get(&phone, &route("git/review")).await;
    let snapshot = text(&review, &["snapshotId"]).to_owned();
    let mut body = confirmed(&[("snapshotId", &snapshot), ("message", "No"), ("scope", "all-reviewed")]);
    refused(
        serving.change(&other, &route("git/commit"), "commit-other-0000001", &body).await,
        403,
        "handle_wrong_device",
    );
    body.as_object_mut().unwrap().insert("confirmedForeground", false.into());
    refused(
        serving.change(&phone, &route("git/commit"), "commit-unasked-00001", &body).await,
        409,
        "permission_confirmation_required",
    );
    // `boundedString(record.message, 20_000)`.
    let long = "x".repeat(20_001);
    for message in ["", long.as_str()] {
        let body = confirmed(&[("snapshotId", &snapshot), ("message", message), ("scope", "all-reviewed")]);
        let answer = serving.change(&phone, &route("git/commit"), "commit-bounds-000001", &body).await;
        refused(answer, 400, "invalid_request");
    }
    // The file changed after the phone reviewed it.
    std::fs::write(project.folder().join("notes.md"), "third\n").unwrap();
    let body = confirmed(&[("snapshotId", &snapshot), ("message", "No"), ("scope", "all-reviewed")]);
    refused(serving.change(&phone, &route("git/commit"), "commit-stale-0000001", &body).await, 409, "operation_stale");
    assert_eq!(git(project.folder(), &["rev-parse", "HEAD"]), first);

    // A push goes only where the computer offered it, from the commit it offered.
    let (_, (status, _)) = commit(&serving, &phone, "commit-real-00000001", "Third").await;
    assert_eq!(status, 202);
    let mut push = offered_push(&serving, &phone).await;
    refused(
        serving.change(&other, &route("git/push"), "push-other-000000001", &push).await,
        403,
        "handle_wrong_device",
    );
    refused(serving.change(&reader, &route("git/push"), "push-reader-00000001", &push).await, 403, "capability_denied");
    let unknown =
        confirmed(&[("snapshotId", &format!("snap_{}", "A".repeat(43))), ("remote", "origin"), ("branch", "main")]);
    refused(serving.change(&phone, &route("git/push"), "push-unoffered-00001", &unknown).await, 410, "handle_expired");
    push.as_object_mut().unwrap().insert("branch", "elsewhere".into());
    refused(serving.change(&phone, &route("git/push"), "push-elsewhere-00001", &push).await, 409, "operation_stale");
    push.as_object_mut().unwrap().insert("branch", "main".into());
    git(project.folder(), &["commit", "--allow-empty", "-m", "Not reviewed"]);
    refused(serving.change(&phone, &route("git/push"), "push-moved-head-0001", &push).await, 409, "operation_stale");
    assert_eq!(git(&project.origin, &["rev-parse", "main"]), origin);

    project.serve.add_workspace(WORKSPACE_ID, "project", project.folder(), "none");
    refused(serving.send(&phone, "GET", &route("git/review"), &[], None).await, 500, "internal_error");
    serving.host.stop().await;
}

/// rust-only: a retry whose first answer was lost learns it, also when the server restarted in
/// between and so forgot which snapshot the phone had reviewed.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_retried_after_a_restart_gets_its_first_answer_and_runs_once() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    std::fs::write(project.folder().join("notes.md"), "second\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let (sent, (status, committed)) = commit(&serving, &phone, "commit-from-phone-01", "Second").await;
    assert_eq!(status, 202);
    let push = offered_push(&serving, &phone).await;
    let (status, pushed) = serving.change(&phone, &route("git/push"), "push-from-phone-0001", &push).await;
    assert_eq!(status, 202);
    serving.host.stop().await;

    std::fs::write(project.folder().join("notes.md"), "third\n").unwrap();
    let head = git(project.folder(), &["rev-parse", "HEAD"]);
    let serving = project.start().await;
    let again = serving.change(&phone, &route("git/commit"), "commit-from-phone-01", &sent).await;
    assert_eq!(again, (202, committed));
    let again = serving.change(&phone, &route("git/push"), "push-from-phone-0001", &push).await;
    assert_eq!(again, (202, pushed));
    assert_eq!(git(project.folder(), &["rev-parse", "HEAD"]), head);
    // The same key never stands for another request, and an unknown one still needs a review.
    let mut other = sent.clone();
    other.as_object_mut().unwrap().insert("message", "Other".into());
    let answer = serving.change(&phone, &route("git/commit"), "commit-from-phone-01", &other).await;
    assert_eq!(answer.0, 409, "{}", aiden_json::to_string(&answer.1));
    refused(serving.change(&phone, &route("git/commit"), "commit-from-phone-02", &sent).await, 410, "handle_expired");
    assert_eq!(git(project.folder(), &["rev-parse", "HEAD"]), head);
    serving.host.stop().await;
}

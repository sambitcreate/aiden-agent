//! port-of: main/services/chat-pull-request-store.test.ts

use std::fs;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::Duration;

use aiden_github::chat_pull_requests::{
    ChatPullRequestCreateIntent, ChatPullRequestLink, ChatPullRequestRef, ChatPullRequestSnapshot,
    ChatPullRequestSource, ChatPullRequestState, MAX_CHAT_PULL_REQUEST_LINKS,
};
use aiden_github::store::ChatPullRequestStore;
use serde_json::json;
use tempfile::TempDir;

fn pr_ref(number: u64) -> ChatPullRequestRef {
    ChatPullRequestRef { host: "github.com".into(), repository: "owner/repo".into(), number }
}

fn make_link(number: u64) -> ChatPullRequestLink {
    ChatPullRequestLink {
        host: "github.com".into(),
        repository: "owner/repo".into(),
        number,
        url: format!("https://github.com/owner/repo/pull/{number}"),
        source: ChatPullRequestSource::Manual,
        linked_at: 1_000 + number as i64,
        snapshot: None,
    }
}

fn dir_names(dir: &TempDir) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.path())
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// ts: links deduplicate by (host, repository, number) and keep first linkedAt
#[test]
fn links_deduplicate_by_host_repository_number_and_keep_first_linked_at() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());

    store.link("chat-1", &make_link(12), None).expect("link");
    let mut updated = make_link(12);
    updated.linked_at = 9_999;
    updated.source = ChatPullRequestSource::Created;
    updated.snapshot = Some(ChatPullRequestSnapshot {
        title: "Fresh".into(),
        state: ChatPullRequestState::Open,
        is_draft: None,
        head_branch: "b".into(),
        base_branch: "main".into(),
        head_sha: None,
        author: None,
        review_decision: None,
        mergeable: None,
        checks_state: None,
        synced_at: 5,
    });
    let relinked = store.link("chat-1", &updated, None).expect("relink");
    assert_eq!(relinked.linked_at, 1_012);
    let links = store.list("chat-1").expect("list");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].snapshot.as_ref().map(|s| s.title.as_str()), Some("Fresh"));
}

/// ts: malformed link input is rejected
#[test]
fn malformed_link_input_is_rejected() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());

    let mut bad = make_link(0);
    bad.repository = "bad".into();
    assert!(store.link("chat-1", &bad, None).is_err());
    assert!(store.link("chat 1/../escape", &make_link(1), None).is_err());
}

/// ts: link capacity is enforced
#[test]
fn link_capacity_is_enforced() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    for i in 1..=(MAX_CHAT_PULL_REQUEST_LINKS as u64) {
        store.link("chat-1", &make_link(i), None).expect("link");
    }
    let err = store.link("chat-1", &make_link((MAX_CHAT_PULL_REQUEST_LINKS + 1) as u64), None).expect_err("cap");
    assert!(err.to_string().contains("maximum number"), "{err}");
}

/// ts: links persist atomically and survive a store restart
#[test]
fn links_persist_atomically_and_survive_a_store_restart() {
    let dir = TempDir::new().expect("tempdir");
    let first = ChatPullRequestStore::at(dir.path());
    first.link("chat-1", &make_link(12), None).expect("link");
    let text = fs::read_to_string(dir.path().join("chat-1.json")).expect("read");
    let contents: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(contents["schemaVersion"], 1);
    assert_eq!(contents["chatId"], "chat-1");
    assert_eq!(contents["links"].as_array().map(Vec::len), Some(1));
    assert!(dir_names(&dir).iter().all(|n| !n.ends_with(".tmp")));

    let restarted = ChatPullRequestStore::at(dir.path());
    assert_eq!(restarted.list("chat-1").expect("list").len(), 1);
}

/// ts: a corrupt file reads as empty and is preserved on the next write
#[test]
fn a_corrupt_file_reads_as_empty_and_is_preserved_on_the_next_write() {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join("chat-1.json"), "{ not json").expect("write");

    let store = ChatPullRequestStore::at(dir.path());
    assert!(store.list("chat-1").expect("list").is_empty());

    store.link("chat-1", &make_link(3), None).expect("link");
    assert!(dir_names(&dir).iter().any(|n| n.starts_with("chat-1.json.invalid-")), "corrupt file was preserved");
    assert_eq!(store.list("chat-1").expect("list").len(), 1);
}

/// ts: unlink removes only the matching ref and reports missing
#[test]
fn unlink_removes_only_the_matching_ref_and_reports_missing() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());

    store.link("chat-1", &make_link(1), None).expect("link 1");
    store.link("chat-1", &make_link(2), None).expect("link 2");
    assert!(!store.unlink("chat-1", &pr_ref(12)).expect("unlink 12"));
    assert!(store.unlink("chat-1", &pr_ref(1)).expect("unlink 1"));
    let nums: Vec<u64> = store.list("chat-1").expect("list").into_iter().map(|l| l.number).collect();
    assert_eq!(nums, vec![2]);
}

/// ts: create intents persist, cap, and clear
#[test]
fn create_intents_persist_cap_and_clear() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());

    let intent = ChatPullRequestCreateIntent {
        operation_id: "op-1".into(),
        host: "github.com".into(),
        repository: "owner/repo".into(),
        head_branch: "feature/x".into(),
        base_branch: "main".into(),
        expected_head_sha: Some("a".repeat(40)),
        title: "Add x".into(),
        requested_at: 1_700,
    };
    store.record_create_intent("chat-1", &intent).expect("record");
    assert_eq!(store.list_create_intents("chat-1").expect("list"), vec![intent.clone()]);

    store.clear_create_intent("chat-1", "op-1").expect("clear");
    assert!(store.list_create_intents("chat-1").expect("list").is_empty());

    let mut bad = intent;
    bad.operation_id = "bad id".into();
    assert!(store.record_create_intent("chat-1", &bad).is_err());
}

/// ts: pending intents are never evicted — capacity rejects the new intent
#[test]
fn pending_intents_are_never_evicted_capacity_rejects_the_new_intent() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    for index in 0..16 {
        store
            .record_create_intent(
                "chat-1",
                &ChatPullRequestCreateIntent {
                    operation_id: format!("op-{index}"),
                    host: "github.com".into(),
                    repository: "owner/repo".into(),
                    head_branch: format!("feature/{index}"),
                    base_branch: "main".into(),
                    expected_head_sha: None,
                    title: "Add x".into(),
                    requested_at: 1_700,
                },
            )
            .expect("record");
    }
    let err = store
        .record_create_intent(
            "chat-1",
            &ChatPullRequestCreateIntent {
                operation_id: "op-16".into(),
                host: "github.com".into(),
                repository: "owner/repo".into(),
                head_branch: "feature/x".into(),
                base_branch: "main".into(),
                expected_head_sha: None,
                title: "Add x".into(),
                requested_at: 1_700,
            },
        )
        .expect_err("cap");
    assert!(err.to_string().contains("unresolved pull request creations"), "{err}");
    assert_eq!(store.list_create_intents("chat-1").expect("list").len(), 16);
}

/// ts: deleteChat removes the file and never requires GitHub
#[test]
fn delete_chat_removes_the_file_and_never_requires_github() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    store.link("chat-1", &make_link(1), None).expect("link");
    store.delete_chat("chat-1").expect("delete");
    assert!(dir_names(&dir).is_empty());
    store.delete_chat("chat-1").expect("idempotent");
}

/// ts: a file with foreign chatId or wrong schema is not adopted
#[test]
fn a_file_with_foreign_chat_id_or_wrong_schema_is_not_adopted() {
    let dir = TempDir::new().expect("tempdir");
    fs::write(
        dir.path().join("chat-1.json"),
        serde_json::to_string(&json!({ "schemaVersion": 1, "chatId": "other", "links": [make_link(1)] }))
            .expect("json"),
    )
    .expect("write");
    let store = ChatPullRequestStore::at(dir.path());
    assert!(store.list("chat-1").expect("list").is_empty());
}

/// ts: created link and settled intent publish together and cannot reappear after unlink
#[test]
fn created_link_and_settled_intent_publish_together_and_cannot_reappear_after_unlink() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    store
        .record_create_intent(
            "chat-1",
            &ChatPullRequestCreateIntent {
                operation_id: "op".into(),
                host: "github.com".into(),
                repository: "owner/repo".into(),
                head_branch: "feature/x".into(),
                base_branch: "main".into(),
                expected_head_sha: None,
                title: "Title".into(),
                requested_at: 1_700,
            },
        )
        .expect("record");
    store.link("chat-1", &make_link(12), Some("op")).expect("link");
    let restarted = ChatPullRequestStore::at(dir.path());
    assert_eq!(restarted.list("chat-1").expect("list").len(), 1);
    assert!(restarted.list_create_intents("chat-1").expect("intents").is_empty());
    restarted.unlink("chat-1", &pr_ref(12)).expect("unlink");
    let again = ChatPullRequestStore::at(dir.path());
    assert!(again.list("chat-1").expect("list").is_empty());
    assert_eq!(again.list_dismissed("chat-1").expect("dismissed").len(), 1);
}

/// ts: stale create completion cannot resurrect an explicitly unlinked PR
#[test]
fn stale_create_completion_cannot_resurrect_an_explicitly_unlinked_pr() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    store
        .record_create_intent(
            "chat-1",
            &ChatPullRequestCreateIntent {
                operation_id: "op".into(),
                host: "github.com".into(),
                repository: "owner/repo".into(),
                head_branch: "feature/x".into(),
                base_branch: "main".into(),
                expected_head_sha: None,
                title: "Title".into(),
                requested_at: 1_700,
            },
        )
        .expect("record");
    store.link("chat-1", &make_link(12), Some("op")).expect("link");
    store.unlink("chat-1", &pr_ref(12)).expect("unlink");
    let err = store.link("chat-1", &make_link(12), Some("op")).expect_err("stale");
    assert!(err.to_string().contains("no longer pending"), "{err}");
    assert!(store.list("chat-1").expect("list").is_empty());
    assert_eq!(ChatPullRequestStore::at(dir.path()).list_dismissed("chat-1").expect("dismissed").len(), 1);
}

/// ts: future schema and malformed pending expectations stay write-protected
#[test]
fn future_schema_and_malformed_pending_expectations_stay_write_protected() {
    let dir = TempDir::new().expect("tempdir");
    let payloads = [
        json!({
            "schemaVersion": 2,
            "chatId": "chat-1",
            "links": [make_link(1)],
            "pendingCreates": []
        }),
        json!({
            "schemaVersion": 1,
            "chatId": "chat-1",
            "links": [],
            "pendingCreates": [{
                "operationId": "op",
                "host": "github.com",
                "repository": "owner/repo",
                "headBranch": "feature/x",
                "baseBranch": "main",
                "title": "Title",
                "requestedAt": 1700,
                "expectedHeadSha": "invalid"
            }]
        }),
    ];
    for payload in payloads {
        let bytes = serde_json::to_string(&payload).expect("json");
        let file = dir.path().join("chat-1.json");
        fs::write(&file, &bytes).expect("write");
        let store = ChatPullRequestStore::at(dir.path());
        assert!(store.list("chat-1").expect("list").is_empty());
        assert!(store.link("chat-1", &make_link(2), None).is_err());
        assert_eq!(fs::read_to_string(&file).expect("read"), bytes);
    }
}

/// ts: oversized or duplicate pending intent inventories preserve every byte
#[test]
fn oversized_or_duplicate_pending_intent_inventories_preserve_every_byte() {
    let dir = TempDir::new().expect("tempdir");
    let intent = json!({
        "operationId": "op",
        "host": "github.com",
        "repository": "owner/repo",
        "headBranch": "feature/x",
        "baseBranch": "main",
        "title": "Title",
        "requestedAt": 1700
    });
    let oversized: Vec<_> = (0..17)
        .map(|i| {
            let mut m = intent.clone();
            m["operationId"] = json!(format!("op-{i}"));
            m
        })
        .collect();
    let mut dup2 = intent.clone();
    dup2["headBranch"] = json!("other");
    let cases = [json!(oversized), json!([intent, dup2])];
    for pending_creates in cases {
        let file = dir.path().join("chat-1.json");
        let bytes = serde_json::to_string(&json!({
            "schemaVersion": 1,
            "chatId": "chat-1",
            "links": [],
            "pendingCreates": pending_creates
        }))
        .expect("json");
        fs::write(&file, &bytes).expect("write");
        let store = ChatPullRequestStore::at(dir.path());
        assert!(store.link("chat-1", &make_link(1), None).is_err());
        assert_eq!(fs::read_to_string(&file).expect("read"), bytes);
    }
}

/// ts: deletion drains admitted writes and rejects every later write
#[test]
fn deletion_drains_admitted_writes_and_rejects_every_later_write() {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    store.delete_chat("chat-1").expect("delete");
    let err = store.link("chat-1", &make_link(2), None).expect_err("deleted");
    assert!(err.to_string().contains("deleted"), "{err}");
    let err2 = store.clear_create_intent("chat-1", "op").expect_err("deleted");
    assert!(err2.to_string().contains("deleted"), "{err2}");
    assert!(dir_names(&dir).is_empty());
}

/// ts: deletion waits for a read that is recovering a held PR file
#[test]
fn deletion_waits_for_a_read_that_is_recovering_a_held_pr_file() {
    let dir = TempDir::new().expect("tempdir");
    fs::write(
        dir.path().join(".chat-1.json.absent.00000000-0000-4000-8000-000000000000.held"),
        serde_json::to_string(&json!({
            "schemaVersion": 1,
            "chatId": "chat-1",
            "links": [make_link(12)],
            "pendingCreates": []
        }))
        .expect("json"),
    )
    .expect("write");
    let entered = Arc::new(Barrier::new(2));
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let entered_hook = Arc::clone(&entered);
    let store = ChatPullRequestStore::at(dir.path()).with_before_load_commit(Arc::new(move || {
        entered_hook.wait();
        let _ = release_rx.lock().expect("lock").recv();
        Ok(())
    }));

    let store_read = store.clone();
    let reader = thread::spawn(move || store_read.list("chat-1"));
    entered.wait();

    let (del_tx, del_rx) = mpsc::channel();
    let store_del = store.clone();
    let deleter = thread::spawn(move || {
        let res = store_del.delete_chat("chat-1");
        let _ = del_tx.send(res);
    });

    // Deletion must remain pending while the load/recovery is held.
    let completed_before_release = del_rx.recv_timeout(Duration::from_millis(80)).is_ok();
    let _ = release_tx.send(());
    let _ = reader.join().expect("reader");
    deleter.join().expect("deleter");
    assert!(!completed_before_release);
    assert!(!dir.path().join("chat-1.json").exists());
    assert!(dir_names(&dir).is_empty());
}

/// ts: deletion consumes failed recovery artifacts before restart without touching another chat
#[test]
fn deletion_consumes_failed_recovery_artifacts_before_restart_without_touching_another_chat() {
    let dir = TempDir::new().expect("tempdir");
    let payload = serde_json::to_string(&json!({
        "schemaVersion": 1,
        "chatId": "chat-1",
        "links": [make_link(12)],
        "pendingCreates": []
    }))
    .expect("json");
    fs::write(dir.path().join(".chat-1.json.absent.00000000-0000-4000-8000-000000000001.held"), &payload)
        .expect("write");
    fs::write(dir.path().join(".chat-1.json.absent.00000000-0000-4000-8000-000000000001.previous"), &payload)
        .expect("write");
    fs::write(dir.path().join(".chat-10.json.absent.00000000-0000-4000-8000-000000000002.held"), "other chat")
        .expect("write");

    let store = ChatPullRequestStore::at(dir.path());
    store.delete_chat("chat-1").expect("delete");
    let restarted = ChatPullRequestStore::at(dir.path());
    assert!(restarted.list("chat-1").expect("list").is_empty());
    assert_eq!(dir_names(&dir), vec![".chat-10.json.absent.00000000-0000-4000-8000-000000000002.held"]);
}

/// ts: deletion consumes recovery artifacts even when no store was loaded
#[test]
fn deletion_consumes_recovery_artifacts_even_when_no_store_was_loaded() {
    let dir = TempDir::new().expect("tempdir");
    fs::write(
        dir.path().join(".chat-1.json.absent.00000000-0000-4000-8000-000000000003.held"),
        serde_json::to_string(&json!({
            "schemaVersion": 1,
            "chatId": "chat-1",
            "links": [make_link(12)],
            "pendingCreates": []
        }))
        .expect("json"),
    )
    .expect("write");
    ChatPullRequestStore::at(dir.path()).delete_chat("chat-1").expect("delete");
    assert!(ChatPullRequestStore::at(dir.path()).list("chat-1").expect("list").is_empty());
    assert!(dir_names(&dir).is_empty());
}

fn check_dotted_sibling(deleted_id: &str, sibling_id: &str, cached: bool) {
    let dir = TempDir::new().expect("tempdir");
    let store = ChatPullRequestStore::at(dir.path());
    if cached {
        let _ = store.list(deleted_id).expect("list");
    }
    let mut sibling_names = vec![
        format!(".{sibling_id}.json.absent.00000000-0000-4000-8000-000000000004.held"),
        format!(".{sibling_id}.json.absent.00000000-0000-4000-8000-000000000004.previous"),
    ];
    for name in &sibling_names {
        fs::write(dir.path().join(name), "sibling data").expect("write");
    }
    fs::write(dir.path().join(format!(".{deleted_id}.json.absent.00000000-0000-4000-8000-000000000005.held")), "own")
        .expect("write");
    fs::write(
        dir.path().join(format!(".{deleted_id}.json.absent.00000000-0000-4000-8000-000000000005.previous")),
        "own",
    )
    .expect("write");
    store.delete_chat(deleted_id).expect("delete");
    sibling_names.sort();
    assert_eq!(dir_names(&dir), sibling_names);
    for name in &sibling_names {
        assert_eq!(fs::read_to_string(dir.path().join(name)).expect("read"), "sibling data");
    }
}

/// ts: deleting a chat preserves dotted sibling recovery files (${deletedId}, cached=${cached})
#[test]
fn deleting_a_chat_preserves_dotted_sibling_recovery_files() {
    check_dotted_sibling("chat-1", "chat-1.json", false);
    check_dotted_sibling("chat-1", "chat-1.json", true);
    check_dotted_sibling("chat-1.json", "chat-1", false);
    check_dotted_sibling("chat-1.json", "chat-1", true);
}

/// ts: recovery and deletion preserve files with non-generated operation tokens
#[test]
fn recovery_and_deletion_preserve_files_with_non_generated_operation_tokens() {
    let dir = TempDir::new().expect("tempdir");
    let mut names: Vec<String> =
        ["notes", "00000000-0000-1000-8000-000000000000", "00000000-0000-4000-0000-000000000000"]
            .into_iter()
            .flat_map(|token| {
                ["held", "previous"].into_iter().map(move |suffix| format!(".chat-1.json.absent.{token}.{suffix}"))
            })
            .collect();
    let payload = serde_json::to_string(&json!({
        "schemaVersion": 1,
        "chatId": "chat-1",
        "links": [make_link(12)],
        "pendingCreates": []
    }))
    .expect("json");
    for name in &names {
        fs::write(dir.path().join(name), &payload).expect("write");
    }
    let store = ChatPullRequestStore::at(dir.path());
    assert!(store.list("chat-1").expect("list").is_empty());
    store.delete_chat("chat-1").expect("delete");
    names.sort();
    assert_eq!(dir_names(&dir), names);
    for name in &names {
        assert_eq!(fs::read_to_string(dir.path().join(name)).expect("read"), payload);
    }
}

//! port-of: main/services/pi-compaction-core.test.ts
//!
//! What a sync or backup tool leaves in the sessions folder never holds up the chats in it.

use std::collections::BTreeSet;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_agent_testkit::{clock, ids};
use aiden_compaction::session_store::PiCompactionSessionStore;

fn store(root: &Path) -> PiCompactionSessionStore {
    PiCompactionSessionStore::new(root, clock(), ids())
}

async fn journal(root: &Path, chat_id: &str) -> PathBuf {
    store(root).open_chat(chat_id).await.unwrap().path().to_path_buf()
}

/// A link to nowhere, a pipe and a file this user cannot read.
fn leave_strays(root: &Path) -> (PathBuf, PathBuf) {
    let (link, pipe) = (root.join("stray-link.jsonl"), root.join("stray-fifo.jsonl"));
    symlink(root.with_file_name("missing-stray-target"), &link).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let unreadable = root.join("stray-unreadable.jsonl");
    std::fs::write(&unreadable, "{private\n").unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    (link, pipe)
}

/// A pipe nobody writes to would hold the read for good.
async fn soon<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work).await.expect("a stray pipe holds nothing up")
}

/// ts: deleteChat and reconcileChats tolerate stray symlinks, FIFOs, and unreadable entries while hasChatHistory stays fail-closed
#[tokio::test]
async fn delete_and_reconcile_tolerate_stray_entries_while_has_chat_history_stays_fail_closed() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let doomed = journal(&root, "chat-delete-me").await;
    let kept = journal(&root, "chat-keep").await;
    let orphan = journal(&root, "chat-orphan").await;
    let (link, pipe) = leave_strays(&root);

    let refused = soon(store(&root).has_chat_history("chat-keep")).await.unwrap_err();
    assert!(["symbolic link", "non-regular"].iter().any(|text| refused.to_string().contains(text)), "{refused}");

    soon(store(&root).delete_chat("chat-delete-me")).await.unwrap();
    assert!(!doomed.exists());
    assert!(kept.is_file());
    assert!(!root.with_file_name("missing-stray-target").exists());

    soon(store(&root).reconcile_chats(&BTreeSet::from(["chat-keep".to_owned()]))).await.unwrap();
    assert!(!orphan.exists());
    assert!(kept.is_file());
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert!(pipe.symlink_metadata().unwrap().file_type().is_fifo());

    std::fs::remove_file(link).unwrap();
    let refused = soon(store(&root).has_chat_history("chat-keep")).await.unwrap_err();
    assert!(refused.to_string().contains("non-regular"), "{refused}");
}

/// rust-only: main refuses to open any chat while one stray link lies in the folder
#[tokio::test]
async fn a_stray_entry_never_keeps_a_chat_from_opening_its_own_journal() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let kept = journal(&root, "chat-keep").await;
    leave_strays(&root);
    assert_eq!(soon(store(&root).open_chat("chat-keep")).await.unwrap().path(), kept);
    soon(store(&root).open_chat("chat-new")).await.unwrap();

    // Its own journal turned into a link: opening must not start an empty one beside it.
    let moved = temporary.path().join("moved.jsonl");
    std::fs::rename(&kept, &moved).unwrap();
    symlink(&moved, &kept).unwrap();
    let refused = soon(store(&root).open_chat("chat-keep")).await.unwrap_err();
    assert!(refused.to_string().contains("symbolic link"), "{refused}");
}

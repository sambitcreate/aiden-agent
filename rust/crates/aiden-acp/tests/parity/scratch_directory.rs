//! port-of: main/services/acp/scratch-directory.test.ts

use std::sync::{Arc, Mutex};

use aiden_acp::scratch_directory::AcpScratchDirectories;

/// ts: a deleted chat's scratch directory is removed and other chats keep theirs
#[test]
fn a_deleted_chats_scratch_directory_is_removed_and_other_chats_keep_theirs() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("scratch");
    let scratch = AcpScratchDirectories::new(move || root.clone(), None, None);

    let deleted = scratch.directory_for("chat-a");
    let kept = scratch.directory_for("chat-b");
    std::fs::write(deleted.join("agent-notes.txt"), "left by the agent").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&deleted).unwrap().permissions().mode() & 0o777, 0o700);
    }

    scratch.forget("chat-a");

    assert!(!deleted.exists());
    assert!(kept.exists());
}

/// ts: a fallback directory used when the scratch root is unusable is removed with its chat
#[test]
fn a_fallback_directory_used_when_the_scratch_root_is_unusable_is_removed_with_its_chat() {
    let base = tempfile::tempdir().unwrap();
    let blocked_root = base.path().join("scratch");
    std::fs::write(&blocked_root, "not a directory").unwrap();
    let temp_root = base.path().join("tmp");
    std::fs::create_dir(&temp_root).unwrap();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let errors_cb = Arc::clone(&errors);
    let tr = temp_root.clone();
    let scratch = AcpScratchDirectories::new(
        move || blocked_root.clone(),
        Some(Arc::new(move || tr.clone())),
        Some(Arc::new(move |err| errors_cb.lock().unwrap().push(err.to_string()))),
    );

    let first = scratch.directory_for("chat-a");
    assert_eq!(scratch.directory_for("chat-a"), first, "the chat reuses one private fallback");
    assert_ne!(first, temp_root);
    let other = scratch.directory_for("chat-b");
    assert_eq!(errors.lock().unwrap().len(), 3);

    scratch.forget("chat-a");

    assert!(!first.exists());
    assert!(other.exists());
    assert!(temp_root.exists());
    let next = scratch.directory_for("chat-a");
    assert_ne!(next, first, "a later turn gets a fresh fallback, not a stale path");
}

/// ts: forgetting a chat never removes the shared temp folder its fallback degraded to
#[test]
fn forgetting_a_chat_never_removes_the_shared_temp_folder_its_fallback_degraded_to() {
    let base = tempfile::tempdir().unwrap();
    let blocked_root = base.path().join("scratch");
    std::fs::write(&blocked_root, "not a directory").unwrap();
    let shared_temp = base.path().join("missing-tmp");
    let st = shared_temp.clone();
    let scratch = AcpScratchDirectories::new(move || blocked_root.clone(), Some(Arc::new(move || st.clone())), None);

    assert_eq!(scratch.directory_for("chat-a"), shared_temp);
    std::fs::create_dir(&shared_temp).unwrap();
    std::fs::write(shared_temp.join("someone-else.txt"), "shared").unwrap();

    scratch.forget("chat-a");

    let entries: Vec<String> = std::fs::read_dir(&shared_temp)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["someone-else.txt"]);
}

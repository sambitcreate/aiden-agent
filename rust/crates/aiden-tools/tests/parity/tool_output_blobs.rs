//! Retained tool output as shared with the Electron app: texts in their own files, the older list
//! with the texts inline, and what a crash or a deleted chat leaves behind.
//!
//! port-of: main/services/tool-output-store.test.ts

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::RandomIds;
use aiden_tools::tool_output_store::{ToolOutputError, ToolOutputStore, tool_output_scope_str};
use serde_json::{Value, json};

const NOW: i64 = 1_000_000;
const INLINE: &str = "33333333-3333-4333-8333-333333333333";
const INTERIM: &str = "44444444-4444-4444-8444-444444444444";

fn store(root: &Path) -> ToolOutputStore {
    let root = root.to_path_buf();
    ToolOutputStore::new(Arc::new(move || root.clone()), Arc::new(|| NOW), None, Arc::new(RandomIds))
}

fn scope() -> String {
    tool_output_scope_str("scope")
}

fn read(store: &ToolOutputStore, chat: &str, handle: &str) -> Result<String, ToolOutputError> {
    let window = store.read(chat, &scope(), &HashSet::from(["run_command".to_owned()]), handle, 0, 100)?;
    Ok(window.split_once('\n').unwrap().1.to_owned())
}

fn put(store: &ToolOutputStore, chat: &str, text: &str) -> String {
    store.put(chat, &scope(), "run_command", text, &|| true).unwrap()
}

fn blob(root: &Path, handle: &str) -> PathBuf {
    root.join("tool-output-spills-blobs").join(format!("{handle}.txt"))
}

fn row(handle: &str, chat: &str, at: i64, body: (&str, Value)) -> Value {
    let mut row = json!({
        "handle": handle, "chat": tool_output_scope_str(chat), "scope": scope(), "tool": "run_command",
        "createdAt": at,
    });
    row[body.0] = body.1;
    row
}

fn stored(root: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap()
}

#[test]
fn older_inline_output_stays_readable_and_in_a_form_older_apps_read() {
    let dir = tempfile::tempdir().unwrap();
    let older = json!([row(INLINE, "chat", NOW - 1, ("text", json!("older α")))]);
    fs::write(dir.path().join("tool-output-spills.json"), older.to_string()).unwrap();
    let store = store(dir.path());
    let new = put(&store, "chat", "newer 𝒳");
    assert_eq!(read(&store, "chat", INLINE).unwrap(), "older α");
    assert_eq!(read(&store, "chat", &new).unwrap(), "newer 𝒳");
    assert_eq!(stored(dir.path(), "tool-output-spills.json"), older);
    let listed = stored(dir.path(), "tool-output-spills-v2.json");
    assert_eq!(listed[0]["length"], 8, "UTF-16 units");
    assert!(listed[0].get("text").is_none());
}

#[test]
fn deleting_a_chat_deletes_its_texts_from_both_lists() {
    let dir = tempfile::tempdir().unwrap();
    let older = [("gone", INLINE), ("kept", INTERIM)].map(|(chat, id)| row(id, chat, NOW, ("text", json!(chat))));
    fs::write(dir.path().join("tool-output-spills.json"), json!(older).to_string()).unwrap();
    let store = store(dir.path());
    let (gone, kept) = (put(&store, "gone", "gone"), put(&store, "kept", "kept"));
    store.delete_by_chat("gone").unwrap();
    assert!(!blob(dir.path(), &gone).exists());
    assert_eq!(stored(dir.path(), "tool-output-spills.json"), json!([older[1]]));
    assert_eq!(read(&store, "kept", &kept).unwrap(), "kept");
}

#[test]
fn a_changed_or_missing_text_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let handle = put(&store, "chat", "text");
    fs::write(blob(dir.path(), &handle), "longer text").unwrap();
    assert!(read(&store, "chat", &handle).unwrap_err().to_string().contains("unavailable"));
    fs::remove_file(blob(dir.path(), &handle)).unwrap();
    assert!(read(&store, "chat", &handle).unwrap_err().to_string().contains("unavailable"));
}

#[test]
fn a_text_left_by_a_crash_is_swept_and_a_refused_put_leaves_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let handle = put(&store, "chat", "text");
    fs::write(blob(dir.path(), INTERIM), "left behind").unwrap();
    store.prune_expired().unwrap();
    assert!(!blob(dir.path(), INTERIM).exists());

    // The turn stops being current after the text was written, before it is listed.
    let calls = std::cell::Cell::new(0);
    let refused = store.put("chat", &scope(), "run_command", "late", &|| calls.replace(calls.get() + 1) == 0);
    assert!(refused.is_err());
    assert_eq!(fs::read_dir(dir.path().join("tool-output-spills-blobs")).unwrap().count(), 1);
    assert_eq!(read(&store, "chat", &handle).unwrap(), "text");
}

#[test]
fn an_unreadable_list_is_kept_and_its_texts_are_not_swept() {
    let dir = tempfile::tempdir().unwrap();
    let handle = put(&store(dir.path()), "chat", "text");
    fs::write(dir.path().join("tool-output-spills-v2.json"), "[{ cut off").unwrap();
    store(dir.path()).prune_expired().unwrap();
    assert!(blob(dir.path(), &handle).exists());
}

/// ts: ToolOutputStore migrates intermediate mixed v1 externalized rows into the v2 index idempotently
#[test]
fn rows_an_interim_version_put_in_the_older_list_move_to_the_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let inline = row(INLINE, "chat", NOW - 2, ("text", json!("inline")));
    let interim = row(INTERIM, "chat", NOW - 1, ("length", json!(7)));
    fs::create_dir(dir.path().join("tool-output-spills-blobs")).unwrap();
    fs::write(blob(dir.path(), INTERIM), "interim").unwrap();
    fs::write(dir.path().join("tool-output-spills.json"), json!([inline, interim]).to_string()).unwrap();
    for _ in 0..2 {
        let store = store(dir.path());
        assert_eq!(read(&store, "chat", INTERIM).unwrap(), "interim");
        assert_eq!(read(&store, "chat", INLINE).unwrap(), "inline");
        store.prune_expired().unwrap();
        assert_eq!(stored(dir.path(), "tool-output-spills.json"), json!([inline]));
        assert_eq!(stored(dir.path(), "tool-output-spills-v2.json"), json!([interim]));
    }
}

#[test]
fn a_symlinked_text_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("tool-output-spills-blobs")).unwrap();
    let error = store(dir.path()).put("chat", &scope(), "run_command", "text", &|| true).unwrap_err();
    assert_eq!(error.to_string(), "Tool output storage directory is invalid.");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

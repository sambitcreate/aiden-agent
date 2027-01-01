//! Rollback of a turn from the chat, through the real app (`git:rollbackTurn`,
//! `turn-footer-checkpoint-actions.tsx`). Rust-only: main has no e2e of it.
//!
//! Loopback only; real Git in temporary repositories, never the person's.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use aiden_chats::NewChat;
use aiden_desktop::environment_ui::ReviewSubtab;
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options};
use aiden_json::{Value, json};

use super::{call, checkpoints, launched, open_id, script, settled, write};
use crate::follow_through_lifecycle::off_the_window;
use crate::local_host_adapter::open_chat;
use crate::managed_worktree::setup_hooks::git;

pub(super) const MAIN_CHECKOUT: &str = "Rollback is only allowed in an isolated managed worktree so shared repository checkouts \
                             are never overwritten. View the turn diff or copy a reverse patch instead.";
const DIVERGED: &str = "Rollback is blocked because files or HEAD changed after this turn finished. View the turn \
                        diff or copy a reverse patch instead.";
pub(super) const SHARED: &str = "Rollback is blocked because another active chat shares this worktree checkout. View the turn \
                      diff or copy a reverse patch instead.";
const CHILD: &str = "Rollback is blocked because a child chat with recorded edits shares this worktree. View the turn \
                     diff or copy a reverse patch instead.";
const GENERATING: &str = "Cannot roll back while this chat is actively generating. Stop or wait for the current turn \
                          to finish first.";

pub(super) const BEFORE: &str = "one\ntwo\n";
pub(super) const AFTER: &str = "one\nchanged by the turn\n";

/// A repository with one file and one that Git ignores.
pub(super) fn seed(folder: &Path) {
    git(folder, &["init", "-q", "-b", "main"]);
    std::fs::write(folder.join("notes.txt"), BEFORE).unwrap();
    std::fs::write(folder.join(".gitignore"), "*.log\n").unwrap();
    git(folder, &["add", "."]);
    git(folder, &["commit", "-q", "-m", "Initial commit"]);
}

/// The app over a repository, the open chat in a worktree Aiden made of it.
pub(super) fn in_worktree(options: Options) -> (AppHarness, String, PathBuf) {
    let mut app = launched(options.with_workspace("Aiden E2E workspace"));
    seed(app.workspace_dir());
    let made = off_the_window(&mut app, |worktrees| {
        worktrees.create(None, E2E_WORKSPACE_ID, "feature/rollback", None).expect("the worktree")
    });
    let text = |key: &str| made.get(key).and_then(Value::as_str).expect("saved worktree").to_owned();
    let (id, folder) = (text("id"), PathBuf::from(text("folderPath")));
    app.h.update(|s, _| {
        s.reload_workspaces();
        s.new_chat(Some(&id));
        s.sync();
    });
    app.pump();
    (app, id, folder)
}

/// A turn that changes `notes.txt` and adds a file.
pub(super) fn change_files(app: &mut AppHarness, prompt: &str) {
    script(app, prompt, vec![write("notes.txt", AFTER), write("docs/new.txt", "new\n")], "Changed both files.");
    app.send(prompt);
    app.wait_for_reply("Changed both files.");
    settled(app);
    app.wait_until("the turn's footer", |a| a.button("Rollback").is_some());
}

pub(super) fn read(folder: &Path, name: &str) -> String {
    std::fs::read_to_string(folder.join(name)).unwrap_or_default()
}

fn confirm(app: &mut AppHarness) {
    app.click_button("Rollback");
    app.wait_until("the second step", |a| a.has_text("Restore pre-turn files?"));
    app.click_button("Confirm");
}

fn refused_with(app: &mut AppHarness, folder: &Path, reason: &str) {
    confirm(app);
    app.wait_until("the refusal", |a| a.has_text(reason));
    assert_eq!(read(folder, "docs/new.txt"), "new\n", "nothing was touched");
    assert_eq!(checkpoints(app, &open_id(app)).last().and_then(|kept| kept.get("rolledBackAt")).cloned(), None);
    assert!(app.button("View turn diff").is_some() && app.button("Copy reverse patch").is_some());
}

/// The files are as they were, whatever Git ignores stays, and the reply says so after a restart.
#[test]
fn a_turn_in_a_worktree_of_its_own_is_rolled_back_after_a_second_step() {
    let (mut app, _, folder) = in_worktree(Options::default());
    std::fs::write(folder.join("own.log"), "the person's\n").unwrap();
    change_files(&mut app, "Change it");
    assert_eq!(read(&folder, "notes.txt"), AFTER);
    assert!(app.button("2 files changed, 2 added and 1 removed lines").is_some());

    app.click_button("Rollback");
    app.wait_until("the second step", |a| a.has_text("Restore pre-turn files?"));
    assert_eq!(read(&folder, "notes.txt"), AFTER, "the first press changes nothing");
    app.click_button("Cancel");
    assert!(app.button("Rollback").is_some() && !app.has_text("Restore pre-turn files?"));

    confirm(&mut app);
    app.wait_until("the rollback", |a| a.has_text("Rolled back"));
    assert_eq!(read(&folder, "notes.txt"), BEFORE);
    assert!(!folder.join("docs/new.txt").exists());
    assert_eq!(read(&folder, "own.log"), "the person's\n");
    assert_eq!(git(&folder, &["status", "--porcelain"]), "");

    let chat = open_id(&app);
    let kept = checkpoints(&app, &chat);
    assert!(kept[0].get("rolledBackAt").and_then(Value::as_i64).is_some(), "{kept:?}");
    // The next turn starts from the files as they are now.
    change_files(&mut app, "Once more");
    assert!(app.has_text("Rolled back"), "the first turn still says so");
    let mut app = app.relaunch();
    open_chat(&mut app, &chat);
    app.wait_until("the chat again", |a| a.has_text("Rolled back") && a.button("Rollback").is_some());
    assert_eq!(read(&folder, "notes.txt"), AFTER);
}

/// In the person's own checkout nothing is written; the diff and a patch that applies are offered.
#[test]
fn the_main_checkout_is_never_rolled_back_and_offers_a_patch_instead() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_path_buf();
    seed(&folder);
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    change_files(&mut app, "Change it");

    refused_with(&mut app, &folder, MAIN_CHECKOUT);
    assert_eq!(read(&folder, "notes.txt"), AFTER);
    app.click_button("Copy reverse patch");
    app.wait_until("the copy", |a| a.button("Copied patch").is_some());
    let patch = clipboard.text().expect("the patch").to_string();
    let file = app.root().join("reverse.patch");
    std::fs::write(&file, patch).unwrap();
    git(&folder, &["apply", &file.to_string_lossy()]);
    assert_eq!(read(&folder, "notes.txt"), BEFORE);
    assert!(!folder.join("docs/new.txt").exists());

    app.click_button("View turn diff");
    app.wait_until("Review on the turn", |a| {
        a.state().environment_ui.review_subtab == ReviewSubtab::Turn && a.has_text("Turn 1 \u{b7} 2 files")
    });
}

/// A patch over the limit is cut. The clipboard keeps what it had, and the footer says why.
#[test]
fn a_cut_reverse_patch_is_never_copied() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_path_buf();
    seed(&folder);
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    let large =
        json!({ "command": "yes 'a line of the large file' | head -n 14000 > large.txt", "description": "Writes" });
    script(&app, "Change it", vec![write("docs/new.txt", "new\n"), call("run_command", &large)], "Changed both files.");
    app.send("Change it");
    app.wait_for_reply("Changed both files.");
    settled(&mut app);
    app.wait_until("the turn's footer", |a| a.button("Rollback").is_some());

    refused_with(&mut app, &folder, MAIN_CHECKOUT);
    app.click_button("Copy reverse patch");
    app.wait_until("the reason", |a| a.has_text_containing("so a copy would be incomplete"));
    assert_eq!(clipboard.text(), None);
    assert!(app.button("Copied patch").is_none());
}

/// Whoever else could be in the worktree keeps it from being overwritten, and so does any change
/// since the turn; once none of it holds, the same button works.
#[test]
fn others_in_the_worktree_and_later_changes_refuse() {
    let (mut app, id, folder) = in_worktree(Options::default());
    change_files(&mut app, "Change it");
    let chats = app.state().services.chats.clone();
    let started = json!({ "version": 1, "kind": "chat", "chatId": open_id(&app), "at": 5 });
    let make = |started_by: Option<Value>, ephemeral: bool| {
        let new = NewChat { workspace_id: Some(id.clone()), started_by, ephemeral, ..NewChat::default() };
        let chat = chats.create(new).expect("another chat");
        chat.get("id").and_then(Value::as_str).expect("its id").to_owned()
    };

    let other = make(None, false);
    refused_with(&mut app, &folder, SHARED);
    chats.remove(&other).expect("delete");

    let child = make(Some(started), true);
    let mut checkpoint = checkpoints(&app, &open_id(&app)).remove(0);
    checkpoint.insert("turnId", "child-turn".into());
    let mut reply = json!({ "role": "assistant", "content": "Did it." });
    reply.as_object_mut().unwrap().insert("turnCheckpoint", Value::Object(checkpoint));
    chats.append_message(&child, &reply, aiden_chats::AppendMeta::default()).expect("its reply");
    refused_with(&mut app, &folder, CHILD);
    chats.remove(&child).expect("delete");

    std::fs::write(folder.join("later.txt"), "the person's\n").unwrap();
    refused_with(&mut app, &folder, DIVERGED);
    assert_eq!(read(&folder, "later.txt"), "the person's\n");
    std::fs::remove_file(folder.join("later.txt")).unwrap();

    app.provider.hold_completions();
    app.send("Go on");
    app.wait_until("the held response", |a| a.button("Stop generating").is_some());
    refused_with(&mut app, &folder, GENERATING);
    app.provider.release_completions();
    settled(&mut app);

    // The later turn changed nothing, so the files are still those of the first one.
    confirm(&mut app);
    app.wait_until("the rollback", |a| a.has_text("Rolled back"));
    assert_eq!(read(&folder, "notes.txt"), BEFORE);
}

/// The app over [`in_worktree`], its Git waiting before `command` of a rollback once `armed` is there:
/// `ready` says that it waits, `go` lets it on.
fn held_before(command: &str) -> (tempfile::TempDir, AppHarness, String, PathBuf) {
    let programs = tempfile::tempdir().unwrap();
    let at = programs.path().display().to_string();
    let script = format!(
        "#!/bin/sh\nif [ -e '{at}/armed' ] && [ \"$1\" = {command} ]; then\n  : > '{at}/ready'\n  tries=0\n  \
         while [ ! -e '{at}/go' ] && [ $tries -lt 400 ]; do tries=$((tries + 1)); sleep 0.05; done\nfi\n\
         exec /usr/bin/git \"$@\"\n"
    );
    let program = programs.path().join("git");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (mut app, id, folder) = in_worktree(Options::default().with_programs(programs.path().to_path_buf()));
    change_files(&mut app, "Change it");
    std::fs::write(programs.path().join("armed"), "").unwrap();
    confirm(&mut app);
    app.wait_until("the write is ready", |_| programs.path().join("ready").exists());
    assert!(app.has_text("Rolling back\u{2026}"));
    (programs, app, id, folder)
}

/// Everything is ready for the write; then a chat starts in the worktree. The last check sees it.
#[test]
fn a_chat_that_comes_in_right_before_the_write_stops_it() {
    let (programs, mut app, id, folder) = held_before("read-tree");
    // The chat's own next message waits for the files.
    app.send("Now");
    app.wait_until("the message to wait", |a| {
        a.has_text_containing("Aiden is restoring files for this chat. Try again in a moment.")
    });
    let new = NewChat { workspace_id: Some(id), ..NewChat::default() };
    app.state().services.chats.create(new).expect("another chat");
    std::fs::write(programs.path().join("go"), "").unwrap();
    app.wait_until("the refusal", |a| a.has_text(SHARED));
    assert_eq!(read(&folder, "notes.txt"), AFTER);
    assert_eq!(read(&folder, "docs/new.txt"), "new\n");
}

/// Refused while Settings covers the chat: back in it, the footer offers Rollback again.
#[test]
fn a_rollback_refused_behind_another_page_does_not_stay_at_rolling_back() {
    let (programs, mut app, id, _folder) = held_before("read-tree");
    let chat = open_id(&app);
    app.click_button("Settings");
    app.wait_until("Settings", |a| a.state().open_chat_id().is_none());
    let new = NewChat { workspace_id: Some(id), ..NewChat::default() };
    app.state().services.chats.create(new).expect("another chat");
    std::fs::write(programs.path().join("go"), "").unwrap();
    app.wait_until("the refusal", |a| a.has_text(SHARED));
    app.wait_for_toasts_to_clear();
    open_chat(&mut app, &chat);
    // The reason was a toast over Settings, as in main when the footer is gone.
    app.wait_until("the footer", |a| a.button("Rollback").is_some());
    assert!(!app.has_text("Rolling back\u{2026}"));
}

/// The keyboard is where it was before the second step took its place.
#[test]
fn a_refused_rollback_gives_the_keyboard_back() {
    let (programs, mut app, id, _folder) = held_before("read-tree");
    let new = NewChat { workspace_id: Some(id), ..NewChat::default() };
    app.state().services.chats.create(new).expect("another chat");
    std::fs::write(programs.path().join("go"), "").unwrap();
    app.wait_until("the refusal", |a| a.has_text(SHARED));
    app.wait_until("the keyboard on Rollback", |a| {
        a.h.focused().is_some_and(|key| key.starts_with("turn-checkpoint-") && key.ends_with("-rollback"))
    });
}

/// Quitting in the middle of the write waits until every file is back and the chat says so.
#[test]
fn quitting_waits_for_the_files_that_are_being_put_back() {
    let (programs, app, _, folder) = held_before("checkout-index");
    assert_eq!(read(&folder, "notes.txt"), AFTER, "not written yet");
    let chat = open_id(&app);
    let go = programs.path().join("go");
    let slow = std::thread::spawn(move || {
        aiden_e2e::pause(std::time::Duration::from_secs(3));
        std::fs::write(go, "").unwrap();
    });
    let app = app.relaunch_with(|_| assert_eq!(read(&folder, "notes.txt"), BEFORE, "written before the quit ended"));
    slow.join().unwrap();
    assert!(checkpoints(&app, &chat)[0].get("rolledBackAt").is_some());
}

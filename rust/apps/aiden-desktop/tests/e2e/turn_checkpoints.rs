//! Each turn in a Git folder is recorded before and after it, through the real app
//! (`capturePreTurnCheckpoint` / `capturePostTurnCheckpointAndPrune` in `llm-client.ts`, and the
//! refs a deleted chat leaves in `chat-application-service.ts`). Rust-only: main proves this over
//! its Git service only.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

mod review_tab;
mod rollback;

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_chats::NewChat;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_WORKSPACE_ID, Options, ScriptedCall, ToolScenario};
use aiden_git::TurnDiffInput;
use aiden_json::{Object, Value, json};

use crate::follow_through_lifecycle::off_the_window;
use crate::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn};
use crate::managed_worktree::setup_hooks::git;

const REFS: &str = "refs/aiden/checkpoints";

/// `folder` as a repository whose person is in the middle of something: a staged file, an edited
/// one and an untracked one.
fn seed_repository(folder: &Path) {
    git(folder, &["init", "-q", "-b", "main"]);
    std::fs::write(folder.join("notes.txt"), "one\n").unwrap();
    git(folder, &["add", "notes.txt"]);
    git(folder, &["commit", "-q", "-m", "Initial commit"]);
    std::fs::write(folder.join("staged.txt"), "staged\n").unwrap();
    git(folder, &["add", "staged.txt"]);
    std::fs::write(folder.join("staged.txt"), "staged, then edited\n").unwrap();
    std::fs::write(folder.join("untracked.txt"), "untracked\n").unwrap();
}

fn launched(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options.with_env("AIDEN_ANALYTICS", "0"));
    app.finish_lm_studio_onboarding();
    app
}

fn in_repository() -> AppHarness {
    let app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    seed_repository(app.workspace_dir());
    app
}

fn call(name: &str, arguments: &Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().expect("an object").clone() }
}

fn write(path: &str, content: &str) -> ScriptedCall {
    call("write_file", &json!({ "path": path, "content": content }))
}

fn script(app: &AppHarness, prompt: &str, calls: Vec<ScriptedCall>, reply: &str) {
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: reply.to_owned() };
    app.provider.enqueue_tool_scenario(scenario).expect("enqueue the turn");
}

fn settled(app: &mut AppHarness) {
    app.wait_until("the turn to settle", |a| a.state().turns.live.is_empty());
}

fn open_id(app: &AppHarness) -> String {
    app.state().open_chat_id().expect("the chat is open").to_owned()
}

/// The saved chat's checkpoints, oldest first.
fn checkpoints(app: &AppHarness, chat_id: &str) -> Vec<Object> {
    let chat = app.state().services.chats.get(chat_id).expect("read the chat").expect("the chat");
    let messages = chat.get("messages").and_then(Value::as_array).expect("messages");
    messages.iter().filter_map(|message| message.get("turnCheckpoint")?.as_object().cloned()).collect()
}

fn text<'a>(checkpoint: &'a Object, key: &str) -> &'a str {
    checkpoint.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn refs(folder: &Path) -> Vec<String> {
    git(folder, &["for-each-ref", "--format=%(refname)", REFS]).lines().map(str::to_owned).collect()
}

/// The patch of what `checkpoint`'s turn changed.
fn patch(app: &AppHarness, folder: &Path, checkpoint: &Object) -> String {
    let commit = |key: &str| Some(text(checkpoint, key).to_owned()).filter(|value| !value.is_empty());
    let input = TurnDiffInput {
        pre_ref: text(checkpoint, "preRef").to_owned(),
        post_ref: text(checkpoint, "postRef").to_owned(),
        pre_head: commit("preHead"),
        post_head: commit("postHead"),
        ..TurnDiffInput::default()
    };
    app.state().services.git.diff_turn_checkpoints(folder, &input, None).expect("the turn's diff").patch
}

/// The person's branch, staged files and working tree, and the bytes of their files.
fn person_state(folder: &Path) -> (String, String, Vec<Vec<u8>>) {
    let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
    (
        git(folder, &["rev-parse", "HEAD"]) + &git(folder, &["symbolic-ref", "HEAD"]),
        git(folder, &["ls-files", "--stage"]),
        vec![read("notes.txt"), read("staged.txt"), read("untracked.txt")],
    )
}

#[test]
fn a_turn_that_writes_files_saves_what_it_changed_and_leaves_the_persons_work_alone() {
    let mut app = in_repository();
    let folder = app.workspace_dir().to_path_buf();
    let before = person_state(&folder);
    let calls = vec![write("first.txt", "first\n"), write("docs/second.txt", "second\nline\n")];
    script(&app, "Write two files", calls, "Both files are there.");
    app.send("Write two files");
    app.wait_for_reply("Both files are there.");
    settled(&mut app);

    assert_eq!(person_state(&folder), before);
    let chat_id = open_id(&app);
    let recorded = checkpoints(&app, &chat_id);
    let [checkpoint] = &recorded[..] else { panic!("one checkpoint: {recorded:?}") };
    let turn_id = text(checkpoint, "turnId");
    let names = [format!("{REFS}/{chat_id}/{turn_id}/post"), format!("{REFS}/{chat_id}/{turn_id}/pre")];
    assert_eq!(refs(&folder), names, "one pair of refs, named as main names them");
    assert_eq!([text(checkpoint, "postRef"), text(checkpoint, "preRef")], [&names[0], &names[1]]);
    let count = |key: &str| checkpoint.get(key).and_then(Value::as_i64);
    assert_eq!([count("fileCount"), count("additions"), count("deletions")], [Some(2), Some(3), Some(0)]);
    let patch = patch(&app, &folder, checkpoint);
    assert!(patch.contains("+first") && patch.contains("+line"), "{patch}");
    assert!(!patch.contains("untracked") && !patch.contains("staged"), "only what the turn changed: {patch}");

    // A turn that only answers keeps its pair too, and changed nothing.
    app.send("Thanks");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    settled(&mut app);
    let recorded = checkpoints(&app, &chat_id);
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[1].get("fileCount").and_then(Value::as_i64), Some(0));
    assert_eq!(refs(&folder).len(), 4);
}

/// The turn stopped while its command still ran: what it had written by then is recorded.
#[test]
fn a_turn_stopped_in_the_middle_is_recorded_as_far_as_it_came() {
    let mut app = in_repository();
    let folder = app.workspace_dir().to_path_buf();
    let calls = vec![
        write("half.txt", "half\n"),
        call("run_command", &json!({ "command": "touch started; sleep 30", "description": "Waits" })),
    ];
    script(&app, "Do both", calls, "Never said.");
    app.send("Do both");
    app.wait_until("the command to run", |_| folder.join("started").exists());
    app.click_button("Stop generating");
    settled(&mut app);

    let recorded = checkpoints(&app, &open_id(&app));
    let [checkpoint] = &recorded[..] else { panic!("one checkpoint: {recorded:?}") };
    let patch = patch(&app, &folder, checkpoint);
    assert!(patch.contains("+half") && patch.contains("b/started"), "{patch}");
}

#[test]
fn a_turn_in_a_plain_folder_has_no_checkpoint_and_ends_as_ever() {
    let mut app = launched(Options::default().with_workspace("Aiden E2E workspace"));
    script(&app, "Write one file", vec![write("one.txt", "one\n")], "It is there.");
    app.send("Write one file");
    app.wait_for_reply("It is there.");
    settled(&mut app);
    assert_eq!(checkpoints(&app, &open_id(&app)), Vec::<Object>::new());
    assert!(!app.workspace_dir().join(".git").exists());
}

/// A goal's round and a message that waited in the queue start without the person's Send.
#[test]
fn queued_messages_and_goal_rounds_are_recorded_like_a_sent_message() {
    let mut app = in_repository();
    app.provider.hold_completions();
    app.send("First");
    app.wait_until("the held response", |a| a.button("Stop generating").is_some());
    app.fill(aiden_feature_composer::COMPOSER_INPUT_KEY, "Second, from the queue");
    app.wait_until("the queue button", |a| {
        a.button("Queue message").is_some() && !a.is_disabled("button", "Queue message")
    });
    app.press("Enter");
    app.provider.release_completions();
    let chat_id = open_id(&app);
    app.wait_until("both turns recorded", |a| checkpoints(a, &chat_id).len() == 2);
    settled(&mut app);

    app.h.update(|s, _| {
        s.set_goal_check(&chat_id, "echo still-red; exit 3").expect("set the goal");
    });
    app.wait_until("the goal's round recorded", |a| checkpoints(a, &chat_id).len() >= 3);
    app.h.update(|s, _| s.clear_goal(&chat_id));
}

#[test]
fn a_paired_phones_turn_is_recorded() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let folder = app.workspace_dir().to_path_buf();
    seed_repository(&folder);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    script(&app, "Write from the phone", vec![write("phone.txt", "phone\n")], "Written for the phone.");
    phone_turn(port, &credential, &chat_id, "turn-start-key-record001", "Write from the phone");
    app.wait_until("the phone's turn recorded", |a| checkpoints(a, &chat_id).len() == 1);
    let recorded = checkpoints(&app, &chat_id);
    assert!(patch(&app, &folder, &recorded[0]).contains("+phone"));
    assert_eq!(refs(&folder).len(), 2);
}

/// Sends one message in a chat of its own in `workspace_id` and returns the chat.
fn chat_with_a_turn(app: &mut AppHarness, workspace_id: &str, id: &str) -> String {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create the chats folder");
    let chats = &app.state().services.chats;
    chats
        .create(NewChat {
            id: Some(id.to_owned()),
            title: Some(id.to_owned()),
            workspace_id: Some(workspace_id.to_owned()),
            ..NewChat::default()
        })
        .expect("create the chat");
    app.h.update(|s, _| s.reload_chats());
    open_chat(app, id);
    app.send("Hello");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    settled(app);
    assert_eq!(checkpoints(app, id).len(), 1);
    id.to_owned()
}

fn delete_chat(app: &mut AppHarness, chat_id: &str) {
    let mut deleted = Ok(());
    app.h.update(|s, _| deleted = aiden_shell::host::SidebarHost::delete_chat(s, chat_id));
    deleted.expect("the window deletes the chat");
}

/// Deleting a chat deletes its refs and no other chat's, also when the folder of its worktree is
/// gone and only the repository still has them.
#[test]
fn deleting_a_chat_deletes_its_refs_even_when_its_worktrees_folder_is_gone() {
    let mut app = in_repository();
    let repository = app.workspace_dir().to_path_buf();
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    let kept = chat_with_a_turn(&mut app, E2E_WORKSPACE_ID, "checkpoints-kept");
    let gone = chat_with_a_turn(&mut app, E2E_WORKSPACE_ID, "checkpoints-gone");
    let worktree = off_the_window(&mut app, move |worktrees| {
        worktrees.create(None, E2E_WORKSPACE_ID, "feature/checkpoints", None).expect("the worktree")
    });
    app.h.update(|s, _| {
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    let field = |key: &str| worktree.get(key).and_then(Value::as_str).expect("saved worktree").to_owned();
    let away = chat_with_a_turn(&mut app, &field("id"), "checkpoints-away");
    assert_eq!(refs(&repository).len(), 6);

    delete_chat(&mut app, &gone);
    app.wait_until("the deleted chat's refs to go", |_| refs(&repository).len() == 4);
    std::fs::remove_dir_all(PathBuf::from(field("folderPath"))).unwrap();
    delete_chat(&mut app, &away);
    app.wait_until("the worktree chat's refs to go", |_| refs(&repository).len() == 2);
    assert!(refs(&repository).iter().all(|name| name.starts_with(&format!("{REFS}/{kept}/"))));
    assert!(Command::new("git").arg("-C").arg(&repository).args(["fsck", "--no-dangling"]).status().unwrap().success());
}

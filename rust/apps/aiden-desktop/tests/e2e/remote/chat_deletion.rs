//! `DELETE /chats/{id}` from a paired phone removes what deleting the chat in the window removes, as
//! in main (`aiden-remote-chats.ts:3676-3689` calls the window's `chatApplicationService.remove`):
//! a reply that still runs stops first, and the private history of the chat's helpers goes too.

use std::path::Path;

use aiden_e2e::AppHarness;
use aiden_json::json;

use crate::helper_permissions::{allow_button, call, scenario};
use crate::remote_window_approval::launch_and_pair;
use crate::session_end_on_delete::{chat_revision, delete_from_phone};

const DONE: &str = "The scout has looked.";

/// The files under `folder` that hold `text`.
fn files_with(folder: &Path, text: &str) -> Vec<String> {
    let (mut folders, mut found) = (vec![folder.to_path_buf()], Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if std::fs::read(&path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(text)) {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

fn open_chat_id(app: &AppHarness) -> String {
    app.state().open_chat_id().expect("the chat").to_owned()
}

fn chat_is_gone(app: &AppHarness, chat_id: &str) -> bool {
    app.state().services.chats.get(chat_id).is_ok_and(|chat| chat.is_none())
}

#[test]
fn a_phones_delete_removes_the_private_history_of_the_chats_helpers() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    let task = "E2E scout of a chat that a phone deletes";
    scenario(&app, task, Vec::new(), "The scout found nothing.");
    let prompt = "Send a scout, then a phone deletes this chat.";
    let helper = json!({
        "execution": "foreground",
        "capabilities": { "workspaceRead": true, "workspaceWrite": false, "web": false, "mcp": [] },
        "tasks": [{ "role": "scout", "label": "Look around", "task": task }]
    });
    scenario(&app, prompt, vec![call("subagent", helper)], DONE);
    app.send_with_button(prompt);
    app.wait_until("the turn ends", |a| a.has_text_containing(DONE) && a.button("Stop generating").is_none());

    let profile = app.paths().user_data.clone();
    let of_helpers = |text: &str| {
        let mut files = files_with(&profile, text);
        files.retain(|file| file.contains("/subagent-"));
        files
    };
    app.wait_until("the helper's history is saved", |_| !of_helpers("The scout found nothing.").is_empty());
    let chat_id = open_chat_id(&app);
    let saved = of_helpers(&chat_id);

    let (status, body) = delete_from_phone(port, &credential, &chat_id, "an-older-revision");
    assert_eq!(status, 409, "a phone that has not seen the chat's last change deletes nothing: {body}");
    assert_eq!(of_helpers(&chat_id), saved);
    assert!(!chat_is_gone(&app, &chat_id));

    let revision = chat_revision(port, &credential, &chat_id);
    let (status, body) = delete_from_phone(port, &credential, &chat_id, &revision);
    assert_eq!(status, 204, "the phone deletes the chat: {body}");
    assert!(chat_is_gone(&app, &chat_id));
    for text in [task, "The scout found nothing."] {
        assert_eq!(files_with(&profile, text), Vec::<String>::new(), "nothing keeps what the helper was told and said");
    }
    let pending = app.state().services.subagents_core.pending_chat_deletions().expect("the deletions");
    assert!(pending.is_empty(), "the deletion is finished: {pending:?}");
}

#[test]
fn a_phones_delete_stops_the_reply_that_still_runs() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    let prompt = "Run a command, but a phone deletes this chat first.";
    let command = json!({ "command": "echo ran > ran.txt", "description": "Leave a file" });
    let turn = scenario(&app, prompt, vec![call("run_command", command)], "The command ran.");
    app.send_with_button(prompt);
    app.wait_until("the command's card", |a| allow_button(a).is_some());
    let chat_id = open_chat_id(&app);

    let revision = chat_revision(port, &credential, &chat_id);
    let (status, body) = delete_from_phone(port, &credential, &chat_id, &revision);
    assert_eq!(status, 204, "the phone deletes the chat: {body}");
    let service = app.state().services.background.as_ref().expect("the app started").service.clone();
    assert!(!service.is_busy(&chat_id), "its reply had stopped by then");
    assert!(chat_is_gone(&app, &chat_id));
    app.wait_until("the window lets go of the reply", |a| {
        allow_button(a).is_none() && a.button("Stop generating").is_none() && a.state().turns.live.is_empty()
    });
    assert!(chat_is_gone(&app, &chat_id), "what was left of the reply brought nothing back");
    assert!(!app.workspace_dir().join("ran.txt").exists() && !turn.state().completed, "the command never ran");
}

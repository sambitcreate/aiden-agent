//! rust-only: the approval card of a chat on another computer is the one of a chat here
//! (`remote-chat-view.tsx:1112-1127`): two real desktop apps on loopback, and the keys answer it. (A command
//! is never allowed from another computer: `phoneMayAllow`, `aiden-remote-host-runs.ts:385`.)

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

use super::{launch, launch_with, paired_chat, wait_both};

fn asks_to_write(mac_b: &AppHarness, prompt: &str, answer: &str) {
    let mut arguments = Object::new();
    arguments.insert("path", Value::from("build.md"));
    arguments.insert("content", Value::from(answer));
    let calls = vec![ScriptedCall { name: "write_file".to_owned(), arguments }];
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text: answer.to_owned() };
    mac_b.provider.enqueue_tool_scenario(scenario).expect("the scenario");
}

#[test]
fn an_approval_on_another_computer_is_answered_with_the_keys() {
    let mut mac_a = launch("Laptop project");
    let mut mac_b = launch_with(Options::default().with_workspace("Studio project").with_workspace_permission("ask"));
    paired_chat(&mut mac_a, &mut mac_b);

    asks_to_write(&mac_b, "Write the build notes", "Written.");
    mac_a.send("Write the build notes");
    wait_both(&mut mac_a, &mut mac_b, "the card on Mac A", |a, _| a.button("Allow once").is_some());
    let says = "Create or replace file: build.md";
    assert!(mac_a.has_text(says), "{}", mac_a.h.tree());
    mac_a.press("Meta+Enter");
    wait_both(&mut mac_a, &mut mac_b, "Mac B goes on", |a, _| a.has_text("Written.") && a.button("Deny").is_none());

    asks_to_write(&mac_b, "Write them again", "Left as they were.");
    mac_a.send("Write them again");
    wait_both(&mut mac_a, &mut mac_b, "the second card", |a, _| a.button("Allow once").is_some());
    // The keyboard is on nothing: the whole window hears the keys (approval-shortcuts.ts:107).
    mac_a.h.update(|_, tx| tx.blur());
    mac_a.pump();
    assert_eq!(mac_a.h.focused(), None);
    mac_a.press("Meta+Backspace");
    wait_both(&mut mac_a, &mut mac_b, "Mac B goes on without it", |a, _| a.has_text("Left as they were."));
    let notes = mac_b.workspace_dir().join("build.md");
    assert_eq!(std::fs::read_to_string(notes).unwrap(), "Written.", "only the allowed one was written");
}

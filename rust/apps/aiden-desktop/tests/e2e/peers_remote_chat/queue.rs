//! rust-only: follow-ups that wait on this Mac for a chat on another one (`useChatMessageQueue` in
//! renderer/main/remote-chat-view.tsx): two real desktop apps on loopback.
//! A queue belongs to its chat, so it stays when the window shows another page; Stop pauses it;
//! a queued row can be edited, reordered, steered and deleted; and it goes away with its chat.

use aiden_e2e::AppHarness;
use aiden_json::Value;

use crate::chat_message_queue::{pick_skill, save_skill};

use super::{launch, paired_chat, remote_chat_id, wait_both};

fn queued(app: &AppHarness) -> Vec<String> {
    app.state().composer_snap.queued.iter().map(|row| row.text.clone()).collect()
}

/// How many model calls on Mac B end with the prompt `text`.
fn asked(mac_b: &AppHarness, text: &str) -> usize {
    let last_prompt = |body: &Value| {
        let messages = body.get("messages").and_then(Value::as_array)?;
        messages
            .iter()
            .rev()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .map(|m| m.get("content").map(aiden_json::to_string).unwrap_or_default())
            .find(|content| !content.contains("<state_update>") && !content.contains("<turn_note>"))
    };
    mac_b
        .provider
        .requests()
        .iter()
        .filter(|r| last_prompt(&r.body).is_some_and(|prompt| prompt.contains(text)))
        .count()
}

/// A run on Mac B that Mac A started and that has not finished.
fn held_run(mac_a: &mut AppHarness, mac_b: &mut AppHarness, prompt: &str) {
    mac_b.provider.hold_completions();
    mac_a.send(prompt);
    wait_both(mac_a, mac_b, "the run is going on Mac B", |a, b| {
        asked(b, prompt) == 1 && a.button("Stop generating").is_some() && a.state().composer_snap.steer_available
    });
}

fn queue_from_composer(mac_a: &mut AppHarness, mac_b: &mut AppHarness, text: &str) {
    mac_a.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, text);
    wait_both(mac_a, mac_b, "the queue button", |a, _| {
        a.button("Queue message").is_some() && !a.is_disabled("button", "Queue message")
    });
    mac_a.press("Enter");
    wait_both(mac_a, mac_b, "the message to be queued", |a, _| queued(a).iter().any(|row| row == text));
}

fn leave_and_return(mac_a: &mut AppHarness, mac_b: &mut AppHarness, host_id: &str, chat_id: &str) {
    mac_a.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    wait_both(mac_a, mac_b, "another page", |a, _| a.h.by_key("remote-chat-view").is_none());
    assert!(queued(mac_a).is_empty(), "the queue belongs to its chat, not to this page");
    let (host, chat) = (host_id.to_owned(), chat_id.to_owned());
    mac_a.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_remote_chat(s, &host, &chat, tx));
    wait_both(mac_a, mac_b, "the chat again", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && remote_chat_id(a) == chat_id
    });
}

#[test]
fn a_follow_up_queued_for_another_macs_chat_waits_while_the_window_shows_something_else() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let chat_id = remote_chat_id(&mac_a);

    held_run(&mut mac_a, &mut mac_b, "Keep going on the studio");
    queue_from_composer(&mut mac_a, &mut mac_b, "Then tidy the readme");
    queue_from_composer(&mut mac_a, &mut mac_b, "Then tag the release");

    leave_and_return(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the queue is still there", |a, _| a.role("region", "Queued messages").is_some());
    assert_eq!(queued(&mac_a), ["Then tidy the readme", "Then tag the release"]);
    assert_eq!(asked(&mac_b, "Then tidy the readme"), 0, "it waits for the run");

    // Once the run ends, each goes out as its own turn, once and in order.
    mac_b.provider.release_completions();
    wait_both(&mut mac_a, &mut mac_b, "both follow-ups ran on Mac B", |a, b| {
        asked(b, "Then tidy the readme") == 1 && asked(b, "Then tag the release") == 1 && queued(a).is_empty()
    });
    wait_both(&mut mac_a, &mut mac_b, "both are in Mac B's chat", |_, b| {
        let chat = b.state().services.chats.get(&chat_id).ok().flatten();
        let messages = chat.as_ref().and_then(|c| c.get("messages")).and_then(Value::as_array);
        messages.is_some_and(|all| all.len() == 10)
    });
    let chat = mac_b.state().services.chats.get(&chat_id).unwrap().expect("the chat");
    let prompts: Vec<String> = chat
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(prompts[2..], ["Keep going on the studio", "Then tidy the readme", "Then tag the release"]);
}

#[test]
fn another_macs_queue_pauses_on_stop_and_its_rows_can_be_edited_steered_and_deleted() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let chat_id = remote_chat_id(&mac_a);

    held_run(&mut mac_a, &mut mac_b, "Keep going on the studio");
    for text in ["Use the short name", "Then tidy the readme", "Drop this one"] {
        queue_from_composer(&mut mac_a, &mut mac_b, text);
    }

    // An editor left open closes with the page, so it does not hold the queue.
    mac_a.click_button("Edit queued message 2");
    mac_a.wait_until("the editor", |a| a.role("dialog", "Edit queued message").is_some());
    leave_and_return(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the rows again", |a, _| a.button("Edit queued message 2").is_some());
    assert!(mac_a.role("dialog", "Edit queued message").is_none());

    // Edit and delete act on this chat's rows.
    mac_a.click_button("Edit queued message 2");
    mac_a.wait_until("the editor", |a| a.role("dialog", "Edit queued message").is_some());
    mac_a.h.update(|s, _| s.composer.queued_edit_text = rune::TextEdit::new("Then tidy the docs"));
    mac_a.click_button("Save changes");
    mac_a.wait_until("the edited row", |a| queued(a)[1] == "Then tidy the docs");
    mac_a.click_button("Delete queued message 3");
    mac_a.wait_until("two rows", |a| queued(a).len() == 2);

    // Steer joins the run that is going on Mac B: the row leaves the queue, saved in the chat there.
    mac_a.click_button("Steer with queued message 1");
    wait_both(&mut mac_a, &mut mac_b, "Mac B saved the guidance", |a, b| {
        let chat = b.state().services.chats.get(&chat_id).ok().flatten();
        queued(a) == ["Then tidy the docs"]
            && chat.is_some_and(|c| aiden_json::to_string(&Value::Object(c)).contains("Use the short name"))
    });

    // Stop pauses the rest, and the pause outlives a visit to another page.
    mac_a.click_button("Stop generating");
    mac_b.provider.release_completions();
    wait_both(&mut mac_a, &mut mac_b, "the queue is paused", |a, _| {
        a.button("Resume queue").is_some() && a.button("Stop generating").is_none()
    });
    leave_and_return(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "still paused", |a, _| a.button("Resume queue").is_some());
    assert_eq!(queued(&mac_a), ["Then tidy the docs"]);
    assert_eq!(asked(&mac_b, "Then tidy the docs"), 0);
    mac_a.click_button("Resume queue");
    wait_both(&mut mac_a, &mut mac_b, "the row is sent", |a, b| {
        asked(b, "Then tidy the docs") == 1 && queued(a).is_empty()
    });

    // A queue goes away with its chat.
    wait_both(&mut mac_a, &mut mac_b, "that run ends", |a, _| a.button("Stop generating").is_none());
    mac_a.h.update(|s, _| {
        aiden_feature_composer::ComposerHost::set_queue_paused(s, true);
        let row = aiden_composer_core::queue::QueuedChatMessage::text("left-over", "Never sent");
        let key = aiden_desktop::remote_chat::queue::composer_queue_id(s);
        aiden_desktop::turns::queue::queue_row(s, &key, row).expect("queue a row");
    });
    wait_both(&mut mac_a, &mut mac_b, "the chat's window", |a, _| {
        queued(a) == ["Never sent"]
            && a.state().peers.remote_ui.pane.as_ref().is_some_and(|p| p.transcript.revision.is_some())
    });
    let key = aiden_desktop::remote_chat::queue::composer_queue_id(mac_a.state());
    mac_a.click_button("Chat actions");
    mac_a.click_role("menuitem", "Delete…");
    mac_a.wait_until("Delete this chat?", |a| a.has_text("Delete this chat?"));
    mac_a.click_button("Delete");
    wait_both(&mut mac_a, &mut mac_b, "Mac B removed the chat", |_, b| {
        b.state().services.chats.get(&chat_id).ok().flatten().is_none()
    });
    // Mac B's answer takes the person out of the chat, and what waited for it is gone.
    wait_both(&mut mac_a, &mut mac_b, "Mac A left the chat", |a, _| {
        matches!(a.state().route(), aiden_shell_core::route::Route::Home)
    });
    mac_a.h.update(move |s, _| {
        assert_eq!(aiden_desktop::turns::queue::queued_count(s, &key), 0, "nothing waits for a deleted chat");
        assert!(!aiden_desktop::turns::queue::paused(s, &key));
    });
}

/// `useHostSkills` and `queueMessage`'s `skillInvocation` (renderer/main/remote-chat-view.tsx:622):
/// the palette lists the other Mac's skills, and typed and queued messages both go out with theirs.
#[test]
fn a_message_for_another_macs_chat_goes_out_with_that_macs_skill() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    save_skill(&mut mac_a, "Laptop only", "This never leaves the laptop.");
    save_skill(&mut mac_b, "Studio notes", "Write it as release notes, newest first.");
    paired_chat(&mut mac_a, &mut mac_b);
    let with_skill = |b: &AppHarness, text: &str| {
        let calls = b.provider.requests();
        let calls = calls.iter().map(|request| aiden_json::to_string(&request.body));
        calls.filter(|body| body.contains("newest first") && body.contains(text)).count()
    };
    wait_both(&mut mac_a, &mut mac_b, "Mac B's skills", |a, _| {
        aiden_desktop::remote_chat::skills::host_skills(a.state()).is_some_and(|host| {
            host.skills.iter().any(|skill| skill.name == "Studio notes")
                && host.skills.iter().all(|skill| skill.name != "Laptop only")
        })
    });

    mac_b.provider.hold_completions();
    pick_skill(&mut mac_a, "Studio notes");
    mac_a.send("Describe the parser fix");
    wait_both(&mut mac_a, &mut mac_b, "the typed message on Mac B", |a, b| {
        with_skill(b, "Describe the parser fix") == 1 && a.state().composer_snap.steer_available
    });
    pick_skill(&mut mac_a, "Studio notes");
    queue_from_composer(&mut mac_a, &mut mac_b, "Then the lexer");
    assert_eq!(with_skill(&mac_b, "Then the lexer"), 0, "it waits for the run");
    mac_b.provider.release_completions();
    wait_both(&mut mac_a, &mut mac_b, "the queued message on Mac B", |a, b| {
        with_skill(b, "Then the lexer") == 1 && queued(a).is_empty()
    });
    let chat = mac_b.state().services.chats.get(&remote_chat_id(&mac_a)).unwrap().expect("the chat");
    let chat = aiden_json::to_string(&Value::Object(chat));
    assert_eq!(chat.matches("Studio notes").count(), 2, "both messages say which skill they used: {chat}");
}

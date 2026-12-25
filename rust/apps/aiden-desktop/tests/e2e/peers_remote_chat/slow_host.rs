//! rust-only: a computer that takes its time to answer (`await control.send(...)` and its siblings
//! in renderer/main/remote-chat-view.tsx): this window goes on drawing, each chat keeps its own
//! draft, and what the other computer says in the end lands in the chat it was asked for.
//! Two real desktop apps on loopback, one of which stops answering for a while.

use std::sync::{Arc, Barrier, Condvar, Mutex, PoisonError};

use aiden_chats::store::AppendMeta;
use aiden_e2e::AppHarness;
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::SpendingOwner;

use super::{launch, paired_chat, remote_chat_id, scroll_up_until, wait_both};

/// A computer that answers nobody until this is dropped: its runtime's threads are all busy.
struct Stalled(Arc<(Mutex<bool>, Condvar)>);

impl Stalled {
    fn new(app: &AppHarness) -> Self {
        let runtime = &app.state().services.background.as_ref().expect("the app started").runtime;
        let threads = runtime.metrics().num_workers();
        let over: Arc<(Mutex<bool>, Condvar)> = Arc::default();
        let busy = Arc::new(Barrier::new(threads + 1));
        for _ in 0..threads {
            let (over, busy) = (Arc::clone(&over), Arc::clone(&busy));
            runtime.spawn(async move {
                busy.wait();
                let waiting = over.0.lock().unwrap_or_else(PoisonError::into_inner);
                drop(over.1.wait_while(waiting, |over| !*over));
            });
        }
        busy.wait();
        Self(over)
    }
}

impl Drop for Stalled {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.0.1.notify_all();
    }
}

fn draft(app: &AppHarness) -> &str {
    &app.state().composer.edit.text
}

fn go(app: &mut AppHarness, both: &mut AppHarness, host_id: &str, chat_id: &str) {
    let (host, chat) = (host_id.to_owned(), chat_id.to_owned());
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_remote_chat(s, &host, &chat, tx));
    wait_both(app, both, "the chat on the other Mac", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && remote_chat_id(a) == chat_id
    });
}

fn leave(app: &mut AppHarness) {
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    app.wait_until("a new chat on this Mac", |a| a.h.by_key("remote-chat-view").is_none());
}

/// How many of the open remote chat's messages this Mac has read.
fn loaded(app: &AppHarness) -> usize {
    app.state().peers.remote_ui.pane.as_ref().map_or(0, |pane| pane.transcript.messages.len())
}

fn saved_on(app: &AppHarness, chat_id: &str) -> String {
    let chat = app.state().services.chats.get(chat_id).ok().flatten();
    chat.map(|chat| aiden_json::to_string(&Value::Object(chat))).unwrap_or_default()
}

#[test]
fn a_slow_macs_answer_never_holds_this_window_and_lands_in_its_own_chat() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let chat_id = remote_chat_id(&mac_a);
    let sent = |b: &AppHarness, text: &str| saved_on(b, &chat_id).contains(text);

    // Mac B does not answer: the window is free meanwhile.
    let stalled = Stalled::new(&mac_b);
    mac_a.send("Take your time with this");
    assert!(mac_a.state().composer.sending, "it is on its way");
    leave(&mut mac_a);
    assert_eq!(draft(&mac_a), "", "a new chat here does not show the other chat's message");
    assert!(!mac_a.state().composer.sending, "and can be written in and sent");
    mac_a.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "A note for this Mac");
    assert_eq!(draft(&mac_a), "A note for this Mac");
    drop(stalled);

    // Back in the chat, the sent message is gone from the box, and the note stayed behind.
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the message was taken", |a, _| {
        !a.state().composer.sending && draft(a).is_empty() && a.has_text("Take your time with this")
    });
    leave(&mut mac_a);
    assert_eq!(draft(&mac_a), "A note for this Mac");

    // A message that Mac B refuses in the end comes back to the chat it was written in.
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the reply ended", |a, _| {
        loaded(a) == 6 && a.button("Stop generating").is_none()
    });
    let mut limit = Object::new();
    limit.insert("spendingLimits", json!({ "chatUsd": 0.01 }));
    mac_b.state().services.stores.patch_settings(limit).expect("the limit is saved");
    mac_b.state().services.limits.spending.record(&SpendingOwner::chat(&chat_id), 0.02).expect("recorded spend");
    let stalled = Stalled::new(&mac_b);
    mac_a.send("One message too many");
    assert!(mac_a.state().composer.sending, "it is on its way");
    leave(&mut mac_a);
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "why it was refused", |a, _| a.has_text_containing("$0.01 spending limit"));
    assert_eq!(draft(&mac_a), "A note for this Mac", "not in the chat that is open now");
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the refused text again", |a, _| draft(a) == "One message too many");
    assert!(!sent(&mac_b, "One message too many"));
}

#[test]
fn older_messages_of_a_slow_mac_load_while_this_window_goes_on() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let chat_id = remote_chat_id(&mac_a);
    leave(&mut mac_a);
    for number in 0..60 {
        let message = json!({ "role": "user", "content": format!("Note {number}") });
        mac_b.state().services.chats.append_message(&chat_id, &message, AppendMeta::default()).expect("a note");
    }
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the newest messages", |a, _| {
        loaded(a) == 50 && !a.is_disabled("button", "Load older messages")
    });
    scroll_up_until(&mut mac_a, &mut mac_b, "the way to older messages", |a| {
        a.button("Load older messages").is_some_and(|button| a.hittable(&button))
    });

    let stalled = Stalled::new(&mac_b);
    mac_a.click_button("Load older messages");
    mac_a.wait_until("older messages on their way", |a| a.is_disabled("button", "Load older messages"));
    mac_a.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Written while it loads");
    assert_eq!(draft(&mac_a), "Written while it loads");
    assert_eq!(loaded(&mac_a), 50);
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "the first message", |a, _| loaded(a) == 64);
    assert_eq!(draft(&mac_a), "Written while it loads");
}

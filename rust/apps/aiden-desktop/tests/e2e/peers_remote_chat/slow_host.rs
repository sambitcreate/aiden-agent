//! rust-only: a computer that takes its time to answer (`await control.send(...)` and its siblings
//! in renderer/main/remote-chat-view.tsx): this window goes on drawing, each chat keeps its own
//! draft, and what the other computer says in the end lands in the chat it was asked for.
//! Two real desktop apps on loopback, one of which stops answering for a while.

use std::sync::{Arc, Barrier, Condvar, Mutex, PoisonError};

use aiden_chat_orchestration::post_turn_settlement::PostTurnSettlementTaskOptions;
use aiden_chats::store::AppendMeta;
use aiden_composer_core::ask_user_question::{AskUserQuestionAnswer, AskUserQuestionResponse};
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::SpendingOwner;

use super::{buttons_named, launch, paired_chat, remote_chat_id, scroll_up_until, wait_both};
use crate::browser_grab::{capture, deliver_grab, thumb_id};
use crate::peers_remote_new_chat::new_chat_on_mac_b;

/// A computer that answers nobody until this is dropped: its runtime's threads are all busy.
pub(crate) struct Stalled(Arc<(Mutex<bool>, Condvar)>);

impl Stalled {
    pub(crate) fn new(app: &AppHarness) -> Self {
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

pub(super) fn go(app: &mut AppHarness, both: &mut AppHarness, host_id: &str, chat_id: &str) {
    let (host, chat) = (host_id.to_owned(), chat_id.to_owned());
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_remote_chat(s, &host, &chat, tx));
    wait_both(app, both, "the chat on the other Mac", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && remote_chat_id(a) == chat_id
    });
}

pub(super) fn leave(app: &mut AppHarness) {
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
    deliver_grab(&mut mac_a, capture("el-sent", "<Hero />", "main > section", "Hero"));
    mac_a.send("One message too many");
    assert!(mac_a.state().composer.sending, "it is on its way");
    leave(&mut mac_a);
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "why it was refused", |a, _| a.has_text_containing("$0.01 spending limit"));
    assert_eq!(draft(&mac_a), "A note for this Mac", "not in the chat that is open now");
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the refused text again", |a, _| draft(a) == "One message too many");
    // The grabbed element is back with its picture, which alone nobody could see or remove.
    let message_box = &mac_a.state().composer;
    assert_eq!(message_box.grabbed_elements.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["el-sent"]);
    assert_eq!(message_box.attachments.iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [thumb_id("el-sent")]);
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

fn inert(app: &AppHarness, key: &str) -> bool {
    app.h.elements().iter().any(|element| element.key.as_deref() == Some(key) && !element.exiting && element.inert)
}

/// `RemoteNewChatView` while `starting`: the composer is `inert` and says "Sending…"
/// (`composer.tsx:1012`, `:3571-3582`), so the first message is the one that was sent.
#[test]
fn a_new_chat_on_a_slow_mac_stays_as_it_was_sent() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    new_chat_on_mac_b(&mut mac_a, &mut mac_b);
    let model = aiden_desktop::peers::NEW_CHAT_MODEL_TRIGGER_KEY;
    wait_both(&mut mac_a, &mut mac_b, "Mac B's models", |a, _| {
        a.state().peers.active_new_chat.as_ref().is_some_and(|chat| chat.model.is_some()) && a.h.by_key(model).is_some()
    });
    let input = aiden_desktop::view::COMPOSER_INPUT_KEY;
    // The menu that chose Mac B holds the rest of the page until it is gone.
    wait_both(&mut mac_a, &mut mac_b, "the composer takes a message", |a, _| !inert(a, input));
    assert!(!mac_a.has_text("Sending\u{2026}"));
    let picker = mac_a.h.by_key(model).expect("the model picker").center();

    let stalled = Stalled::new(&mac_b);
    mac_a.send("Start with the release notes");
    mac_a.wait_until("the message is on its way", |a| a.has_text("Sending\u{2026}"));
    assert!(inert(&mac_a, input), "nobody can type into a message that was sent");
    mac_a.type_text(" and one more thing");
    assert!(!draft(&mac_a).contains("one more thing"), "{}", draft(&mac_a));
    mac_a.h.rt.pointer_down(picker.0, picker.1);
    mac_a.h.rt.pointer_up(picker.0, picker.1);
    mac_a.pump();
    assert!(mac_a.all("menuitemradio").is_empty(), "nor choose another model for it");
    let words = mac_a.paths().user_data.join(aiden_desktop::composer::drafts::DRAFTS_FILE);
    let on_disk = move || std::fs::read_to_string(&words).unwrap_or_default().contains("the release notes");
    mac_a.wait_until("a quit now would not lose the message", |_| on_disk());
    drop(stalled);
    wait_both(&mut mac_a, &mut mac_b, "the chat on Mac B", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && a.has_text("Start with the release notes")
    });
    let chat_id = remote_chat_id(&mac_a);
    assert!(!saved_on(&mac_b, &chat_id).contains("one more thing"));
    assert!(!inert(&mac_a, input) && draft(&mac_a).is_empty(), "the next message can be written");
    wait_both(&mut mac_a, &mut mac_b, "a message that arrived is no draft", |_, _| !on_disk());
}

/// Each chat waits for its own fork: `useState(forking)` lives in the pane of one chat
/// (`remote-chat-view.tsx`), and the fork of a chat that was left and opened again is not asked for twice.
#[test]
fn a_slow_fork_holds_only_its_own_chat() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let host_id = paired_chat(&mut mac_a, &mut mac_b);
    let chat_id = remote_chat_id(&mac_a);
    leave(&mut mac_a);
    mac_b.send("A chat of its own");
    mac_b.wait_for_reply(aiden_fake_provider::E2E_ASSISTANT_RESPONSE);
    let other = mac_b.state().open_chat_id().expect("Mac B's own chat").to_owned();
    let forks = |b: &AppHarness| {
        let chats = b.state().services.chats.list(None).expect("Mac B's chats");
        chats.iter().filter(|chat| chat.get("forkedFrom").is_some()).count()
    };
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the replies", |a, _| {
        buttons_named(a, "Fork from here").len() == 2 && !a.is_disabled("button", "Fork from here")
    });

    // Mac B still settles a picture of this chat, which its fork waits for.
    let settled: Arc<(Mutex<bool>, Condvar)> = Arc::default();
    let waiting = Arc::clone(&settled);
    mac_b.state().services.post_turn_settlement.enqueue_sync(
        chat_id.as_str(),
        "display-image-artifact-cleanup",
        move || {
            let held = waiting.0.lock().unwrap_or_else(PoisonError::into_inner);
            drop(waiting.1.wait_while(held, |settled| !*settled));
            Ok(())
        },
        PostTurnSettlementTaskOptions::default(),
    );
    let fork = buttons_named(&mac_a, "Fork from here").remove(0);
    mac_a.h.click_node(&fork);
    mac_a.wait_until("the fork is on its way", |a| a.is_disabled("button", "Fork from here"));

    go(&mut mac_a, &mut mac_b, &host_id, &other);
    wait_both(&mut mac_a, &mut mac_b, "the other chat's reply", |a, _| buttons_named(a, "Fork from here").len() == 1);
    assert!(!mac_a.is_disabled("button", "Fork from here"), "the other chat has no fork of its own under way");
    go(&mut mac_a, &mut mac_b, &host_id, &chat_id);
    wait_both(&mut mac_a, &mut mac_b, "the replies again", |a, _| buttons_named(a, "Fork from here").len() == 2);
    assert!(mac_a.is_disabled("button", "Fork from here"), "this chat's fork is still under way");
    assert_eq!(forks(&mac_b), 0);

    *settled.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    settled.1.notify_all();
    wait_both(&mut mac_a, &mut mac_b, "the fork opens", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && ![&chat_id, &other].contains(&&remote_chat_id(a))
    });
    assert_eq!(forks(&mac_b), 1);
}

/// `answerQuestion`'s catch (`remote-chat-view.tsx`): an answer that the other computer refuses is
/// said, never dropped.
#[test]
fn an_answer_that_the_other_mac_refuses_is_said() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    paired_chat(&mut mac_a, &mut mac_b);
    let question = json!({ "questions": [{
        "question": "Which format?", "header": "Format",
        "options": [{ "label": "JSON", "description": "Data." }, { "label": "YAML", "description": "Text." }],
    }] });
    let scenario = mac_b
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me about the format".to_owned(),
            calls: vec![ScriptedCall {
                name: "ask_user_question".to_owned(),
                arguments: question.as_object().expect("an object").clone(),
            }],
            final_text: "JSON it is.".to_owned(),
        })
        .expect("enqueue the question");
    mac_a.send("Ask me about the format");
    wait_both(&mut mac_a, &mut mac_b, "the question on both Macs", |a, _| a.role("heading", "Which format?").is_some());

    // An answer to a question that Mac B did not ask, as a chat that is out of date sends it.
    let prompt = mac_a.state().composer_snap.question.clone().expect("the question");
    let wrong = AskUserQuestionResponse {
        prompt_id: prompt.prompt_id,
        cancelled: false,
        answers: vec![AskUserQuestionAnswer::Option { question_index: 3, answer: "XML".to_owned() }],
        timed_out: false,
    };
    assert!(mac_a.state().live_toasts().is_empty());
    mac_a.h.update(move |s, _| {
        assert!(aiden_desktop::peers::answer_question_from_composer(s, &wrong), "a remote chat is open");
    });
    wait_both(&mut mac_a, &mut mac_b, "why the answer was not taken", |a, _| !a.state().live_toasts().is_empty());
    let toasts = mac_a.state().live_toasts();
    assert!(toasts.iter().any(|toast| toast.to_lowercase().contains("question")), "{toasts:?}");

    // The question still waits, and takes a right answer.
    assert!(!scenario.state().completed);
    mac_a.click_key(&aiden_feature_composer::option_key(0, 0));
    mac_a.click_button("Submit");
    wait_both(&mut mac_a, &mut mac_b, "Mac B goes on", |a, _| {
        scenario.state().completed && a.role("heading", "Which format?").is_none()
    });
}

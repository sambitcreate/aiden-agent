//! Deliveries don't wait for each other: a Bot that takes long to accept a message holds back only what
//! it gets itself (`queue` and `run` in main/services/bot-messages/courier.ts, one worker each).

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use super::*;

/// Fires what is due, each timer on a thread of its own, as the app's timers do.
fn fire_apart(shared: &Shared) -> Vec<JoinHandle<()>> {
    let due = shared.timers.lock().unwrap().take_due(shared.now());
    due.into_iter().map(std::thread::spawn).collect()
}

/// Fires what is due until `ready`, and what that makes due.
fn fire_until(shared: &Shared, what: &str, ready: impl Fn() -> bool) {
    let (_open, pause) = channel::<()>();
    for _ in 0..5_000 {
        if ready() {
            return;
        }
        drop(fire_apart(shared));
        pause.recv_timeout(Duration::from_millis(2)).unwrap_err();
    }
    panic!("{what}");
}

/// The first message B gets isn't accepted before something comes through the sender.
fn hold_first_send_to_b(f: &Harness) -> (Receiver<()>, Sender<()>) {
    let (asked, held) = channel();
    let (release, released) = channel::<()>();
    let (first, shared) = (Mutex::new(Some(released)), Arc::clone(&f.shared));
    f.set_send_hook(Some(Arc::new(move |bot_id, input| {
        if bot_id == "B"
            && let Some(released) = first.lock().unwrap().take()
        {
            asked.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(20)).unwrap();
        }
        shared.base_send(bot_id, input)
    })));
    (held, release)
}

fn sent_to(f: &Harness, bot_id: &str) -> Vec<String> {
    let requests = f.sends().into_iter().filter(|sent| sent.bot_id == bot_id);
    requests.filter_map(|sent| Some(sent.input.bot_message?.delivery_id)).collect()
}

/// rust-only: while B takes long to accept a message, C gets and answers one, and B's message still ends
/// at its deadline (courier.ts:165-195); this courier did one thing at a time
#[test]
fn a_held_delivery_holds_back_neither_the_others_nor_its_own_deadline() {
    let f = Harness::setup();
    let (held, release) = hold_first_send_to_b(&f);
    let slow = sent_id(&f.post_from("A", "B"));
    fire_until(&f.shared, "B is asked", || held.try_recv().is_ok());
    let other = sent_id(&f.post_from("A", "C"));
    fire_until(&f.shared, "C has its message", || f.sends_len() == 1);
    assert_eq!(sent_to(&f, "C"), [other.as_str()]);
    f.finish(0, "C answers");
    fire_until(&f.shared, "A has C's answer", || sent_to(&f, "A") == [other.as_str()]);

    f.shared.clock.store(f.ledger_get(&slow).unwrap().deadline, Ordering::SeqCst);
    fire_until(&f.shared, "the held message ends", || {
        f.ledger_get(&slow).unwrap().status == BotMessageDeliveryStatus::Expired
    });
    assert!(sent_to(&f, "B").is_empty(), "B is still held");
    release.send(()).unwrap();
    fire_until(&f.shared, "A is told", || f.notices().iter().any(|notice| notice_text_of(notice) == Some("expired")));
    f.courier.dispose();
}

fn notice_text_of(notice: &Value) -> Option<&str> {
    notice.get("outcome").and_then(Value::as_str)
}

/// rust-only: a Bot gets its messages in the order they were sent, also while it takes long for the first
/// and every timer has a thread of its own
#[test]
fn a_bot_gets_its_messages_in_order() {
    let f = Harness::setup();
    let (held, release) = hold_first_send_to_b(&f);
    let first = sent_id(&f.post_from("A", "B"));
    fire_until(&f.shared, "B is asked", || held.try_recv().is_ok());
    let second = sent_id(&f.post_from("C", "B"));
    let third = sent_id(&f.post_from("A", "B"));
    for fired in fire_apart(&f.shared) {
        // They leave their messages to the thread that has B.
        fired.join().unwrap();
    }
    assert!(sent_to(&f, "B").is_empty());
    release.send(()).unwrap();
    fire_until(&f.shared, "B has all three", || f.sends_len() == 3);
    assert_eq!(sent_to(&f, "B"), [first, second, third]);
    f.courier.dispose();
    assert_eq!(f.pending_timers(), 0);
}

/// rust-only: while another Aiden has the Bots, the messages on disk are its to answer: `start` changes
/// none of them and nothing new is taken. Once the Bots are here they are answered
/// (bot-session-lifecycle-core.ts:93-98)
#[test]
fn nothing_moves_until_the_sessions_are_here() {
    let mut f = Harness::setup();
    let waiting = sent_id(&f.post());
    f.courier.dispose();
    let saved = f.ledger_get(&waiting).unwrap();

    f.shared.held_elsewhere.store(true, Ordering::SeqCst);
    f.set_state("B", BotSessionState::ModelError { message: "Bots are open in another Aiden window.".to_owned() });
    f.courier = Harness::create_courier(&f.shared);
    f.courier.start().unwrap_err();
    assert_eq!(f.post().status(), "refused");
    f.courier.forget_bot("C").unwrap();
    f.pump();
    assert_eq!(f.ledger_get(&waiting).unwrap(), saved);
    assert_eq!(f.sends_len(), 0);

    f.shared.held_elsewhere.store(false, Ordering::SeqCst);
    f.set_state("B", BotSessionState::Idle);
    f.courier.start().unwrap();
    f.until(|| sent_to(&f, "B") == [waiting.as_str()]);
}

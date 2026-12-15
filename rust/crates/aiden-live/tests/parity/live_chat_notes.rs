//! port-of: renderer/lib/live-chat-notes.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_live::live_chat_notes::{
    LiveChatActivity, LiveChatEnding, LiveChatNoteWatcher, LiveChatTurn, TurnMessage, live_chat_ending, live_chat_turn,
};
use tokio::sync::oneshot;

fn activity(active: &[&str], approval: &[&str], input: &[&str]) -> LiveChatActivity {
    LiveChatActivity {
        active_chat_ids: active.iter().map(|s| (*s).to_owned()).collect::<HashSet<_>>(),
        approval_chat_ids: approval.iter().map(|s| (*s).to_owned()).collect::<HashSet<_>>(),
        input_chat_ids: input.iter().map(|s| (*s).to_owned()).collect::<HashSet<_>>(),
    }
}

fn harness(turns: HashMap<String, LiveChatTurn>) -> (Arc<Mutex<Vec<String>>>, LiveChatNoteWatcher) {
    let notes = Arc::new(Mutex::new(Vec::<String>::new()));
    let notes_clone = Arc::clone(&notes);
    let turns = Arc::new(turns);
    let watcher = LiveChatNoteWatcher::new(
        move |text| notes_clone.lock().unwrap().push(text),
        move |chat_id| {
            let turn = turns
                .get(&chat_id)
                .copied()
                .unwrap_or(LiveChatTurn { by_voice: true, ending: Some(LiveChatEnding::Finished) });
            Box::pin(async move { Some(turn) })
        },
    );
    (notes, watcher)
}

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
}

/// ts: a chat Live sent to gets one note when its reply finishes or fails
#[tokio::test]
async fn a_chat_live_sent_to_gets_one_note_when_its_reply_finishes_or_fails() {
    let mut turns = HashMap::new();
    turns.insert("broken".to_owned(), LiveChatTurn { by_voice: true, ending: Some(LiveChatEnding::Failed) });
    let (notes, watcher) = harness(turns);
    watcher.observe(activity(&[], &[], &[]));
    watcher.watch("fix", "Fix login");
    watcher.watch("broken", "Deploy");
    watcher.observe(activity(&["fix", "broken"], &[], &[]));
    watcher.observe(activity(&["fix", "broken"], &[], &[]));
    assert!(notes.lock().unwrap().is_empty(), "nothing while they work");
    watcher.observe(activity(&[], &[], &[]));
    settle().await;
    assert_eq!(
        *notes.lock().unwrap(),
        vec!["The chat “Fix login” finished its reply.", "The chat “Deploy” stopped with an error.",]
    );
}

/// ts: waiting for an approval or an answer is a note; a reply the person stopped is not
#[tokio::test]
async fn waiting_for_an_approval_or_an_answer_is_a_note_a_reply_the_person_stopped_is_not() {
    let mut turns = HashMap::new();
    turns.insert("fix".to_owned(), LiveChatTurn { by_voice: true, ending: Some(LiveChatEnding::Stopped) });
    let (notes, watcher) = harness(turns);
    watcher.observe(activity(&["fix"], &[], &[]));
    watcher.watch("fix", "Fix login");
    watcher.observe(activity(&["fix"], &["fix"], &[]));
    watcher.observe(activity(&["fix"], &["fix"], &[]));
    watcher.observe(activity(&["fix"], &[], &["fix"]));
    watcher.observe(activity(&[], &[], &[]));
    settle().await;
    assert_eq!(
        *notes.lock().unwrap(),
        vec!["The chat “Fix login” is waiting for an approval.", "The chat “Fix login” has a question for the user.",]
    );
}

/// ts: only chats Live sent to are watched, and a reply to a message the person typed gets no note
#[tokio::test]
async fn only_chats_live_sent_to_are_watched_and_a_reply_to_a_message_the_person_typed_gets_no_note() {
    let mut turns = HashMap::new();
    turns.insert("typed".to_owned(), LiveChatTurn { by_voice: false, ending: Some(LiveChatEnding::Finished) });
    let (notes, watcher) = harness(turns);
    watcher.observe(activity(&["other", "typed"], &[], &[]));
    watcher.watch("typed", "Typed since");
    assert!(!watcher.is_watching("other"));
    watcher.observe(activity(&[], &["typed"], &[]));
    watcher.observe(activity(&[], &[], &[]));
    settle().await;
    assert!(notes.lock().unwrap().is_empty());
}

/// ts: a read that lands after the session ended sends nothing
#[tokio::test]
async fn a_read_that_lands_after_the_session_ended_sends_nothing() {
    let notes = Arc::new(Mutex::new(Vec::<String>::new()));
    let notes_clone = Arc::clone(&notes);
    let (tx, rx) = oneshot::channel::<LiveChatTurn>();
    let rx_slot = Arc::new(Mutex::new(Some(rx)));
    let watcher = LiveChatNoteWatcher::new(
        move |text| notes_clone.lock().unwrap().push(text),
        move |_chat_id| {
            let rx = rx_slot.lock().unwrap().take();
            Box::pin(async move {
                match rx {
                    Some(rx) => rx.await.ok(),
                    None => None,
                }
            })
        },
    );
    watcher.observe(activity(&["fix"], &[], &[]));
    watcher.watch("fix", "Fix login");
    watcher.observe(activity(&[], &[], &[]));
    watcher.reset();
    let _ = tx.send(LiveChatTurn { by_voice: true, ending: Some(LiveChatEnding::Finished) });
    settle().await;
    assert!(notes.lock().unwrap().is_empty());
    assert!(!watcher.is_watching("fix"));
}

fn msg(role: &str) -> TurnMessage {
    TurnMessage { role: role.to_owned(), ..TurnMessage::default() }
}

/// ts: an ending is read from the newest reply
#[test]
fn an_ending_is_read_from_the_newest_reply() {
    assert_eq!(live_chat_ending(&[]), None);
    assert_eq!(live_chat_ending(&[msg("user"), msg("assistant")]), Some(LiveChatEnding::Finished));
    assert_eq!(
        live_chat_ending(&[TurnMessage { provider_failure: true, ..msg("assistant") }]),
        Some(LiveChatEnding::Failed)
    );
    assert_eq!(
        live_chat_ending(&[TurnMessage { timeline_status: Some("failed".to_owned()), ..msg("assistant") }]),
        Some(LiveChatEnding::Failed)
    );
    assert_eq!(
        live_chat_ending(&[TurnMessage { timeline_status: Some("cancelled".to_owned()), ..msg("assistant") }]),
        Some(LiveChatEnding::Stopped)
    );
    assert_eq!(
        live_chat_ending(&[TurnMessage { provider_failure: true, ..msg("assistant") }, msg("assistant"), msg("user"),]),
        Some(LiveChatEnding::Finished)
    );
}

/// ts: the latest turn is Live's only when the newest user message came by voice
#[test]
fn the_latest_turn_is_lives_only_when_the_newest_user_message_came_by_voice() {
    assert_eq!(live_chat_turn(&[]), LiveChatTurn { by_voice: false, ending: None });
    assert_eq!(
        live_chat_turn(&[TurnMessage { input_source: Some("voice".to_owned()), ..msg("user") }, msg("assistant"),]),
        LiveChatTurn { by_voice: true, ending: Some(LiveChatEnding::Finished) }
    );
    assert_eq!(
        live_chat_turn(&[
            TurnMessage { input_source: Some("voice".to_owned()), ..msg("user") },
            msg("assistant"),
            msg("user"),
            msg("assistant"),
        ]),
        LiveChatTurn { by_voice: false, ending: Some(LiveChatEnding::Finished) }
    );
    assert_eq!(
        live_chat_turn(&[
            TurnMessage { input_source: Some("voice".to_owned()), ..msg("user") },
            TurnMessage { notice: true, ..msg("user") },
        ]),
        LiveChatTurn { by_voice: true, ending: None }
    );
    assert_eq!(
        live_chat_turn(&[
            TurnMessage { input_source: Some("voice".to_owned()), ..msg("user") },
            msg("assistant"),
            TurnMessage { input_source: Some("voice".to_owned()), hook_blocked: true, ..msg("user") },
        ]),
        LiveChatTurn { by_voice: false, ending: None }
    );
    assert_eq!(
        live_chat_turn(&[
            TurnMessage { input_source: Some("voice".to_owned()), hook_blocked: true, ..msg("user") },
            msg("assistant"),
        ]),
        LiveChatTurn { by_voice: false, ending: Some(LiveChatEnding::Finished) }
    );
}

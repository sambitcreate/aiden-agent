use aiden_bot_runtime::bot_input_entry::BOT_PERSON_INPUT_KIND;

use super::*;

const ASSISTANT: &str = "pi.assistant";

fn entry(id: u64, kind: &str, message: Value) -> EntryRecord {
    let model = vec![message];
    EntryRecord {
        id,
        conversation_id: "main".to_owned(),
        kind: kind.to_owned(),
        head: None,
        data: None,
        model,
        created_at: 0,
    }
}

fn sent(id: u64) -> EntryRecord {
    entry(id, BOT_PERSON_INPUT_KIND, json!({ "role": "user", "content": "Tea?" }))
}

fn failed(id: u64) -> EntryRecord {
    let message = json!({ "role": "assistant", "content": [], "stopReason": "error", "errorMessage": "Overloaded" });
    entry(id, ASSISTANT, message)
}

fn said(id: u64) -> EntryRecord {
    let content = json!([{ "type": "text", "text": "Tea it is." }]);
    entry(id, ASSISTANT, json!({ "role": "assistant", "content": content, "stopReason": "stop" }))
}

fn called(id: u64) -> EntryRecord {
    let content = json!([{ "type": "toolCall", "id": "call_1", "name": "read_file", "arguments": {} }]);
    entry(id, ASSISTANT, json!({ "role": "assistant", "content": content, "stopReason": "toolUse" }))
}

/// The ids that stay when message 1 was sent again.
fn left(mut entries: Vec<EntryRecord>) -> Vec<u64> {
    leave_out_resent(&mut entries, &HashSet::from([1]));
    entries.iter().map(|entry| entry.id).collect()
}

/// rust-only: a turn asks the model more than once and saves each failure; none of them stays behind
/// under the message before
#[test]
fn a_message_sent_again_takes_every_failed_try_with_it() {
    assert_eq!(left(vec![said(0), sent(1), failed(2), failed(3), failed(4), sent(5), said(6)]), [0, 5, 6]);
    // The next message's own failure is not this one's.
    assert_eq!(left(vec![sent(1), failed(2), failed(3), sent(4), failed(5)]), [4, 5]);
}

/// rust-only: what a turn did or answered is never left out
#[test]
fn a_turn_that_did_something_stays() {
    assert_eq!(left(vec![sent(1), failed(2), called(3), failed(4), sent(5)]), [1, 2, 3, 4, 5]);
    assert_eq!(left(vec![sent(1), failed(2), said(3), sent(4)]), [1, 2, 3, 4]);
}

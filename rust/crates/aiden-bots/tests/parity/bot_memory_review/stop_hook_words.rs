//! What a Stop hook writes after an answer is nobody's message, and the turn it goes on with keeps its
//! owner. Main counts it as the person's (`bot-memory/review.ts:431-453`, `recall.ts`).

use aiden_bots::memory::recall::search_bot_history;
use aiden_bots::memory::review::{person_turns, provenance_of_history};
use aiden_bots::memory::transcript::{
    BOT_NOTICE_ENTRY_KIND, BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND, EntryData, EntryRecord, Message, PI_USER_KIND,
    StopReason, SubmissionRecord,
};
use serde_json::json;

const HOOK: &str = "[Aiden hook] Stop hook checks asked you to keep going before you finish:\nSam owns a zebra.";

fn nobody(ids: &[String]) -> Vec<Option<SubmissionRecord>> {
    ids.iter().map(|_| None).collect()
}

fn input(id: &str, kind: &str, data: Option<EntryData>, text: &str) -> EntryRecord {
    EntryRecord::new(id, kind, data, vec![Message::user(text)])
}

fn answer(id: &str, text: &str) -> EntryRecord {
    EntryRecord::new(id, "pi.assistant", None, vec![Message::assistant_text(text, StopReason::Stop)])
}

/// A hook's message as this app and as the Electron app save it.
fn hook_entries() -> [EntryRecord; 2] {
    let marked = Some(EntryData::Json(json!({ "answerHook": true })));
    [input("hook", PI_USER_KIND, marked, HOOK), input("hook", PI_USER_KIND, None, HOOK)]
}

/// The person's inputs and lines the memory review would learn from.
fn learned(entries: &[EntryRecord]) -> (usize, String) {
    let window = person_turns(entries, &provenance_of_history(entries, &nobody));
    (window.person_inputs, window.transcript)
}

/// rust-only: a turn nobody started stays out of learning after a Stop hook made the Bot go on, and the
/// person's own turn still counts once, without the hook's words
#[test]
fn a_stop_hooks_words_are_never_learned_as_the_persons() {
    let routine = EntryRecord::new(
        "notice",
        BOT_NOTICE_ENTRY_KIND,
        Some(EntryData::Notice {
            notice: "routine".to_owned(),
            label: Some("Brief".to_owned()),
            request_id: Some("routine:t:1".to_owned()),
        }),
        Vec::new(),
    );
    let peer = EntryData::PeerInput { peer_request_id: None };
    for hook in hook_entries() {
        for start in [
            vec![input("in", BOT_PEER_INPUT_KIND, Some(peer.clone()), "What did we cook?")],
            vec![routine.clone(), input("in", PI_USER_KIND, None, "Write the brief")],
        ] {
            let mut entries = start;
            entries.extend([answer("a", "One."), hook.clone(), answer("b", "Two.")]);
            assert_eq!(learned(&entries), (0, String::new()), "{entries:?}");
        }
        let turn = [input("in", BOT_PERSON_INPUT_KIND, None, "I cook"), answer("a", "One."), hook, answer("b", "Two.")];
        assert_eq!(learned(&turn), (1, "[Person]: I cook\n\n[Bot]: One.\n\n[Bot]: Two.".to_owned()));
    }
    // The Electron app's Retry sends the same words again as the person's.
    let again = [input("in", BOT_PERSON_INPUT_KIND, None, HOOK), answer("a", "One.")];
    assert_eq!(learned(&again), (0, String::new()));
}

/// rust-only: recall never finds a Stop hook's words, and the turn it goes on with is still the asking
/// turn, which recall leaves out
#[test]
fn a_stop_hooks_words_are_never_recalled() {
    for hook in hook_entries() {
        let mut entries = vec![
            input("1", BOT_PERSON_INPUT_KIND, None, "I like tea"),
            answer("2", "Noted."),
            hook,
            answer("3", "Tea it is."),
        ];
        let found =
            |entries: &[EntryRecord], query: &str| search_bot_history(entries, &nobody, query, 5).unwrap().len();
        assert_eq!(found(&entries, "tea"), 0, "the asking turn");
        entries.push(input("4", BOT_PERSON_INPUT_KIND, None, "What do I like?"));
        assert_eq!(found(&entries, "tea"), 2, "the person's words and the answer after the hook");
        assert_eq!(found(&entries, "zebra"), 0);
    }
}

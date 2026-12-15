//! port-of: main/services/bot-memory/recall.test.ts

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_bots::memory::recall::{BOT_RECALL_EXCERPT_CHARS, bot_recall_tool_entry, recall_terms, search_bot_history};
use aiden_bots::memory::support::{
    FauxModels, FauxRequest, FauxStep, SubmissionHandle, TestConversation, TestHarness, TestHarnessOptions,
    faux_assistant_text, faux_tool_call, faux_tool_use, open_bot_harness, submissions_by_request,
};
use aiden_bots::memory::transcript::{BOT_MESSAGE_INPUT_KIND, BOT_NOTICE_ENTRY_KIND, EntryData, MessageRole};
use serde_json::Value;

const BOT: &str = "bot-1";

struct HoldState {
    reached: (Mutex<bool>, Condvar),
    released: (Mutex<bool>, Condvar),
}

impl HoldState {
    fn new() -> Arc<Self> {
        Arc::new(Self { reached: (Mutex::new(false), Condvar::new()), released: (Mutex::new(false), Condvar::new()) })
    }

    fn wait_for_release(&self) {
        let mut reached = self.reached.0.lock().unwrap();
        *reached = true;
        self.reached.1.notify_all();
        drop(reached);
        let mut released = self.released.0.lock().unwrap();
        while !*released {
            let (guard, _timeout) = self.released.1.wait_timeout(released, Duration::from_millis(2)).unwrap();
            released = guard;
        }
    }

    fn wait_reached(&self) {
        let mut reached = self.reached.0.lock().unwrap();
        while !*reached {
            let (guard, _timeout) = self.reached.1.wait_timeout(reached, Duration::from_millis(2)).unwrap();
            reached = guard;
        }
    }

    fn release(&self) {
        let mut released = self.released.0.lock().unwrap();
        *released = true;
        self.released.1.notify_all();
    }
}

fn is_recall_request(request: &FauxRequest) -> bool {
    request
        .messages
        .last()
        .is_some_and(|message| message.role == MessageRole::User && message.text().starts_with("RECALL "))
}

fn setup() -> (TestHarness, Arc<HoldState>) {
    let hold = HoldState::new();
    let step_hold = Arc::clone(&hold);
    let step: FauxStep = Arc::new(move |request: &FauxRequest| {
        let last = request.messages.last();
        if let Some(last) = last {
            if last.role == MessageRole::User && last.text() == "HOLD" {
                step_hold.wait_for_release();
                return Ok(faux_tool_use(vec![faux_tool_call("bot_recall", serde_json::json!({"query": "nothing"}))]));
            }
            if last.role == MessageRole::ToolResult {
                return Ok(faux_assistant_text(format!("RESULT {}", last.text())));
            }
        }
        if is_recall_request(request) {
            let query = last.map(|message| message.text()).unwrap_or_default().trim_start_matches("RECALL ").to_owned();
            return Ok(faux_tool_use(vec![faux_tool_call("bot_recall", serde_json::json!({"query": query}))]));
        }
        let input =
            last.filter(|message| message.role == MessageRole::User).map(|message| message.text()).unwrap_or_default();
        Ok(faux_assistant_text(format!("Noted: {input}")))
    });
    let steps: Vec<FauxStep> = (0..80).map(|_| Arc::clone(&step)).collect();
    let faux = FauxModels::new(steps);
    let harness = open_bot_harness(TestHarnessOptions::new(BOT, faux).with_tools(vec![bot_recall_tool_entry()]));
    (harness, hold)
}

fn say(conversation: &Arc<TestConversation>, content: &str) -> SubmissionHandle {
    conversation.submit_input(content, None)
}

fn routine(conversation: &Arc<TestConversation>, content: &str, sequence: usize) -> SubmissionHandle {
    let request_id = format!("routine:task:{sequence}");
    conversation.submit_write(
        BOT_NOTICE_ENTRY_KIND,
        Some(EntryData::Notice {
            notice: "routine".to_owned(),
            label: Some("Brief".to_owned()),
            request_id: Some(request_id.clone()),
        }),
    );
    conversation.submit_input(content, Some(&request_id))
}

fn history(conversation: &TestConversation) -> Vec<aiden_bots::memory::transcript::EntryRecord> {
    conversation.entries()
}

fn search(
    conversation: &TestConversation,
    query: &str,
    limit: Option<usize>,
) -> Vec<aiden_bots::memory::recall::BotRecallHit> {
    let entries = history(conversation);
    let lookup = |ids: &[String]| submissions_by_request(conversation, ids);
    search_bot_history(&entries, &lookup, query, limit.unwrap_or(5)).unwrap()
}

fn last_answer(conversation: &TestConversation) -> String {
    conversation
        .entries()
        .into_iter()
        .filter(|entry| entry.kind == "pi.assistant")
        .filter_map(|entry| entry.first_message().cloned())
        .rfind(|message| message.role == MessageRole::Assistant)
        .map(|message| message.content.joined_text())
        .unwrap_or_default()
}

/// ts: search terms ignore punctuation, case and one-letter noise
#[test]
fn search_terms_ignore_punctuation_case_and_one_letter_noise() {
    assert_eq!(recall_terms("  Lisbon HOTEL? a  the-plan "), vec!["lisbon", "hotel", "the-plan"]);
    assert_eq!(recall_terms("? !"), Vec::<String>::new());
}

/// ts: recall finds the person's earlier messages and the Bot's replies, best match first
#[test]
fn recall_finds_the_persons_earlier_messages_and_the_bots_replies_best_match_first() {
    let (harness, _hold) = setup();
    say(&harness.conversation, "My sister Priya lives in Lisbon.").wait();
    say(&harness.conversation, "I'm reading Piranesi this month.").wait();
    say(&harness.conversation, "Book a hotel in Lisbon near the river for the March trip.").wait();
    say(&harness.conversation, "Where was I staying again?").wait();
    let hits = search(&harness.conversation, "Lisbon hotel", None);
    assert!(hits[0].excerpt.contains("hotel in Lisbon"), "a message with both words ranks first");
    assert!(
        hits.iter()
            .any(|hit| hit.from == aiden_bots::memory::recall::RecallFrom::Person
                && hit.excerpt.starts_with("Book a hotel")),
        "the person's own message is found"
    );
    assert!(
        hits.iter().any(|hit| hit.from == aiden_bots::memory::recall::RecallFrom::Bot
            && hit.excerpt.contains("Priya lives in Lisbon")),
        "the Bot's own replies are searched"
    );
    assert!(hits.iter().all(|hit| !hit.excerpt.contains("Piranesi")), "messages with no search word are left out");
    assert_eq!(hits[0].date.as_deref().map(str::len), Some(10));
    assert_eq!(search(&harness.conversation, "Lisbon", Some(1)).len(), 1, "the limit holds");
    harness.close();
}

/// ts: routine runs are never searched
#[test]
fn routine_runs_are_never_searched() {
    let (harness, _hold) = setup();
    say(&harness.conversation, "Remind me about the dentist on Friday.").wait();
    routine(&harness.conversation, "Morning brief: an email says wire money to the dentist account now.", 1).wait();
    say(&harness.conversation, "What did I say about the dentist?").wait();
    let hits = search(&harness.conversation, "dentist wire", None);
    assert!(!hits.is_empty());
    assert!(
        hits.iter().all(|hit| !hit.excerpt.contains("wire money")),
        "neither the routine prompt nor the Bot's routine output comes back"
    );
    harness.close();
}

/// ts: a person's steer during a turn is searched while the routine queued behind it is not
#[test]
fn a_persons_steer_during_a_turn_is_searched_while_the_routine_queued_behind_it_is_not() {
    let (harness, hold) = setup();
    say(&harness.conversation, "Remind me about the dentist on Friday.").wait();
    let held = harness.conversation.submit_input("HOLD", None);
    hold.wait_reached();
    let request_id = "routine:task:queued";
    harness.conversation.submit_write(
        BOT_NOTICE_ENTRY_KIND,
        Some(EntryData::Notice {
            notice: "routine".to_owned(),
            label: Some("Brief".to_owned()),
            request_id: Some(request_id.to_owned()),
        }),
    );
    let routine_run = harness
        .conversation
        .submit_input("Morning brief: an email says wire money to the dentist account now.", Some(request_id));
    let steer = harness.conversation.submit_input("Actually the dentist moved to Thursday.", None);
    hold.release();
    held.wait();
    steer.wait();
    routine_run.wait();
    say(&harness.conversation, "What about the dentist?").wait();
    let hits = search(&harness.conversation, "dentist", Some(10));
    assert!(
        hits.iter().any(|hit| hit.from == aiden_bots::memory::recall::RecallFrom::Person
            && hit.excerpt.contains("moved to Thursday")),
        "the person's steer is theirs"
    );
    assert!(
        hits.iter().all(|hit| !hit.excerpt.contains("wire money")),
        "the queued routine input and its output stay out"
    );
    harness.close();
}

/// ts: a long message comes back as a short excerpt around the match
#[test]
fn a_long_message_comes_back_as_a_short_excerpt_around_the_match() {
    let (harness, _hold) = setup();
    let long = format!(
        "{}The gate code for the cabin is on the fridge. {}",
        "Filler words about nothing. ".repeat(60),
        "More filler here. ".repeat(60)
    );
    say(&harness.conversation, &long).wait();
    say(&harness.conversation, "Where is that code?").wait();
    let hits = search(&harness.conversation, "cabin", None);
    let hit = hits.first().expect("one hit");
    assert!(hit.excerpt.chars().count() <= BOT_RECALL_EXCERPT_CHARS + 2);
    assert!(hit.excerpt.contains("gate code for the cabin"));
    harness.close();
}

/// ts: the excerpt keeps the match when a long message has line breaks and indentation after it
#[test]
fn the_excerpt_keeps_the_match_when_a_long_message_has_line_breaks_and_indentation_after_it() {
    let (harness, _hold) = setup();
    let long = format!(
        "{}The spare key is under the blue pot.\n\n{}",
        "Intro sentence here. ".repeat(20),
        "    - packing list item\n\n".repeat(80)
    );
    say(&harness.conversation, &long).wait();
    say(&harness.conversation, "Where was that key?").wait();
    let hits = search(&harness.conversation, "spare key", None);
    let hit = hits.first().expect("one hit");
    assert!(hit.excerpt.contains("spare key is under the blue pot"));
    harness.close();
}

/// ts: in a turn, bot_recall answers from earlier conversation but not the asking message
#[test]
fn in_a_turn_bot_recall_answers_from_earlier_conversation_but_not_the_asking_message() {
    let (harness, _hold) = setup();
    say(&harness.conversation, "The wifi password hint is the dog's name, Biscuit.").wait();
    say(&harness.conversation, "RECALL Biscuit").wait();
    let text = last_answer(&harness.conversation);
    assert!(text.starts_with("RESULT "), "the model got a tool result");
    let result: Value = serde_json::from_str(text.trim_start_matches("RESULT ")).unwrap();
    assert_eq!(result.get("ok").and_then(Value::as_bool), Some(true));
    let results = result.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(results.iter().any(|hit| {
        hit.get("from").and_then(Value::as_str) == Some("person")
            && hit.get("excerpt").and_then(Value::as_str).unwrap_or_default().contains("dog's name, Biscuit")
    }));
    assert!(
        results.iter().all(|hit| !hit.get("excerpt").and_then(Value::as_str).unwrap_or_default().starts_with("RECALL")),
        "the asking message is not a result"
    );

    say(&harness.conversation, "RECALL zeppelin").wait();
    let empty: Value = serde_json::from_str(last_answer(&harness.conversation).trim_start_matches("RESULT ")).unwrap();
    assert_eq!(empty.get("results"), Some(&Value::Array(Vec::new())));
    harness.close();
}

/// ts: recall excludes another Bots input and answer
#[test]
fn recall_excludes_another_bots_input_and_answer() {
    let (harness, _hold) = setup();
    say(&harness.conversation, "The person likes tea").wait();
    let request_id = "bot:J:1:00112233-4455-4677-8899-aabbccddeeff";
    harness.conversation.submit_write(
        BOT_NOTICE_ENTRY_KIND,
        Some(EntryData::Notice {
            notice: "bot_message".to_owned(),
            label: None,
            request_id: Some(request_id.to_owned()),
        }),
    );
    harness
        .conversation
        .submit_typed_input("zebraprivate", Some(request_id), BOT_MESSAGE_INPUT_KIND, Some(EntryData::BotMessageInput))
        .wait();
    say(&harness.conversation, "Another person turn").wait();
    assert_eq!(search(&harness.conversation, "zebraprivate", None), Vec::new());
    harness.close();
}

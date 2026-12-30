//! port-of: main/services/bot-runtime/bot-handoff-tool.test.ts

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bot_runtime::bot_handoff_tool::{BotHandoffDeps, BotHandoffTargets, bot_handoff_candidate};
use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, BotHandoffs, create_bot_handoffs};
use aiden_bot_runtime::bot_question_tool::bot_question_candidate;
use aiden_bot_runtime::bot_questions::create_bot_questions;
use aiden_bot_runtime::bot_tool_assembly::{
    BotAssembledPolicyDecision, BotToolAssemblyContext, assemble_bot_tool_candidates, check_bot_tool_policy,
};
use aiden_bot_runtime::bot_tool_policy::BotToolFacts;
use aiden_bot_runtime::contracts::BOT_HANDOFF_TOOL_NAME;
use aiden_bot_runtime::durable_harness::{SubmitInput, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::harness_host::BotHarnessHost;
use aiden_bot_runtime::live_projection::{BotTranscriptEntry, project_bot_transcript};
use serde_json::{Value, json};

use crate::support::{
    FauxModels, child_arguments, faux_call, faux_config, faux_text, faux_tool_use, handoff_args, host_for, kill_child,
    open_memory_harness, print_tag, registry_with, spawn_child, wait_for_child_tag, wait_until,
};

const CHILD_MARKER: &str = "bot-handoff-child";
const ACTION: &str = "Enter the 2FA code for your bank";
const DONE_TEXT: &str =
    "The person says they did this: Enter the 2FA code for your bank. Check the result before continuing.";
const SKIP_TEXT: &str = "The person chose not to do this: Enter the 2FA code for your bank. Do not try another way to do it; say what you will do instead.";

fn handoff_entries(
    bot_id: &str,
    handoffs: &BotHandoffs,
    deps: BotHandoffDeps,
) -> Vec<aiden_bot_runtime::tools::BotToolCandidate> {
    vec![bot_handoff_candidate(bot_id, handoffs, deps)]
}

fn handoff_results(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .filter(|message| message.get("toolName").and_then(Value::as_str) == Some(BOT_HANDOFF_TOOL_NAME))
        .collect()
}

fn text_of(message: &Value) -> String {
    message["content"]
        .as_array()
        .map(|parts| {
            parts.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("")
        })
        .unwrap_or_default()
}

fn answer_rows(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<BotTranscriptEntry> {
    project_bot_transcript(entries)
        .into_iter()
        .filter(|entry| matches!(entry, BotTranscriptEntry::HandoffResult { .. }))
        .collect()
}

fn hand_off_once(args: Option<Value>) -> aiden_pi_ai::types::AssistantMessage {
    faux_tool_use(vec![faux_call("call-handoff", "hand_off", args.unwrap_or_else(handoff_args))])
}

async fn profile_host(
    profile: &Path,
    bot_id: &str,
    handoffs: &BotHandoffs,
    faux: Arc<FauxModels>,
) -> (BotHarnessHost, aiden_bot_runtime::harness_host::BotHarnessOpenResult) {
    let handoffs_for = handoffs.clone();
    let host = host_for(
        profile,
        faux,
        Arc::new(move |id| registry_with(handoff_entries(id.bot_id(), &handoffs_for, BotHandoffDeps::default()))),
        None,
    );
    let opened = host.open(bot_id).await.unwrap();
    (host, opened)
}

async fn submission_status(
    conversation: &aiden_bot_runtime::durable_harness::DurableConversation,
    request_id: &str,
) -> String {
    conversation.submission_by_request(request_id).unwrap().map(|record| record.status).unwrap_or_default()
}

async fn wait_done(conversation: &aiden_bot_runtime::durable_harness::DurableConversation, request_id: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while submission_status(conversation, request_id).await != "done" {
        if tokio::time::Instant::now() > deadline {
            panic!("timed out waiting for submission {request_id}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Child-process half of the crash tests; returns immediately in normal test runs.
#[test]
fn handoff_scenario_child() {
    let Some(arguments) = child_arguments(CHILD_MARKER) else { return };
    let profile = arguments[0].clone();
    let bot_id = arguments[1].clone();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async move {
        let handoffs = create_bot_handoffs();
        let handoffs_for_change = handoffs.clone();
        let _unsubscribe = handoffs.on_change(move |id| {
            if let Some(prompt) = handoffs_for_change.pending(Some(id)).into_iter().next() {
                print_tag("HANDOFF", &prompt.wait_id);
            }
        });
        let faux = FauxModels::new(vec![hand_off_once(None)]);
        let handoffs_for_registry = handoffs.clone();
        let host = host_for(
            Path::new(&profile),
            faux,
            Arc::new(move |id| {
                registry_with(handoff_entries(id.bot_id(), &handoffs_for_registry, BotHandoffDeps::default()))
            }),
            None,
        );
        let opened = host.open(&bot_id).await.unwrap();
        opened.conversation.configure(faux_config()).unwrap();
        let _submission = opened
            .conversation
            .submit(SubmitInput::input("log in to my bank").with_request_id("handoff"))
            .await
            .unwrap();
        wait_until(|| !handoffs.pending(Some(&bot_id)).is_empty()).await;
        std::future::pending::<()>().await;
    });
}

/// ts: a Bot hands off a step, waits, and Done with a note becomes one tool result and one line on the person's side
#[tokio::test]
async fn a_bot_hands_off_a_step_waits_and_done_with_a_note_becomes_one_tool_result_and_one_line_on_the_persons_side() {
    let faux = FauxModels::new(vec![hand_off_once(None), faux_text("Thanks, I'll check the account now.")]);
    let handoffs = create_bot_handoffs();
    let (harness, root) = open_memory_harness(
        faux.clone(),
        registry_with(handoff_entries("bot-h", &handoffs, BotHandoffDeps::default())),
    );
    let handle = root.submit(SubmitInput::input("log in to my bank")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-h")).is_empty()).await;
    let card = handoffs.pending(Some("bot-h")).remove(0);
    assert!(
        faux.offered.lock().unwrap()[0].iter().any(|name| name == BOT_HANDOFF_TOOL_NAME),
        "the hand-off tool is offered on an attended turn"
    );
    assert_eq!(card.kind.as_str(), "action");
    assert_eq!(card.source.as_str(), "tool");
    assert_eq!(card.action, ACTION, "the card shows the step as one line without its full stop");
    assert_eq!(card.why.as_deref(), Some("Only you get the code on your phone."));
    assert_eq!(card.open.as_ref().map(|open| open.url.as_str()), Some("https://bank.example/verify"));

    assert_eq!(
        handoffs.answer("bot-h", &card.wait_id, &json!({ "outcome": "maybe" })),
        BotHandoffAnswerOutcome::Invalid
    );
    assert_eq!(handoffs.pending(Some("bot-h")).len(), 1, "an invalid answer keeps the card waiting");
    assert_eq!(
        handoffs.answer("bot-h", &card.wait_id, &json!({ "outcome": "done", "note": "Entered 481 516." })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(
        handoffs.answer("bot-h", &card.wait_id, &json!({ "outcome": "skipped" })),
        BotHandoffAnswerOutcome::NotWaiting,
        "the first answer wins"
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");

    let entries = root.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert_eq!(results.len(), 1, "the answer is recorded once");
    assert_eq!(results[0].get("isError").and_then(Value::as_bool), Some(false));
    assert_eq!(text_of(&results[0]), format!("{DONE_TEXT}\nTheir note: Entered 481 516."));
    let rows = answer_rows(&entries);
    assert_eq!(rows.len(), 1);
    match &rows[0] {
        BotTranscriptEntry::HandoffResult { id, kind, outcome, action, note, origin, .. } => {
            assert_eq!(id, &format!("handoff:{}", card.tool_call_id));
            assert_eq!(kind, "action");
            assert_eq!(outcome, "done");
            assert_eq!(action, ACTION);
            assert_eq!(note.as_deref(), Some("Entered 481 516."));
            assert_eq!(*origin, None);
        }
        other => panic!("unexpected row {other:?}"),
    }
    assert_eq!(faux.calls(), 2, "the model continues once, after the answer");
    harness.close().await.unwrap();
}

/// ts: Skip tells the model not to find another way, and reads as skipped on the person's side
#[tokio::test]
async fn skip_tells_the_model_not_to_find_another_way_and_reads_as_skipped_on_the_persons_side() {
    let faux =
        FauxModels::new(vec![hand_off_once(Some(json!({ "action": ACTION }))), faux_text("Okay, I'll leave it.")]);
    let handoffs = create_bot_handoffs();
    let (harness, root) = open_memory_harness(
        faux.clone(),
        registry_with(handoff_entries("bot-skip", &handoffs, BotHandoffDeps::default())),
    );
    let handle = root.submit(SubmitInput::input("log in")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-skip")).is_empty()).await;
    let card = handoffs.pending(Some("bot-skip")).remove(0);
    assert_eq!(card.open, None, "no link, no Open");
    assert_eq!(
        handoffs.answer("bot-skip", &card.wait_id, &json!({ "outcome": "skipped" })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert_eq!(text_of(&results[0]), SKIP_TEXT);
    let rows = answer_rows(&entries);
    assert_eq!(rows.len(), 1);
    match &rows[0] {
        BotTranscriptEntry::HandoffResult { outcome, note, .. } => {
            assert_eq!(outcome, "skipped");
            assert_eq!(*note, None);
        }
        other => panic!("unexpected row {other:?}"),
    }
    harness.close().await.unwrap();
}

/// ts: Stop while a card waits withdraws it without recording an answer; a late answer is refused
#[tokio::test]
async fn stop_while_a_card_waits_withdraws_it_without_recording_an_answer_a_late_answer_is_refused() {
    let faux = FauxModels::new(vec![hand_off_once(None), faux_text("never requested")]);
    let handoffs = create_bot_handoffs();
    let (harness, root) = open_memory_harness(
        faux.clone(),
        registry_with(handoff_entries("bot-stop", &handoffs, BotHandoffDeps::default())),
    );
    let handle = root.submit(SubmitInput::input("log in")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-stop")).is_empty()).await;
    let card = handoffs.pending(Some("bot-stop")).remove(0);
    root.abort().await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "unanswered");
    assert!(handoffs.pending(Some("bot-stop")).is_empty(), "the card is withdrawn");
    assert_eq!(
        handoffs.answer("bot-stop", &card.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::NotWaiting
    );
    let entries = root.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert!(
        results.iter().all(|result| result.get("isError").and_then(Value::as_bool) == Some(true)),
        "no answer was recorded"
    );
    assert!(answer_rows(&entries).is_empty(), "nothing reads as the person's answer");
    assert_eq!(faux.calls(), 1, "the model is not asked to continue");
    harness.close().await.unwrap();
}

/// ts: two hand-offs in one round are shown one at a time
#[tokio::test]
async fn two_handoffs_in_one_round_are_shown_one_at_a_time() {
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![
            faux_call("call-one", "hand_off", json!({ "action": ACTION })),
            faux_call("call-two", "hand_off", json!({ "action": "Approve the payment" })),
        ]),
        faux_text("All set."),
    ]);
    let handoffs = create_bot_handoffs();
    let most = Arc::new(AtomicUsize::new(0));
    let most_for = Arc::clone(&most);
    let handoffs_for = handoffs.clone();
    let _unsubscribe = handoffs.on_change(move |_| {
        let count = handoffs_for.pending(None).len();
        most_for.fetch_max(count, Ordering::SeqCst);
    });
    let (harness, root) = open_memory_harness(
        faux.clone(),
        registry_with(handoff_entries("bot-two", &handoffs, BotHandoffDeps::default())),
    );
    let handle = root.submit(SubmitInput::input("pay the bill")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-two")).is_empty()).await;
    let first = handoffs.pending(Some("bot-two")).remove(0);
    assert_eq!(first.action, ACTION);
    assert_eq!(
        handoffs.answer("bot-two", &first.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    wait_until(|| handoffs.pending(Some("bot-two")).first().is_some_and(|card| card.action == "Approve the payment"))
        .await;
    let next = handoffs.pending(Some("bot-two")).remove(0);
    assert_ne!(next.wait_id, first.wait_id);
    assert_eq!(
        handoffs.answer("bot-two", &next.wait_id, &json!({ "outcome": "skipped" })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    assert_eq!(most.load(Ordering::SeqCst), 1, "never two cards at once");
    let entries = root.context(None).unwrap().entries;
    let rows: Vec<(String, String)> = answer_rows(&entries)
        .into_iter()
        .filter_map(|entry| match entry {
            BotTranscriptEntry::HandoffResult { action, outcome, .. } => Some((action, outcome)),
            _ => None,
        })
        .collect();
    assert_eq!(
        rows,
        vec![(ACTION.to_owned(), "done".to_owned()), ("Approve the payment".to_owned(), "skipped".to_owned()),]
    );
    harness.close().await.unwrap();
}

/// ts: a link that is not https, or a blank step, is an error result and never shows a card
#[tokio::test]
async fn a_link_that_is_not_https_or_a_blank_step_is_an_error_result_and_never_shows_a_card() {
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![
            faux_call(
                "bad-http",
                "hand_off",
                json!({ "action": ACTION, "open": { "url": "http://bank.example/verify" } }),
            ),
            faux_call(
                "bad-creds",
                "hand_off",
                json!({ "action": ACTION, "open": { "url": "https://ada:pw@bank.example/" } }),
            ),
            faux_call("bad-blank", "hand_off", json!({ "action": "   " })),
        ]),
        faux_text("I'll describe the step instead."),
    ]);
    let handoffs = create_bot_handoffs();
    let shown = Arc::new(AtomicUsize::new(0));
    let shown_for = Arc::clone(&shown);
    let handoffs_for = handoffs.clone();
    let _unsubscribe = handoffs.on_change(move |_| {
        shown_for.fetch_add(handoffs_for.pending(None).len(), Ordering::SeqCst);
    });
    let (harness, root) =
        open_memory_harness(faux, registry_with(handoff_entries("bot-bad", &handoffs, BotHandoffDeps::default())));
    let handle = root.submit(SubmitInput::input("log in")).await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert_eq!(results.len(), 3);
    assert!(
        results.iter().all(|result| result.get("isError").and_then(Value::as_bool) == Some(true)),
        "each bad call failed"
    );
    assert!(text_of(&results[0]).contains("https://"), "{}", text_of(&results[0]));
    assert!(text_of(&results[2]).contains("needs an action"), "{}", text_of(&results[2]));
    assert_eq!(shown.load(Ordering::SeqCst), 0, "no card was ever shown");
    assert!(answer_rows(&entries).is_empty());
    harness.close().await.unwrap();
}

/// ts: a step in the Bot's own browser is marked for its screen; a place the Bot does not have is an error result
#[tokio::test]
async fn a_step_in_the_bots_own_browser_is_marked_for_its_screen_a_place_the_bot_does_not_have_is_an_error_result() {
    let deps = BotHandoffDeps { targets: BotHandoffTargets { browser: true, computer: false } };
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![
            faux_call("where-computer", "hand_off", json!({ "action": ACTION, "where": "computer" })),
            faux_call("where-phone", "hand_off", json!({ "action": ACTION, "where": "phone" })),
            faux_call(
                "where-browser",
                "hand_off",
                json!({
                    "action": "Choose the delivery slot.",
                    "where": "browser",
                    "open": { "url": "https://shop.example/checkout" },
                }),
            ),
        ]),
        faux_text("Thanks, the slot is booked."),
    ]);
    let handoffs = create_bot_handoffs();
    let parameters =
        aiden_bot_runtime::tools::to_serde(bot_handoff_candidate("bot-where", &handoffs, deps).tool.parameters());
    assert!(parameters["properties"].get("where").is_some(), "`where` is offered when the Bot has a browser");
    let (harness, root) = open_memory_harness(faux, registry_with(handoff_entries("bot-where", &handoffs, deps)));
    let handle = root.submit(SubmitInput::input("book my groceries")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-where")).is_empty()).await;
    let card = handoffs.pending(Some("bot-where")).remove(0);
    assert_eq!(card.action, "Choose the delivery slot");
    assert_eq!(card.target, Some(aiden_bot_runtime::contracts::BotHandoffTarget::Browser));
    assert_eq!(card.open.as_ref().map(|open| open.url.as_str()), Some("https://shop.example/checkout"));
    assert_eq!(
        handoffs.answer("bot-where", &card.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert_eq!(
        results.iter().map(|result| result.get("isError").and_then(Value::as_bool)).collect::<Vec<_>>(),
        vec![Some(true), Some(true), Some(false)]
    );
    for result in &results[..2] {
        assert!(text_of(result).contains("where"), "{}", text_of(result));
    }
    harness.close().await.unwrap();
}

/// Rust-only: whatever a Bot has of its own, `hand_off` is main's declaration for it.
#[test]
fn hand_off_is_declared_as_main_declares_it_for_every_place_a_bot_has() {
    let handoffs = create_bot_handoffs();
    for (variant, browser, computer) in [
        ("no-place", false, false),
        ("browser", true, false),
        ("computer", false, true),
        ("browser-computer", true, true),
    ] {
        let deps = BotHandoffDeps { targets: BotHandoffTargets { browser, computer } };
        let tool = bot_handoff_candidate("bot-a", &handoffs, deps).tool;
        aiden_testkit::assert_published("hand_off", variant, tool.description(), tool.parameters());
    }
}

/// ts: a Bot without its own browser or computer is not offered `where`
#[tokio::test]
async fn a_bot_without_its_own_browser_or_computer_is_not_offered_where() {
    let faux = FauxModels::new(vec![faux_text("Nothing to hand over.")]);
    let handoffs = create_bot_handoffs();
    let candidate = bot_handoff_candidate("bot-nowhere", &handoffs, BotHandoffDeps::default());
    let parameters = aiden_bot_runtime::tools::to_serde(candidate.tool.parameters());
    assert!(parameters["properties"].get("where").is_none());
    let (harness, root) = open_memory_harness(faux, registry_with(vec![candidate]));
    let handle = root.submit(SubmitInput::input("hi")).await.unwrap();
    handle.wait().await.unwrap();
    harness.close().await.unwrap();
}

/// ts: quitting while a card waits withdraws it; Resume shows it again under the same waitId and applies one answer
#[tokio::test]
async fn quitting_while_a_card_waits_withdraws_it_resume_shows_it_again_under_the_same_wait_id_and_applies_one_answer()
{
    let profile = tempfile::tempdir().unwrap();
    let first_run = create_bot_handoffs();
    let faux_before = FauxModels::new(vec![hand_off_once(None)]);
    let (before_host, before) = profile_host(profile.path(), "bot-quit", &first_run, faux_before).await;
    before.conversation.configure(faux_config()).unwrap();
    before.conversation.submit(SubmitInput::input("log in").with_request_id("quit-1")).await.unwrap();
    wait_until(|| !first_run.pending(Some("bot-quit")).is_empty()).await;
    let asked = first_run.pending(Some("bot-quit")).remove(0);
    before_host.shutdown().await.unwrap();
    assert!(first_run.pending(Some("bot-quit")).is_empty(), "quitting withdraws the card");
    assert_eq!(
        first_run.answer("bot-quit", &asked.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::NotWaiting
    );

    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![faux_text("Signed in, checking now.")]);
    let (reopened_host, reopened) = profile_host(profile.path(), "bot-quit", &handoffs, faux.clone()).await;
    assert!(handoffs.pending(Some("bot-quit")).is_empty(), "nothing is shown before Resume");
    assert_eq!(reopened.harness.inspect().unwrap().interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-quit")).is_empty()).await;
    assert_eq!(handoffs.pending(Some("bot-quit"))[0].wait_id, asked.wait_id);
    assert_eq!(
        handoffs.answer("bot-quit", &asked.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    wait_done(&reopened.conversation, "quit-1").await;
    let entries = reopened.conversation.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert_eq!(results.iter().filter(|result| result.get("isError").and_then(Value::as_bool) != Some(true)).count(), 1);
    let answer = results.iter().find(|result| result.get("isError").and_then(Value::as_bool) != Some(true)).unwrap();
    assert_eq!(text_of(&results[0]), DONE_TEXT);
    assert_eq!(text_of(answer), DONE_TEXT);
    assert_eq!(faux.calls(), 1, "the hand-off is not re-generated, only the follow-up");
    reopened_host.shutdown().await.unwrap();
}

/// ts: after SIGKILL while a card waits, Resume shows it under the same waitId and applies one answer
#[tokio::test]
async fn after_sigkill_while_a_card_waits_resume_shows_it_under_the_same_wait_id_and_applies_one_answer() {
    let profile = tempfile::tempdir().unwrap();
    let mut child = spawn_child(
        "bot_handoff_tool::handoff_scenario_child",
        CHILD_MARKER,
        &[profile.path().to_string_lossy().into_owned(), "bot-h-kill".to_owned()],
    );
    let child_wait_id = wait_for_child_tag(&mut child, "HANDOFF");
    kill_child(&mut child);

    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![faux_text("Thanks, I'll carry on.")]);
    let (host, reopened) = profile_host(profile.path(), "bot-h-kill", &handoffs, faux.clone()).await;
    assert_eq!(reopened.harness.inspect().unwrap().interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-h-kill")).is_empty()).await;
    assert_eq!(handoffs.pending(Some("bot-h-kill"))[0].wait_id, child_wait_id, "the card keeps its waitId");
    assert_eq!(
        handoffs.answer("bot-h-kill", &child_wait_id, &json!({ "outcome": "skipped", "note": "Not this week." })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(
        handoffs.answer("bot-h-kill", &child_wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::NotWaiting
    );
    wait_done(&reopened.conversation, "handoff").await;
    let entries = reopened.conversation.context(None).unwrap().entries;
    let results = handoff_results(&entries);
    assert_eq!(results.len(), 1, "the answer is applied exactly once");
    assert_eq!(text_of(&results[0]), format!("{SKIP_TEXT}\nTheir note: Not this week."));
    assert_eq!(faux.calls(), 1, "only the follow-up answer is requested");
    host.shutdown().await.unwrap();
}

/// ts: deleting a Bot while its card waits withdraws the card
#[tokio::test]
async fn deleting_a_bot_while_its_card_waits_withdraws_the_card() {
    let profile = tempfile::tempdir().unwrap();
    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![hand_off_once(None)]);
    let (host, opened) = profile_host(profile.path(), "bot-del", &handoffs, faux).await;
    opened.conversation.configure(faux_config()).unwrap();
    opened.conversation.submit(SubmitInput::input("log in")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-del")).is_empty()).await;
    let card = handoffs.pending(Some("bot-del")).remove(0);
    host.destroy("bot-del").await.unwrap();
    assert!(handoffs.pending(Some("bot-del")).is_empty());
    assert_eq!(
        handoffs.answer("bot-del", &card.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::NotWaiting
    );
    host.shutdown().await.unwrap();
}

/// ts: hand-offs and questions are declared on every turn but refused at call time on routine or Telegram turns
#[tokio::test]
async fn handoffs_and_questions_are_declared_on_every_turn_but_refused_at_call_time_on_routine_or_telegram_turns() {
    let questions = create_bot_questions();
    let handoffs = create_bot_handoffs();
    let base = vec![
        bot_question_candidate("bot-gate", &questions),
        bot_handoff_candidate("bot-gate", &handoffs, BotHandoffDeps::default()),
    ];
    let facts = BotToolFacts::new(Default::default(), true, 0, false);
    for request_id in [
        None,
        Some("desk-1"),
        Some("remote:device:key"),
        Some("routine:task-1:2026-10-07T09:00:00.000Z"),
        Some("tg:1:2:0:3"),
    ] {
        let ctx = BotToolAssemblyContext::for_request("bot-gate", facts.clone(), request_id, false);
        let offered = assemble_bot_tool_candidates(&ctx, base.clone(), None).await;
        let names: Vec<&str> = offered.iter().map(|candidate| candidate.tool.name()).collect();
        assert_eq!(names, vec!["ask_user_question", BOT_HANDOFF_TOOL_NAME]);
    }
    let desk = BotToolAssemblyContext::for_request("bot-gate", facts.clone(), Some("desk-1"), false);
    assert_eq!(
        check_bot_tool_policy(&desk, BOT_HANDOFF_TOOL_NAME, &json!({ "action": ACTION }), None).await,
        BotAssembledPolicyDecision::Allow
    );
    for request_ids in
        [vec!["routine:task-1:2026-10-07T09:00:00.000Z"], vec!["tg:1:2:0:3"], vec!["desk-1", "tg:1:2:0:3"]]
    {
        let last = request_ids.last().copied();
        let mut ctx = BotToolAssemblyContext::for_request("bot-gate", facts.clone(), last, false);
        ctx.request_ids = request_ids.iter().map(|id| Some((*id).to_owned())).collect();
        ctx.turn.routine = request_ids.iter().any(|id| id.starts_with("routine:"));
        ctx.turn.retired_ingress = request_ids.iter().any(|id| id.starts_with("tg:"));
        for name in [BOT_HANDOFF_TOOL_NAME, "ask_user_question"] {
            match check_bot_tool_policy(&ctx, name, &json!({ "action": ACTION }), None).await {
                BotAssembledPolicyDecision::Block { reason } => {
                    assert!(
                        reason.contains("not available on this turn: nobody is here"),
                        "unexpected refusal {reason:?}"
                    );
                }
                other => panic!("expected refusal for {name} on {request_ids:?}, got {other:?}"),
            }
        }
    }
}

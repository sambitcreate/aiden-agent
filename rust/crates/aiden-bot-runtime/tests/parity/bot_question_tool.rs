//! port-of: main/services/bot-runtime/bot-question-tool.test.ts

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bot_runtime::bot_question_tool::bot_question_candidate;
use aiden_bot_runtime::bot_questions::{BotQuestionAnswerOutcome, BotQuestions, create_bot_questions};
use aiden_bot_runtime::bot_tool_assembly::{
    BotAssembledPolicyDecision, BotToolAssemblyContext, assemble_bot_tool_candidates, check_bot_tool_policy,
};
use aiden_bot_runtime::bot_tool_policy::BotToolFacts;
use aiden_bot_runtime::durable_harness::{SubmitInput, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::harness_host::BotHarnessHost;
use aiden_bot_runtime::live_projection::{BotTranscriptEntry, project_bot_transcript};
use serde_json::{Value, json};

use crate::support::{
    FauxModels, child_arguments, faux_call, faux_config, faux_text, faux_tool_use, host_for, json_answer, kill_child,
    open_memory_harness, print_tag, registry_with, spawn_child, wait_for_child_tag, wait_until,
};

const CHILD_MARKER: &str = "bot-question-child";

fn question_args() -> Value {
    json!({
        "questions": [{
            "question": "Which colour should the banner use?",
            "header": "Colour",
            "options": [
                { "label": "Blue", "description": "Calm and cool." },
                { "label": "Red", "description": "Loud and warm." },
                { "label": "Green", "description": "Fresh." }
            ]
        }]
    })
}

fn ask_once() -> aiden_pi_ai::types::AssistantMessage {
    faux_tool_use(vec![faux_call("call-question", "ask_user_question", question_args())])
}

pub(crate) fn ajson(value: &Value) -> aiden_json::Value {
    aiden_json::to_value(value).unwrap()
}

fn question_results(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .filter(|message| message.get("toolName").and_then(Value::as_str) == Some("ask_user_question"))
        .collect()
}

fn answer_bubbles(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<String> {
    project_bot_transcript(entries)
        .into_iter()
        .filter_map(|entry| match entry {
            BotTranscriptEntry::QuestionAnswer { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn question_entries(bot_id: &str, questions: &BotQuestions) -> Vec<aiden_bot_runtime::tools::BotToolCandidate> {
    vec![bot_question_candidate(bot_id, questions)]
}

async fn profile_host(
    profile: &Path,
    bot_id: &str,
    questions: &BotQuestions,
    faux: Arc<FauxModels>,
) -> (BotHarnessHost, aiden_bot_runtime::harness_host::BotHarnessOpenResult) {
    let questions_for = questions.clone();
    let bot_for = bot_id.to_owned();
    let host = host_for(
        profile,
        faux,
        Arc::new(move |id| {
            let bot_id = if id.bot_id().is_empty() { bot_for.clone() } else { id.bot_id().to_owned() };
            registry_with(question_entries(&bot_id, &questions_for))
        }),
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

/// Child-process half of the crash tests; returns immediately in normal test runs.
#[test]
fn question_scenario_child() {
    let Some(arguments) = child_arguments(CHILD_MARKER) else { return };
    let profile = arguments[0].clone();
    let bot_id = arguments[1].clone();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async move {
        let questions = create_bot_questions();
        let questions_for_change = questions.clone();
        let _unsubscribe = questions.on_change(move |id| {
            if let Some(prompt) = questions_for_change.pending(Some(id)).into_iter().next() {
                print_tag("QUESTION", &prompt.wait_id);
            }
        });
        let faux = FauxModels::new(vec![ask_once()]);
        let questions_for_registry = questions.clone();
        let host = host_for(
            Path::new(&profile),
            faux,
            Arc::new(move |id| registry_with(question_entries(id.bot_id(), &questions_for_registry))),
            None,
        );
        let opened = host.open(&bot_id).await.unwrap();
        opened.conversation.configure(faux_config()).unwrap();
        let _submission =
            opened.conversation.submit(SubmitInput::input("pick").with_request_id("question")).await.unwrap();
        wait_until(|| !questions.pending(Some(&bot_id)).is_empty()).await;
        std::future::pending::<()>().await;
    });
}

/// ts: a Bot asks, waits, and the first valid answer becomes one tool result and one reply bubble
#[tokio::test]
async fn a_bot_asks_waits_and_the_first_valid_answer_becomes_one_tool_result_and_one_reply_bubble() {
    let faux = FauxModels::new(vec![ask_once(), faux_text("Blue it is.")]);
    let questions = create_bot_questions();
    let (harness, root) = open_memory_harness(faux.clone(), registry_with(question_entries("bot-q", &questions)));
    let handle = root.submit(SubmitInput::input("pick a colour")).await.unwrap();
    wait_until(|| !questions.pending(Some("bot-q")).is_empty()).await;
    let prompt = questions.pending(Some("bot-q")).remove(0);
    let wait_id = prompt.wait_id.clone();
    assert!(
        faux.offered.lock().unwrap()[0].iter().any(|name| name == "ask_user_question"),
        "the question tool is offered on an attended turn"
    );
    let labels: Vec<&str> = prompt.questions[0].options.iter().map(|option| option.label.as_str()).collect();
    assert_eq!(labels, vec!["Blue", "Red", "Green"]);

    assert_eq!(
        questions.answer("bot-q", &wait_id, &ajson(&json_answer("q-other", "Blue"))),
        BotQuestionAnswerOutcome::Invalid,
        "another prompt id"
    );
    assert_eq!(
        questions.answer("bot-q", &wait_id, &ajson(&json_answer(&wait_id, "Purple"))),
        BotQuestionAnswerOutcome::Invalid,
        "an option it does not have"
    );
    assert_eq!(
        questions.answer(
            "bot-q",
            &wait_id,
            &ajson(&json!({
                "version": 1,
                "promptId": wait_id,
                "cancelled": false,
                "answers": [{ "questionIndex": 3, "kind": "option", "answer": "Blue" }],
            }))
        ),
        BotQuestionAnswerOutcome::Invalid,
        "a question index out of range"
    );
    assert_eq!(
        questions.answer("bot-other", &wait_id, &ajson(&json_answer(&wait_id, "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting,
        "another Bot's question"
    );
    assert_eq!(
        questions.answer("bot-q", "no-such-wait", &ajson(&json_answer("no-such-wait", "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting
    );
    assert_eq!(questions.pending(Some("bot-q")).len(), 1, "refused answers leave the question waiting");

    let outcomes = [
        questions.answer("bot-q", &wait_id, &ajson(&json_answer(&wait_id, "Blue"))),
        questions.answer("bot-q", &wait_id, &ajson(&json_answer(&wait_id, "Red"))),
    ];
    assert_eq!(outcomes, [BotQuestionAnswerOutcome::Answered, BotQuestionAnswerOutcome::NotWaiting]);
    assert_eq!(handle.wait().await.unwrap().status, "done");

    let entries = root.context(None).unwrap().entries;
    let results = question_results(&entries);
    assert_eq!(results.len(), 1, "the answer is recorded once");
    assert_eq!(results[0].get("isError").and_then(Value::as_bool), Some(false));
    let text = results[0]["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("Answer: Blue"), "{text}");
    assert_eq!(answer_bubbles(&entries), vec!["Blue"], "the person's choice reads as their reply");
    assert_eq!(faux.calls(), 2);
    harness.close().await.unwrap();
}

/// ts: Stop while a question waits withdraws it without recording an answer; a late answer is refused
#[tokio::test]
async fn stop_while_a_question_waits_withdraws_it_without_recording_an_answer_a_late_answer_is_refused() {
    let faux = FauxModels::new(vec![ask_once(), faux_text("never requested")]);
    let questions = create_bot_questions();
    let (harness, root) = open_memory_harness(faux.clone(), registry_with(question_entries("bot-stop", &questions)));
    let handle = root.submit(SubmitInput::input("pick")).await.unwrap();
    wait_until(|| !questions.pending(Some("bot-stop")).is_empty()).await;
    let prompt = questions.pending(Some("bot-stop")).remove(0);
    root.abort().await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "unanswered");
    assert!(questions.pending(Some("bot-stop")).is_empty(), "the card is withdrawn");
    assert_eq!(
        questions.answer("bot-stop", &prompt.wait_id, &ajson(&json_answer(&prompt.wait_id, "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting
    );
    let entries = root.context(None).unwrap().entries;
    let results = question_results(&entries);
    assert!(
        results.iter().all(|result| result.get("isError").and_then(Value::as_bool) == Some(true)),
        "no successful answer was recorded"
    );
    assert!(answer_bubbles(&entries).is_empty(), "no reply bubble for a question nobody answered");
    assert_eq!(faux.calls(), 1, "the model is not asked to continue");
    harness.close().await.unwrap();
}

/// ts: two questions in one round are shown one at a time
#[tokio::test]
async fn two_questions_in_one_round_are_shown_one_at_a_time() {
    let second = json!({
        "questions": [{
            "question": "Which size?",
            "header": "Size",
            "options": [
                { "label": "Small", "description": "Little." },
                { "label": "Green", "description": "Medium." }
            ]
        }]
    });
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![
            faux_call("call-one", "ask_user_question", question_args()),
            faux_call("call-two", "ask_user_question", second),
        ]),
        faux_text("Done."),
    ]);
    let questions = create_bot_questions();
    let most = Arc::new(AtomicUsize::new(0));
    let most_for = Arc::clone(&most);
    let questions_for = questions.clone();
    let _unsubscribe = questions.on_change(move |_| {
        let count = questions_for.pending(None).len();
        most_for.fetch_max(count, Ordering::SeqCst);
    });
    let (harness, root) = open_memory_harness(faux.clone(), registry_with(question_entries("bot-two", &questions)));
    let handle = root.submit(SubmitInput::input("pick")).await.unwrap();
    wait_until(|| !questions.pending(Some("bot-two")).is_empty()).await;
    let first = questions.pending(Some("bot-two")).remove(0);
    assert_eq!(first.questions[0].header, "Colour");
    assert_eq!(
        questions.answer("bot-two", &first.wait_id, &ajson(&json_answer(&first.wait_id, "Red"))),
        BotQuestionAnswerOutcome::Answered
    );
    wait_until(|| questions.pending(Some("bot-two")).first().is_some_and(|p| p.questions[0].header == "Size")).await;
    let next = questions.pending(Some("bot-two")).remove(0);
    assert_ne!(next.wait_id, first.wait_id);
    assert_eq!(
        questions.answer("bot-two", &next.wait_id, &ajson(&json_answer(&next.wait_id, "Green"))),
        BotQuestionAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    assert_eq!(most.load(Ordering::SeqCst), 1, "never two cards at once");
    let entries = root.context(None).unwrap().entries;
    assert_eq!(answer_bubbles(&entries), vec!["Red", "Green"]);
    harness.close().await.unwrap();
}

/// ts: quitting while a question waits withdraws it; Resume re-asks under the same waitId and applies one answer
#[tokio::test]
async fn quitting_while_a_question_waits_withdraws_it_resume_re_asks_under_the_same_wait_id_and_applies_one_answer() {
    let profile = tempfile::tempdir().unwrap();
    let first_run = create_bot_questions();
    let faux_before = FauxModels::new(vec![ask_once()]);
    let (before_host, before) = profile_host(profile.path(), "bot-quit", &first_run, faux_before).await;
    before.conversation.configure(faux_config()).unwrap();
    before.conversation.submit(SubmitInput::input("pick").with_request_id("quit-1")).await.unwrap();
    wait_until(|| !first_run.pending(Some("bot-quit")).is_empty()).await;
    let asked = first_run.pending(Some("bot-quit")).remove(0);
    before_host.shutdown().await.unwrap();
    assert!(first_run.pending(Some("bot-quit")).is_empty(), "quitting withdraws the card");
    assert_eq!(
        first_run.answer("bot-quit", &asked.wait_id, &ajson(&json_answer(&asked.wait_id, "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting
    );

    let questions = create_bot_questions();
    let faux = FauxModels::new(vec![faux_text("Green, noted.")]);
    let (reopened_host, reopened) = profile_host(profile.path(), "bot-quit", &questions, faux.clone()).await;
    assert!(questions.pending(Some("bot-quit")).is_empty(), "nothing is asked before Resume");
    let inspection = reopened.harness.inspect().unwrap();
    assert_eq!(inspection.interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    wait_until(|| !questions.pending(Some("bot-quit")).is_empty()).await;
    assert_eq!(questions.pending(Some("bot-quit"))[0].wait_id, asked.wait_id);
    assert_eq!(
        questions.answer("bot-quit", &asked.wait_id, &ajson(&json_answer(&asked.wait_id, "Green"))),
        BotQuestionAnswerOutcome::Answered
    );
    wait_until_async(|| async { submission_status(&reopened.conversation, "quit-1").await == "done" }).await;
    let entries = reopened.conversation.context(None).unwrap().entries;
    assert_eq!(question_results(&entries).len(), 1);
    assert_eq!(answer_bubbles(&entries), vec!["Green"]);
    assert_eq!(faux.calls(), 1, "the question is not re-generated, only the follow-up");
    reopened_host.shutdown().await.unwrap();
}

async fn wait_until_async<F, Fut>(mut predicate: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !predicate().await {
        if tokio::time::Instant::now() > deadline {
            panic!("Timed out waiting for condition");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// ts: after SIGKILL while a question waits, Resume re-asks it under the same waitId and applies one answer
#[tokio::test]
async fn after_sigkill_while_a_question_waits_resume_re_asks_it_under_the_same_wait_id_and_applies_one_answer() {
    let profile = tempfile::tempdir().unwrap();
    let mut child = spawn_child(
        "bot_question_tool::question_scenario_child",
        CHILD_MARKER,
        &[profile.path().to_string_lossy().into_owned(), "bot-q-kill".to_owned()],
    );
    let child_wait_id = wait_for_child_tag(&mut child, "QUESTION");
    kill_child(&mut child);

    let questions = create_bot_questions();
    let faux = FauxModels::new(vec![faux_text("Thanks, going with Red.")]);
    let (host, reopened) = profile_host(profile.path(), "bot-q-kill", &questions, faux.clone()).await;
    let inspection = reopened.harness.inspect().unwrap();
    assert_eq!(inspection.interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    wait_until(|| !questions.pending(Some("bot-q-kill")).is_empty()).await;
    assert_eq!(questions.pending(Some("bot-q-kill"))[0].wait_id, child_wait_id, "the question keeps its waitId");
    assert_eq!(
        questions.answer("bot-q-kill", &child_wait_id, &ajson(&json_answer(&child_wait_id, "Red"))),
        BotQuestionAnswerOutcome::Answered
    );
    assert_eq!(
        questions.answer("bot-q-kill", &child_wait_id, &ajson(&json_answer(&child_wait_id, "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting
    );
    wait_until_async(|| async { submission_status(&reopened.conversation, "question").await == "done" }).await;
    let entries = reopened.conversation.context(None).unwrap().entries;
    let results = question_results(&entries);
    assert_eq!(results.len(), 1, "the answer is applied exactly once");
    let text = results[0]["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("Answer: Red"), "{text}");
    assert_eq!(faux.calls(), 1, "only the follow-up answer is requested");
    host.shutdown().await.unwrap();
}

/// ts: Dismiss after SIGKILL ends the paused question without asking it or recording an answer
#[tokio::test]
async fn dismiss_after_sigkill_ends_the_paused_question_without_asking_it_or_recording_an_answer() {
    let profile = tempfile::tempdir().unwrap();
    let mut child = spawn_child(
        "bot_question_tool::question_scenario_child",
        CHILD_MARKER,
        &[profile.path().to_string_lossy().into_owned(), "bot-q-dismiss".to_owned()],
    );
    let _ = wait_for_child_tag(&mut child, "QUESTION");
    kill_child(&mut child);

    let questions = create_bot_questions();
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_for = Arc::clone(&asked);
    let questions_for = questions.clone();
    let _unsubscribe = questions.on_change(move |_| {
        asked_for.fetch_add(questions_for.pending(None).len(), Ordering::SeqCst);
    });
    let faux = FauxModels::new(vec![faux_text("never requested")]);
    let (host, reopened) = profile_host(profile.path(), "bot-q-dismiss", &questions, faux.clone()).await;
    reopened.conversation.abort().await.unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 0, "the dismissed question is never shown again");
    let entries = reopened.conversation.context(None).unwrap().entries;
    let results = question_results(&entries);
    assert!(results.iter().all(|result| result.get("isError").and_then(Value::as_bool) == Some(true)));
    assert!(answer_bubbles(&entries).is_empty());
    assert_eq!(faux.calls(), 0);
    host.shutdown().await.unwrap();
}

/// ts: deleting a Bot while its question waits withdraws the card
#[tokio::test]
async fn deleting_a_bot_while_its_question_waits_withdraws_the_card() {
    let profile = tempfile::tempdir().unwrap();
    let questions = create_bot_questions();
    let faux = FauxModels::new(vec![ask_once()]);
    let (host, opened) = profile_host(profile.path(), "bot-del", &questions, faux).await;
    opened.conversation.configure(faux_config()).unwrap();
    opened.conversation.submit(SubmitInput::input("pick")).await.unwrap();
    wait_until(|| !questions.pending(Some("bot-del")).is_empty()).await;
    let prompt = questions.pending(Some("bot-del")).remove(0);
    host.destroy("bot-del").await.unwrap();
    assert!(questions.pending(Some("bot-del")).is_empty());
    assert_eq!(
        questions.answer("bot-del", &prompt.wait_id, &ajson(&json_answer(&prompt.wait_id, "Blue"))),
        BotQuestionAnswerOutcome::NotWaiting
    );
    host.shutdown().await.unwrap();
}

/// ts: the question tool stays declared on routine or Telegram turns, and a call there is refused
#[tokio::test]
async fn the_question_tool_stays_declared_on_routine_or_telegram_turns_and_a_call_there_is_refused() {
    let questions = create_bot_questions();
    let base = question_entries("bot-gate", &questions);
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
        assert_eq!(names, vec!["ask_user_question"]);
    }
    let desk = BotToolAssemblyContext::for_request("bot-gate", facts.clone(), Some("desk-1"), false);
    assert_eq!(
        check_bot_tool_policy(&desk, "ask_user_question", &json!({}), None).await,
        BotAssembledPolicyDecision::Allow
    );
    for request_ids in [Some("routine:task-1:2026-10-07T09:00:00.000Z"), Some("tg:1:2:0:3")] {
        let ctx = BotToolAssemblyContext::for_request("bot-gate", facts.clone(), request_ids, false);
        let decision = check_bot_tool_policy(&ctx, "ask_user_question", &json!({}), None).await;
        assert!(matches!(decision, BotAssembledPolicyDecision::Block { .. }), "{request_ids:?}");
    }
}

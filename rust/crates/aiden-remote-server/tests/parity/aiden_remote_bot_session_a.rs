//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value as SjValue;
use serde_json::json as sjson;

use aiden_bot_runtime::bot_questions::BotQuestions;
use aiden_bot_runtime::error::BotSignal;
use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::handoffs::{BotHandoffAudience, LEGACY_AUDIENCE};
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionError, BotSessionState,
    BotTurnIntent, BotTurnIntents, QuestionsPort, project_bot_session_entries, project_bot_session_state,
    redact_remote_error, redact_remote_text, tail_within_json_bytes,
};

use aiden_remote_host::util::BoxFut;
use aiden_remote_server::bots::session::{
    MemoryEdit, MemoryEditResult, MemoryEntry, MemoryPort, MemoryStoreView, MemoryView, NotificationOptions,
    PresetsPort, ProposalRespondInput, ProposalRespondResult, ProposalsError, ProposalsPort, RoutineData,
    RoutineNotificationsPort, RoutinePatch, RoutinesPort, project_aiden_remote_bot_memory,
};

use crate::aiden_remote_bot_session_support::*;
use serde_json::json as a_remote_sjson;

/// ts: a second Resume with the same request key is a no-op that returns the current state
#[tokio::test]
async fn a_second_resume_with_the_same_request_key_is_a_noop_that_returns_the_current_state() {
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "sub_1".to_owned(), blocked: None });
    let service = session_service(fake.clone());

    let first = service
        .resume(DEVICE_ID, BOT_ID, resume_key(), &aiden_json::json!({}), AudienceOptions::default(), false)
        .await
        .unwrap();
    let second = service
        .resume(DEVICE_ID, BOT_ID, resume_key(), &aiden_json::json!({}), AudienceOptions::default(), false)
        .await
        .unwrap();

    assert_eq!(first, aiden_json::json!({ "state": "running", "interrupted": false }));
    assert_eq!(second, first);
    assert_eq!(fake.calls.resume(), 1, "the provider-facing resume runs once");
    service.close().await;
}

/// ts: unknown provider cost Resume needs negotiated explicit consent and its accepted key replays once
#[tokio::test]
async fn unknown_provider_cost_resume_needs_negotiated_explicit_consent_and_its_accepted_key_replays_once() {
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None });
    let effects = Arc::new(AtomicUsize::new(0));
    let effects_hook = Arc::clone(&effects);
    let receipt = cost_receipt();
    let receipt_hook = receipt.clone();
    let runtime = runtime_variant(&fake, None, |hooks| {
        hooks.resume = Some(Arc::new(move |handle, _bot, _request, options| {
            let effects = Arc::clone(&effects_hook);
            let receipt = receipt_hook.clone();
            Box::pin(async move {
                if !options.acknowledge_unknown_cost
                    || options.expected_cost_receipt_id.as_deref() != Some(receipt.as_str())
                {
                    return Err(BotSessionError::new("spending_unconfirmed"));
                }
                effects.fetch_add(1, Ordering::SeqCst);
                handle.calls.resume.fetch_add(1, Ordering::SeqCst);
                let current = handle.state();
                if let BotSessionState::Interrupted { submission_id, .. } = current {
                    let next = BotSessionState::Running { submission_id };
                    handle.set_state(next.clone());
                    return Ok(next);
                }
                Ok(current)
            })
        }));
    });
    let service = session_service(runtime);
    expect_error(
        service
            .resume(DEVICE_ID, BOT_ID, "cost-unconfirmed-01", &aiden_json::json!({}), AudienceOptions::default(), true)
            .await,
        ErrorCode::OperationStale,
        409,
    );
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    expect_error(
        service
            .resume(
                DEVICE_ID,
                BOT_ID,
                "cost-legacy-client",
                &aiden_json::json!({
                    "acknowledgeUnknownCost": true,
                    "expectedSubmissionId": "10",
                    "expectedCostReceiptId": receipt,
                }),
                AudienceOptions::default(),
                false,
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert!(
        service
            .resume(
                DEVICE_ID,
                BOT_ID,
                "cost-invalid-false",
                &aiden_json::json!({ "acknowledgeUnknownCost": false }),
                AudienceOptions::default(),
                true,
            )
            .await
            .is_err()
    );
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    expect_error(
        service
            .resume(
                DEVICE_ID,
                BOT_ID,
                "cost-missing-token",
                &aiden_json::json!({ "acknowledgeUnknownCost": true, "expectedSubmissionId": "10" }),
                AudienceOptions::default(),
                true,
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    let confirmation = aiden_json::json!({
        "acknowledgeUnknownCost": true,
        "expectedSubmissionId": "10",
        "expectedCostReceiptId": receipt,
    });
    let accepted = service
        .resume(DEVICE_ID, BOT_ID, "cost-confirmed-key1", &confirmation, AudienceOptions::default(), true)
        .await
        .unwrap();
    assert_eq!(accepted.get("state").and_then(Value::as_str), Some("running"));
    service
        .resume(DEVICE_ID, BOT_ID, "cost-confirmed-key1", &confirmation, AudienceOptions::default(), true)
        .await
        .unwrap();
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    let conflict = service
        .resume(
            DEVICE_ID,
            BOT_ID,
            "cost-confirmed-key1",
            &aiden_json::json!({
                "acknowledgeUnknownCost": true,
                "expectedSubmissionId": "10",
                "expectedCostReceiptId": format!("cost_{}", "b".repeat(64)),
            }),
            AudienceOptions::default(),
            true,
        )
        .await;
    expect_error(conflict, ErrorCode::IdempotencyConflict, 409);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    service.close().await;
}

/// ts: a Resume after the turn already resumed reads the current state without a second resume
#[tokio::test]
async fn a_resume_after_the_turn_already_resumed_reads_the_current_state_without_a_second_resume() {
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "sub_1".to_owned(), blocked: None });
    let service = session_service(fake.clone());
    service
        .resume(DEVICE_ID, BOT_ID, resume_key(), &aiden_json::json!({}), AudienceOptions::default(), false)
        .await
        .unwrap();
    let replayed = service
        .resume(DEVICE_ID, BOT_ID, "resume-request-0002", &aiden_json::json!({}), AudienceOptions::default(), false)
        .await
        .unwrap();
    assert_eq!(replayed.get("state").and_then(Value::as_str), Some("running"));
    assert_eq!(fake.calls.resume(), 2, "a new request key is a new request");
    service.close().await;
}

/// ts: a Bot without a model reports needs_model on its session and preset summaries
#[tokio::test]
async fn a_bot_without_a_model_reports_needs_model_on_its_session_and_preset_summaries() {
    let states: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(HashMap::from([(BOT_ID.to_owned(), "needs_model".to_owned())])));
    let states_hook = Arc::clone(&states);
    let harness = bots_harness_with(
        vec![bot()],
        false,
        Arc::new(move |ids| {
            let map = {
                let guard = states_hook.lock().unwrap();
                ids.into_iter()
                    .filter_map(|id| guard.get(&id).cloned().map(|state| (id, state)))
                    .collect::<HashMap<_, _>>()
            };
            Box::pin(async move { Ok(map) })
        }),
        Arc::new(|_| 0),
        None,
        None,
    );
    let summary_service = Arc::clone(&harness.service);
    let fake = fake_runtime(BotSessionState::NeedsModel);
    let service = session_service_with(fake.clone(), harness);
    let session = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(session.get("state").and_then(Value::as_str), Some("needs_model"));
    assert_eq!(session.get("interrupted"), Some(&Value::from(false)));
    assert_eq!(session.get("entries").and_then(Value::as_array).map(Vec::len), Some(0));
    let summary = summary_service.summary_of(BOT_ID).await.unwrap();
    assert_eq!(summary.get("sessionState").and_then(Value::as_str), Some("needs_model"));
    service.close().await;
}

/// ts: a model error that blocks a turn is reported as unavailable, not as an unknown state
#[tokio::test]
async fn a_model_error_that_blocks_a_turn_is_reported_as_unavailable_not_as_an_unknown_state() {
    assert_eq!(
        project_bot_session_state(
            &BotSessionState::ModelError { message: "Sign in to the provider.".to_owned() },
            LEGACY_AUDIENCE,
        ),
        aiden_json::json!({ "state": "unavailable", "interrupted": false }),
    );
    assert_eq!(
        project_bot_session_state(
            &BotSessionState::Interrupted {
                submission_id: "sub_1".to_owned(),
                blocked: Some("access_changed".to_owned()),
            },
            LEGACY_AUDIENCE,
        ),
        aiden_json::json!({ "state": "interrupted", "interrupted": true, "blocked": "access_changed" }),
    );
}

/// ts: Stop ends a running turn but leaves an interrupted one for Dismiss
#[tokio::test]
async fn stop_ends_a_running_turn_but_leaves_an_interrupted_one_for_dismiss() {
    let running = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    session_service(running.clone())
        .stop(DEVICE_ID, BOT_ID, "stop-request-0001", &aiden_json::json!({}), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(running.calls.abort(), 1);

    let interrupted = fake_runtime(BotSessionState::Interrupted { submission_id: "sub_1".to_owned(), blocked: None });
    let service = session_service(interrupted.clone());
    let view = service
        .stop(DEVICE_ID, BOT_ID, "stop-request-0002", &aiden_json::json!({}), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(interrupted.calls.abort(), 0, "a paused turn is not aborted by Stop");
    assert_eq!(view.get("state").and_then(Value::as_str), Some("interrupted"));
}

/// ts: a phone's Stop reads Stopping wherever the Bot is open, a Stop that fails takes it back, and Resume is the runtime's to announce
#[tokio::test]
async fn a_phones_stop_reads_stopping_wherever_the_bot_is_open_a_stop_that_fails_takes_it_back_and_resume_is_the_runtimes_to_announce()
 {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let refuse = Arc::new(AtomicBool::new(false));
    let refuse_hook = Arc::clone(&refuse);
    let runtime = runtime_variant(&fake, None, |hooks| {
        hooks.stop = Some(Arc::new(move |handle, _bot| {
            let refuse = Arc::clone(&refuse_hook);
            Box::pin(async move {
                if refuse.load(Ordering::SeqCst) {
                    return Err(BotSessionError::with_message("", "The Bot is held by another Aiden."));
                }
                let current = handle.state();
                if matches!(current, BotSessionState::Running { .. }) {
                    handle.calls.abort.fetch_add(1, Ordering::SeqCst);
                    handle.set_state(BotSessionState::Idle);
                    return Ok(BotSessionState::Idle);
                }
                Ok(current)
            })
        }));
    });
    let intents = BotTurnIntents::new();
    let heard: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let heard_hook = Arc::clone(&heard);
    let _heard_sub = intents.on_intent(Arc::new(move |bot_id, intent| {
        let name = match intent {
            BotTurnIntent::Stopping => "stopping",
            BotTurnIntent::StopCancelled => "stopCancelled",
            BotTurnIntent::Resuming => "resuming",
        };
        heard_hook.lock().unwrap().push(format!("{name} {bot_id}"));
    }));
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_turn_intents(intents),
    );
    let stopped = service
        .stop(DEVICE_ID, BOT_ID, "stop-request-0101", &aiden_json::json!({}), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(stopped.get("state").and_then(Value::as_str), Some("idle"));
    assert_eq!(*heard.lock().unwrap(), vec![format!("stopping {BOT_ID}")]);
    service
        .stop(DEVICE_ID, BOT_ID, "stop-request-0101", &aiden_json::json!({}), AudienceOptions::default())
        .await
        .unwrap();
    assert_eq!(*heard.lock().unwrap(), vec![format!("stopping {BOT_ID}")], "a replayed request is not a second press");

    fake.set_state(BotSessionState::Running { submission_id: "sub_2".to_owned() });
    refuse.store(true, Ordering::SeqCst);
    assert!(
        service
            .stop(DEVICE_ID, BOT_ID, "stop-request-0102", &aiden_json::json!({}), AudienceOptions::default())
            .await
            .is_err()
    );
    assert_eq!(&heard.lock().unwrap()[1..], &[format!("stopping {BOT_ID}"), format!("stopCancelled {BOT_ID}")],);

    fake.set_state(BotSessionState::Interrupted { submission_id: "sub_2".to_owned(), blocked: None });
    let resumed = service
        .resume(DEVICE_ID, BOT_ID, resume_key(), &aiden_json::json!({}), AudienceOptions::default(), false)
        .await
        .unwrap();
    assert_eq!(resumed.get("state").and_then(Value::as_str), Some("running"));
    assert_eq!(heard.lock().unwrap().len(), 3);
    service.close().await;
}

/// ts: a session reopened on the host gets a new epoch, so clients refetch instead of folding
#[tokio::test]
async fn a_session_reopened_on_the_host_gets_a_new_epoch_so_clients_refetch_instead_of_folding() {
    let fake = fake_runtime(BotSessionState::Idle);
    let service = session_service(fake.clone());
    let before = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    fake.close_watch();
    for _ in 0..100 {
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let after = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_ne!(after.get("epoch"), before.get("epoch"));
    assert_eq!(after.get("seq").and_then(Value::as_f64), Some(0.0));
    service.close().await;
}

const COLOUR_QUESTIONS: &str = r#"[{"question":"Which colour should the banner use?","header":"Colour","multiSelect":false,"options":[{"label":"Blue","description":"Calm and cool."},{"label":"Red","description":"Loud and warm."}]}]"#;

fn colour_questions() -> serde_json::Value {
    serde_json::from_str(COLOUR_QUESTIONS).unwrap()
}

fn question_session(runtime: Arc<TestRuntime>) -> (BotQuestions, AidenRemoteBotSessionService) {
    let questions = real_questions();
    let harness = bots_harness(None, false);
    let options = AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
        .with_questions(Arc::new(questions.clone()))
        .with_presets(empty_presets())
        .with_notify_bots_changed(Arc::new(|_| {}))
        .with_projector_idle_ms(60_000);
    (questions, AidenRemoteBotSessionService::new(options))
}

fn answer_envelope(answer: &str) -> Value {
    aiden_json::json!({
        "version": 1,
        "promptId": WAIT_ID,
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": answer }],
    })
}

/// ts: a question asked and settled while a client watches moves the session forward with it
#[tokio::test]
async fn a_question_asked_and_settled_while_a_client_watches_moves_the_session_forward_with_it() {
    let (questions, service) =
        question_session(fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() }));
    let before = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(before.get("question"), Some(&Value::Null));

    let _asked_future = ask_question_future(&questions, WAIT_ID, colour_questions(), None);
    let asked = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(asked.get("question").and_then(|q| q.get("waitId")).and_then(Value::as_str), Some(WAIT_ID));
    let labels: Vec<String> = asked
        .get("question")
        .and_then(|q| q.get("questions"))
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .flat_map(|q| {
            q.get("options")
                .and_then(Value::as_array)
                .unwrap()
                .iter()
                .map(|o| o.get("label").and_then(Value::as_str).unwrap_or("").to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(labels, vec!["Blue", "Red"]);
    assert_eq!(
        asked.get("seq").and_then(Value::as_f64),
        Some(before.get("seq").and_then(Value::as_f64).unwrap() + 1.0),
        "the question went out as one frame"
    );

    assert_eq!(QuestionsPort::answer(&questions, BOT_ID, WAIT_ID, &answer_envelope("Red")), "answered");
    let settled = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(settled.get("question"), Some(&Value::Null));
    assert_eq!(
        settled.get("seq").and_then(Value::as_f64),
        Some(asked.get("seq").and_then(Value::as_f64).unwrap() + 1.0)
    );
    service.close().await;
}

/// ts: answering is idempotent per request UUID, and a second device's answer is refused
#[tokio::test]
async fn answering_is_idempotent_per_request_uuid_and_a_second_devices_answer_is_refused() {
    let (questions, service) =
        question_session(fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() }));
    let asked = ask_question_future(&questions, WAIT_ID, colour_questions(), None);
    let blue = option_answer("Blue");
    let red = option_answer("Red");
    let (phone, tablet) = tokio::join!(
        service.answer_question(DEVICE_ID, BOT_ID, WAIT_ID, "answer-request-0001", &blue, AudienceOptions::default()),
        service.answer_question("device_2", BOT_ID, WAIT_ID, "answer-request-0002", &red, AudienceOptions::default()),
    );
    assert_eq!(phone.unwrap(), aiden_json::json!({ "waitId": WAIT_ID }));
    expect_error(tablet, ErrorCode::QuestionExpired, 409);
    let response = asked.await.unwrap();
    assert_eq!(response.answers.len(), 1);

    assert_eq!(
        service
            .answer_question(
                DEVICE_ID,
                BOT_ID,
                WAIT_ID,
                "answer-request-0001",
                &option_answer("Blue"),
                AudienceOptions::default()
            )
            .await
            .unwrap(),
        aiden_json::json!({ "waitId": WAIT_ID }),
        "a retry with the same request UUID replays the receipt",
    );
    assert!(
        service
            .answer_question(
                DEVICE_ID,
                BOT_ID,
                WAIT_ID,
                "answer-request-0001",
                &option_answer("Red"),
                AudienceOptions::default()
            )
            .await
            .is_err(),
        "the same request UUID with another answer is not a replay",
    );
    service.close().await;
}

/// ts: an answer after the question was withdrawn is refused and records nothing
#[tokio::test]
async fn an_answer_after_the_question_was_withdrawn_is_refused_and_records_nothing() {
    let (questions, service) =
        question_session(fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() }));
    let signal = BotSignal::new();
    let asked = ask_question_future(&questions, WAIT_ID, colour_questions(), Some(signal.clone()));
    signal.abort("Stop, Dismiss, delete or quit");
    assert!(asked.await.is_err());
    for _attempt in ["first", "retry"] {
        expect_error(
            service
                .answer_question(
                    DEVICE_ID,
                    BOT_ID,
                    WAIT_ID,
                    "answer-request-0004",
                    &option_answer("Blue"),
                    AudienceOptions::default(),
                )
                .await,
            ErrorCode::QuestionExpired,
            409,
        );
    }
    assert!(questions.pending(None).is_empty());
    service.close().await;
}

/// ts: an answer the question does not accept is invalid and the question keeps waiting
#[tokio::test]
async fn an_answer_the_question_does_not_accept_is_invalid_and_the_question_keeps_waiting() {
    let (questions, service) =
        question_session(fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() }));
    let _asked = ask_question_future(&questions, WAIT_ID, colour_questions(), None);
    for (key, body) in [
        ("answer-request-0005", option_answer("Purple")),
        (
            "answer-request-0006",
            aiden_json::json!({ "cancelled": false, "answers": [{ "questionIndex": 3, "kind": "option", "answer": "Blue" }] }),
        ),
    ] {
        expect_error(
            service.answer_question(DEVICE_ID, BOT_ID, WAIT_ID, key, &body, AudienceOptions::default()).await,
            ErrorCode::InvalidRequest,
            400,
        );
    }
    expect_error(
        service
            .answer_question(
                DEVICE_ID,
                BOT_ID,
                WAIT_ID,
                "answer-request-0007",
                &aiden_json::json!({ "cancelled": false, "answers": [], "extra": 1 }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert!(
        service
            .answer_question(
                DEVICE_ID,
                "bot_missing",
                WAIT_ID,
                "answer-request-0008",
                &option_answer("Blue"),
                AudienceOptions::default()
            )
            .await
            .is_err()
    );
    assert_eq!(
        service
            .session(BOT_ID, AudienceOptions::default())
            .await
            .unwrap()
            .get("question")
            .and_then(|q| q.get("waitId"))
            .and_then(Value::as_str),
        Some(WAIT_ID),
    );
    service.close().await;
}

/// ts: an answered question reads as the person's message; a stopped one shows nothing
#[tokio::test]
async fn an_answered_question_reads_as_the_persons_message_a_stopped_one_shows_nothing() {
    let entries = vec![
        sjson!({
            "id": 7,
            "kind": "pi.tool-result",
            "model": [{
                "role": "toolResult",
                "toolName": "ask_user_question",
                "isError": false,
                "content": [{ "type": "text", "text": "1. Which colour should the banner use?\nAnswer: Blue" }],
                "details": { "answerText": "Blue" },
            }],
        }),
        sjson!({
            "id": 8,
            "kind": "pi.tool-result",
            "model": [{ "role": "toolResult", "toolName": "ask_user_question", "isError": true, "content": [{ "type": "text", "text": "aborted" }] }],
        }),
    ];
    assert_eq!(
        project_bot_session_entries(&entries, &HashMap::new()),
        vec![aiden_json::json!({ "type": "message", "id": "entry_7", "role": "user", "text": "Blue" })],
    );
}

/// ts: photos sent without words read as a caption on phones, and words keep their own text
#[tokio::test]
async fn photos_sent_without_words_read_as_a_caption_on_phones_and_words_keep_their_own_text() {
    let image = sjson!({ "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" });
    let with_content = |id: u64, content: SjValue| sjson!({ "id": id, "kind": "pi.user", "model": [{ "role": "user", "content": content, "timestamp": 1_700_000_000_000u64 }] });
    let entries = vec![
        with_content(1, sjson!([image])),
        with_content(2, sjson!([image, image])),
        with_content(3, sjson!([{ "type": "text", "text": "What is this?" }, image])),
    ];
    let texts: Vec<String> = project_bot_session_entries(&entries, &HashMap::new())
        .into_iter()
        .map(|entry| {
            if entry.get("type").and_then(Value::as_str) == Some("message") {
                entry.get("text").and_then(Value::as_str).unwrap_or("").to_owned()
            } else {
                entry.get("type").and_then(Value::as_str).unwrap_or("").to_owned()
            }
        })
        .collect();
    assert_eq!(texts, vec!["Sent a photo", "Sent 2 photos", "What is this?"]);
}

/// ts: phones see what the Mac shows: no self-intro prompt, no [SILENT] turn, and a failed turn surfaces
#[tokio::test]
async fn phones_see_what_the_mac_shows_no_self_intro_prompt_no_silent_turn_and_a_failed_turn_surfaces() {
    let silent_instruction = aiden_bots::scheduled_routines::BOT_ROUTINE_SILENT_INSTRUCTION;
    let entries = vec![
        notice(1, sjson!({ "notice": "hidden_input", "requestId": "intro:bot" })),
        user(2, "Introduce yourself to me for the first time."),
        assistant(3, "Hi, I'm your Meal Planner."),
        notice(4, sjson!({ "notice": "routine", "label": "Morning brief", "requestId": "routine:t:1" })),
        user(5, &format!("Check my inbox.\n\n{silent_instruction}")),
        assistant(6, "[SILENT]"),
        notice(7, sjson!({ "notice": "routine", "label": "Weekly plan", "requestId": "routine:t:2" })),
        user(8, &format!("Plan the week.\n\n{silent_instruction}")),
        assistant_with(
            9,
            "",
            "toolUse",
            Some(sjson!([{ "type": "toolCall", "id": "call_1", "name": "read", "arguments": {} }])),
            None,
        ),
        assistant(10, "Here's the plan."),
        user(11, "Thanks!"),
        assistant_with(12, "", "error", None, Some("429 from provider at /Users/sam/key")),
    ];
    let projected = project_bot_session_entries(&entries, &HashMap::new());
    let summary: Vec<Vec<Option<String>>> = projected
        .iter()
        .map(|entry| {
            if entry.get("type").and_then(Value::as_str) == Some("message") {
                vec![
                    entry.get("role").and_then(Value::as_str).map(str::to_owned),
                    entry.get("text").and_then(Value::as_str).map(str::to_owned),
                    entry.get("label").and_then(Value::as_str).map(str::to_owned),
                ]
            } else {
                vec![entry.get("type").and_then(Value::as_str).map(str::to_owned)]
            }
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            vec![Some("assistant".into()), Some("Hi, I'm your Meal Planner.".into()), None],
            vec![Some("user".into()), Some("Plan the week.".into()), Some("Weekly plan".into())],
            vec![Some("assistant".into()), Some("Here's the plan.".into()), None],
            vec![Some("user".into()), Some("Thanks!".into()), None],
            vec![Some("failed_turn".into())],
        ],
    );
    let failed = projected.last().unwrap();
    assert_eq!(
        failed,
        &aiden_json::json!({
            "type": "failed_turn",
            "id": "entry_12:failed",
            "createdAt": "2023-11-14T22:13:21.000Z",
            "retryText": "Thanks!",
        }),
    );
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session_entry(failed).unwrap(), *failed,);
}

/// ts: a failed routine or self-intro turn has nothing to retry, and text written before the failure stays
#[tokio::test]
async fn a_failed_routine_or_self_intro_turn_has_nothing_to_retry_and_text_written_before_the_failure_stays() {
    let silent_instruction = aiden_bots::scheduled_routines::BOT_ROUTINE_SILENT_INSTRUCTION;
    let entries = vec![
        notice(1, sjson!({ "notice": "routine", "label": "Weekly plan", "requestId": "routine:t:2" })),
        user(2, &format!("Plan the week.\n\n{silent_instruction}")),
        assistant_with(3, "", "error", None, None),
        user(4, "Try a shorter plan"),
        assistant_with(5, "Monday: soup", "error", None, None),
    ];
    let projected = project_bot_session_entries(&entries, &HashMap::new());
    let summary: Vec<Vec<Option<String>>> = projected
        .iter()
        .map(|entry| match entry.get("type").and_then(Value::as_str) {
            Some("failed_turn") => {
                vec![Some("failed_turn".into()), entry.get("retryText").and_then(Value::as_str).map(str::to_owned)]
            }
            Some("message") => vec![
                entry.get("role").and_then(Value::as_str).map(str::to_owned),
                entry.get("text").and_then(Value::as_str).map(str::to_owned),
            ],
            other => vec![other.map(str::to_owned)],
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            vec![Some("user".into()), Some("Plan the week.".into())],
            vec![Some("failed_turn".into()), None],
            vec![Some("user".into()), Some("Try a shorter plan".into())],
            vec![Some("assistant".into()), Some("Monday: soup".into())],
            vec![Some("failed_turn".into()), Some("Try a shorter plan".into())],
        ],
    );
}

/// ts: a routine label cut at the wire bound never splits an emoji, so the session stays servable
#[tokio::test]
async fn a_routine_label_cut_at_the_wire_bound_never_splits_an_emoji_so_the_session_stays_servable() {
    let label = format!("{}🍳 breakfast", "a".repeat(119));
    let entries = vec![
        notice(1, sjson!({ "notice": "routine", "label": label, "requestId": "routine:t:1" })),
        user(2, &format!("Cook something {}", "\u{FFFD}")),
    ];
    let projected = project_bot_session_entries(&entries, &HashMap::new());
    let session = aiden_remote_proto::bot::session::parse_bot_session(&aiden_json::json!({
        "botId": BOT_ID, "epoch": "epoch_1", "seq": 0, "state": "idle", "interrupted": false,
        "entries": projected, "hasOlder": false, "question": null, "approval": null,
    }))
    .unwrap();
    let message = session.get("entries").and_then(Value::as_array).and_then(|a| a.first()).unwrap();
    assert_eq!(message.get("type").and_then(Value::as_str), Some("message"));
    assert_eq!(message.get("label").and_then(Value::as_str), Some(format!("{}🍳", "a".repeat(119)).as_str()));
    assert_eq!(message.get("text").and_then(Value::as_str), Some("Cook something \u{FFFD}"));
}

/// ts: routine errors reach phones without local paths or key-shaped secrets
#[tokio::test]
async fn routine_errors_reach_phones_without_local_paths_or_key_shaped_secrets() {
    let redacted = redact_remote_error(
        "ENOENT: no such file '/Users/sam/Library/Application Support/Aiden/bots/bot~3a1/session.sqlite' (key sk-abcdefghijklmnopqrstuv)",
    );
    assert!(!redacted.contains("/Users"), "{redacted}");
    assert!(!redacted.contains("sk-abcdef"), "{redacted}");
    assert!(redacted.starts_with("ENOENT: no such file"), "{redacted}");
    assert_eq!(redact_remote_error("   "), "This routine failed.");
    let _ = redact_remote_text;
    let _ = tail_within_json_bytes;
}

/// ts: the session stream is gapless, clears a finished partial, and rewrites history with a snapshot
#[tokio::test]
async fn the_session_stream_is_gapless_clears_a_finished_partial_and_rewrites_history_with_a_snapshot() {
    let driven = TestConversation::new(vec![user(1, "Hi")], HashMap::new());
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let service = session_service(runtime);
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| s.frames.len() >= 1, "the first snapshot").await;
    assert_eq!(frame_type(&stream.frames[0]), "snapshot");

    driven.emit_partial(vec![user(1, "Hi")], Some("Hel")).await;
    fake.set_state(BotSessionState::Idle);
    driven.emit(vec![user(1, "Hi"), assistant(2, "Hello!")]).await;
    let routine =
        vec![notice(3, sjson!({ "notice": "routine", "label": "Brief", "requestId": "r" })), user(4, "Brief me")];
    let mut with_routine = vec![user(1, "Hi"), assistant(2, "Hello!")];
    with_routine.extend(routine.clone());
    driven.emit(with_routine.clone()).await;
    let mut silent = with_routine;
    silent.push(assistant(5, "[SILENT]"));
    driven.emit(silent).await;
    stream
        .until(|s| s.frames.iter().filter(|f| frame_type(f) == "snapshot").count() == 2, "the rewrite snapshot")
        .await;

    let seqs: Vec<u64> = stream.frames.iter().map(frame_seq).collect();
    assert!(
        seqs.iter().enumerate().all(|(index, seq)| *seq == seqs[0] + index as u64),
        "every frame is exactly one after the last"
    );
    assert!(stream.frames.iter().all(|frame| frame_epoch(frame) == frame_epoch(&stream.frames[0])));
    let types: Vec<&str> = stream.frames.iter().map(frame_type).collect();
    let partial_index = types.iter().position(|t| *t == "partial").expect("partial");
    let answer = types[partial_index + 1..].iter().position(|t| *t == "entry").unwrap() + partial_index + 1;
    assert_eq!(types[answer], "entry");
    assert_eq!(
        stream.frames[answer]
            .get("payload")
            .and_then(|p| p.get("entry"))
            .and_then(|e| e.get("text"))
            .and_then(Value::as_str),
        Some("Hello!"),
    );
    assert_eq!(types[answer + 1], "partial", "the partial is cleared explicitly after the answer arrives");
    let partial = &stream.frames[answer + 1];
    assert_eq!(partial.get("payload").and_then(|p| p.get("text")).and_then(Value::as_str), Some(""));
    let rewrite = stream.frames.last().unwrap();
    assert_eq!(frame_type(rewrite), "snapshot");
    let texts: Vec<String> = snapshot_session(rewrite)
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(texts, vec!["Hi", "Hello!"]);
    stream.close().await;
    service.close().await;
}

/// ts: deleting a Bot while its stream is open ends the stream and the next read is not found
#[tokio::test]
async fn deleting_a_bot_while_its_stream_is_open_ends_the_stream_and_the_next_read_is_not_found() {
    let driven = TestConversation::new(vec![user(1, "Hi")], HashMap::new());
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let harness = bots_harness(None, false);
    let application = Arc::clone(&harness.application);
    let service = session_service_with(runtime, harness);
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| s.frames.len() >= 1, "the first snapshot").await;
    application.set_exists(BOT_ID, false);
    driven.end();
    stream.until(|s| s.ended, "the stream to end").await;
    assert_eq!(frame_type(stream.frames.last().unwrap()), "closed");
    expect_error(service.session(BOT_ID, AudienceOptions::default()).await, ErrorCode::NotFound, 404);
    stream.close().await;
    service.close().await;
}

fn connect_card_service(
    driven: TestConversation,
    connected: Arc<Mutex<std::collections::HashSet<String>>>,
    granted: Arc<AtomicBool>,
) -> AidenRemoteBotSessionService {
    let fake = fake_runtime(BotSessionState::Idle);
    let harness = bots_harness(None, false);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    service_with_options(runtime, harness.bots, |options| {
        options.with_connect_card_status(Arc::new(move |_bot, plugin, _reason, _current| {
            let connected = Arc::clone(&connected);
            let granted = Arc::clone(&granted);
            Box::pin(async move {
                if connected.lock().unwrap().contains(&plugin) {
                    Ok(if granted.load(Ordering::SeqCst) { "connected".to_owned() } else { "needs_access".to_owned() })
                } else {
                    Ok("pending".to_owned())
                }
            })
        }))
    })
}

/// ts: a connect card finished on the Mac reads as connected on the next fetch, with nothing committed
#[tokio::test]
async fn a_connect_card_finished_on_the_mac_reads_as_connected_on_the_next_fetch_with_nothing_committed() {
    let driven =
        TestConversation::new(vec![user(1, "Help with email"), connect_card(2, "gmail", "pending")], HashMap::new());
    let connected = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let granted = Arc::new(AtomicBool::new(false));
    let service = connect_card_service(driven.clone(), Arc::clone(&connected), Arc::clone(&granted));
    let card_of = |session: &Value| -> (String, String) {
        let card = session
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .find(|e| e.get("type").and_then(Value::as_str) == Some("connect_card"))
            .expect("connect card");
        (
            card.get("status").and_then(Value::as_str).unwrap_or("").to_owned(),
            card.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
        )
    };
    assert_eq!(card_of(&service.session(BOT_ID, AudienceOptions::default()).await.unwrap()).0, "pending");
    connected.lock().unwrap().insert("gmail".to_owned());
    assert_eq!(card_of(&service.session(BOT_ID, AudienceOptions::default()).await.unwrap()).0, "pending");
    granted.store(true, Ordering::SeqCst);
    let shown = card_of(&service.session(BOT_ID, AudienceOptions::default()).await.unwrap());
    assert_eq!(shown.0, "connected");
    assert_eq!(shown.1, "Gmail");
    service.close().await;
}

/// ts: a phone watching the chat sees a connect card turn connected once the app is set up on the Mac
#[tokio::test]
async fn a_phone_watching_the_chat_sees_a_connect_card_turn_connected_once_the_app_is_set_up_on_the_mac() {
    let driven =
        TestConversation::new(vec![user(1, "Help with email"), connect_card(2, "gmail", "pending")], HashMap::new());
    let connected = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let service = connect_card_service(driven.clone(), Arc::clone(&connected), Arc::new(AtomicBool::new(true)));
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| s.frames.len() >= 1, "the first snapshot").await;
    connected.lock().unwrap().insert("gmail".to_owned());
    service.refresh_connect_cards().await;
    stream
        .until(
            |s| {
                s.frames.iter().any(|frame| {
                    frame_type(frame) == "snapshot"
                        && snapshot_session(frame).get("entries").and_then(Value::as_array).is_some_and(|entries| {
                            entries.iter().any(|e| {
                                e.get("type").and_then(Value::as_str) == Some("connect_card")
                                    && e.get("status").and_then(Value::as_str) == Some("connected")
                            })
                        })
                }) && s.frames.len() >= 2
            },
            "the connected card",
        )
        .await;
    let last = stream.frames.last().unwrap();
    assert_eq!(frame_seq(last), frame_seq(&stream.frames[0]) + 1, "the refresh is the next frame in sequence");
    stream.close().await;
    service.close().await;
}

/// ts: a connect card refreshed outside the phone's window does not reappear at the bottom of the chat
#[tokio::test]
async fn a_connect_card_refreshed_outside_the_phones_window_does_not_reappear_at_the_bottom_of_the_chat() {
    let mut history = vec![connect_card(1, "gmail", "pending")];
    for index in 0..201u64 {
        history.push(user(index + 2, &format!("Message {}", index + 2)));
    }
    let driven = TestConversation::new(history, HashMap::new());
    let connected = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let service = connect_card_service(driven.clone(), Arc::clone(&connected), Arc::new(AtomicBool::new(true)));
    let mut stream = open_stream(&service, BOT_ID).await;
    stream.until(|s| s.frames.len() >= 1, "the first snapshot").await;
    let first = snapshot_session(&stream.frames[0]);
    assert_eq!(first.get("hasOlder").and_then(Value::as_bool), Some(true));
    assert!(
        !first
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|e| e.get("type").and_then(Value::as_str) == Some("connect_card")),
        "the card starts outside the window"
    );
    connected.lock().unwrap().insert("gmail".to_owned());
    service.refresh_connect_cards().await;
    stream.until(|s| s.frames.len() >= 2, "the refresh").await;
    assert!(!stream.frames.iter().any(|frame| frame_type(frame) == "entry"), "no entry event appends the old card");
    let refreshed = stream.frames.last().unwrap();
    assert_eq!(frame_type(refreshed), "snapshot");
    let texts: Vec<String> = snapshot_session(refreshed)
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(texts.last().map(String::as_str), Some("Message 202"), "the newest message stays last");
    let first_texts: Vec<String> = first
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|e| e.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(texts, first_texts);
    stream.close().await;
    service.close().await;
}

/// ts: a connection request for an app Aiden can't connect is refused without bothering the Mac
#[tokio::test]
async fn a_connection_request_for_an_app_aiden_cant_connect_is_refused_without_bothering_the_mac() {
    let requested: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let requested_hook = Arc::clone(&requested);
    let fake = fake_runtime(BotSessionState::Idle);
    let harness = bots_harness(None, false);
    let service = service_with_options(fake, harness.bots, |options| {
        options.with_connection_requested(Arc::new(move |_bot, plugin, _name| {
            requested_hook.lock().unwrap().push(plugin);
            Box::pin(async { Ok(()) })
        }))
    });
    expect_error(
        service
            .request_connection(
                DEVICE_ID,
                BOT_ID,
                "connect-request-0001",
                &aiden_json::json!({ "pluginId": "not-a-real-app" }),
            )
            .await,
        ErrorCode::NotFound,
        404,
    );
    expect_error(
        service
            .request_connection(DEVICE_ID, BOT_ID, "connect-request-0002", &aiden_json::json!({ "pluginId": "Gmail!" }))
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert!(requested.lock().unwrap().is_empty());
    let receipt = service
        .request_connection(DEVICE_ID, BOT_ID, "connect-request-0003", &aiden_json::json!({ "pluginId": "gmail" }))
        .await
        .unwrap();
    assert_eq!(receipt, aiden_json::json!({ "pluginId": "gmail", "name": "Gmail", "status": "sent" }));
    assert_eq!(*requested.lock().unwrap(), vec!["gmail"]);
    service.close().await;
}

/// ts: a routine change with a stale If-Match is a revision conflict that changes nothing
#[tokio::test]
async fn a_routine_change_with_a_stale_if_match_is_a_revision_conflict_that_changes_nothing() {
    struct FakeRoutines {
        routines: Mutex<Vec<RoutineData>>,
        writes: Arc<Mutex<Vec<String>>>,
    }
    impl RoutinesPort for FakeRoutines {
        fn list(&self, _bot_id: String) -> BoxFut<'static, HostResult<Vec<RoutineData>>> {
            let routines = self.routines.lock().unwrap().clone();
            Box::pin(async move { Ok(routines) })
        }
        fn create(&self, _input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
            Box::pin(async { Err(HostError::msg("unused")) })
        }
        fn update(&self, input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
            let writes = Arc::clone(&self.writes);
            let routines = self.routines.lock().unwrap().clone();
            Box::pin(async move {
                writes.lock().unwrap().push(format!("update:{}", input.expected_updated_at.unwrap_or(0)));
                let mut routine = routines.into_iter().next().unwrap();
                routine.enabled = input.enabled.unwrap_or(routine.enabled);
                routine.updated_at = 6_000;
                Ok(routine)
            })
        }
        fn delete(&self, _input: RoutinePatch) -> BoxFut<'static, HostResult<()>> {
            self.writes.lock().unwrap().push("delete".to_owned());
            Box::pin(async { Ok(()) })
        }
    }
    let writes = Arc::new(Mutex::new(Vec::new()));
    let routines = Arc::new(FakeRoutines {
        routines: Mutex::new(vec![RoutineData {
            id: "routine_1".to_owned(),
            bot_id: BOT_ID.to_owned(),
            name: "Brief".to_owned(),
            prompt: "Brief me".to_owned(),
            schedule: a_remote_sjson!({ "kind": "daily", "time": "08:00" }),
            timezone: "UTC".to_owned(),
            label: "Every day at 8:00 AM".to_owned(),
            enabled: true,
            next_run_at: None,
            last_run_at: None,
            last_result: None,
            last_error: None,
            updated_at: 5_000,
        }]),
        writes: Arc::clone(&writes),
    });
    let fake = fake_runtime(BotSessionState::Idle);
    let harness = bots_harness(None, false);
    let service = service_with_options(fake, harness.bots, |options| options.with_routines(routines));
    let current = service.list_routines(BOT_ID).await.unwrap();
    let current_revision = current
        .get("routines")
        .and_then(Value::as_array)
        .and_then(|r| r.first())
        .and_then(|r| r.get("revision"))
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let error = service
        .update_routine(BOT_ID, "routine_1", "routine_revision_4000", &aiden_json::json!({ "enabled": false }))
        .await
        .unwrap_err();
    let service_error = error.as_service_error();
    assert_eq!(service_error.code, ErrorCode::RevisionConflict);
    assert_eq!(service_error.status, 409);
    assert_eq!(
        service_error.details.as_ref().and_then(|d| d.get("currentRevision")).and_then(Value::as_str),
        Some(current_revision.as_str()),
    );
    expect_error(
        service.delete_routine(BOT_ID, "routine_1", "routine_revision_4000").await.map(|()| Value::Null),
        ErrorCode::RevisionConflict,
        409,
    );
    assert!(writes.lock().unwrap().is_empty());
    let updated = service
        .update_routine(BOT_ID, "routine_1", &current_revision, &aiden_json::json!({ "enabled": false }))
        .await
        .unwrap();
    assert_eq!(updated.get("enabled").and_then(Value::as_bool), Some(false));
    assert_ne!(updated.get("revision").and_then(Value::as_str), Some(current_revision.as_str()));
    assert_eq!(*writes.lock().unwrap(), vec!["update:5000"]);
    service.close().await;
}

/// ts: a paused Bot's list row and summary decode with the shipped parsers and read unavailable
#[tokio::test]
async fn a_paused_bots_list_row_and_summary_decode_with_the_shipped_parsers_and_read_unavailable() {
    let paused_state = project_bot_session_state(
        &BotSessionState::Paused { since: 1, by: "phone".to_owned(), interrupted: Some("sub_1".to_owned()) },
        LEGACY_AUDIENCE,
    );
    let paused_state = paused_state.get("state").and_then(Value::as_str).unwrap().to_owned();
    let state_for_read = paused_state.clone();
    let harness = bots_harness_with(
        vec![bot()],
        false,
        Arc::new(move |ids| {
            let state = state_for_read.clone();
            Box::pin(async move { Ok(ids.into_iter().map(|id| (id, state.clone())).collect()) })
        }),
        Arc::new(|_| 0),
        None,
        None,
    );
    use aiden_remote_server::bots::RemoteBotsHost;
    let list = harness.service.list().await.unwrap();
    let parsed = aiden_remote_proto::bot::parse_bot_list(&list).unwrap();
    let session_states: Vec<String> = parsed
        .get("bots")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|b| b.get("sessionState").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(session_states, vec!["unavailable"]);
    let summary = harness.service.summary_of(BOT_ID).await.unwrap();
    let parsed_summary = aiden_remote_proto::bot::parse_bot_summary(&summary).unwrap();
    assert_eq!(parsed_summary.get("sessionState").and_then(Value::as_str), Some("unavailable"));
}

/// ts: a paused state is unavailable on the wire, whatever turn waits underneath
#[tokio::test]
async fn a_paused_state_is_unavailable_on_the_wire_whatever_turn_waits_underneath() {
    assert_eq!(
        project_bot_session_state(
            &BotSessionState::Paused { since: 1, by: "phone".to_owned(), interrupted: Some("sub_1".to_owned()) },
            LEGACY_AUDIENCE,
        ),
        aiden_json::json!({ "state": "unavailable", "interrupted": false }),
    );
    assert_eq!(
        project_bot_session_state(
            &BotSessionState::Paused { since: 1, by: "mac".to_owned(), interrupted: None },
            LEGACY_AUDIENCE,
        ),
        aiden_json::json!({ "state": "unavailable", "interrupted": false }),
    );
}

fn card_entries() -> Vec<SjValue> {
    vec![
        user(1, "Plan my meals, please."),
        assistant(2, "Done. I'll remember you're vegetarian."),
        memory_review(20),
        proposal_entry(
            21,
            "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11",
            "Daily check-in",
            "Check in briefly…",
            "Every day at 9:00 AM",
        ),
        proposal_entry(
            22,
            "0b6b7a52-6d0a-4a59-8a1e-2a8b0c4f7e22",
            "Weekly meal plan",
            "Plan this week's meals.",
            "Every Sunday at 9:00 AM",
        ),
        proposal_status_entry(23, "0b6b7a52-6d0a-4a59-8a1e-2a8b0c4f7e22", "accepted", Some("task_fixture_routine_02")),
    ]
}

fn strip_created_at(entries: &[SjValue]) -> Vec<SjValue> {
    entries
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            if let Some(obj) = entry.as_object_mut() {
                obj.remove("createdAt");
            }
            entry
        })
        .collect()
}

/// ts: only a device holding bot:cards sees memory and routine proposal cards, as the shared fixture shows them
#[tokio::test]
async fn only_a_device_holding_botcards_sees_memory_and_routine_proposal_cards_as_the_shared_fixture_shows_them() {
    let fixture = contract_fixture();
    let driven = TestConversation::new(card_entries(), HashMap::new());
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let service = session_service(runtime);
    let cards = service.session(BOT_ID, AudienceOptions { cards: true, ..AudienceOptions::default() }).await.unwrap();
    let shown: Vec<SjValue> = strip_created_at(
        &cards
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter(|entry| {
                matches!(entry.get("type").and_then(Value::as_str), Some("memory_update" | "routine_proposal"))
            })
            .map(sj)
            .collect::<Vec<_>>(),
    );
    let fixture_entries: Vec<SjValue> = strip_created_at(fixture["botSessionCards"]["entries"].as_array().unwrap());
    assert_eq!(shown, fixture_entries);

    let legacy = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    let types: Vec<&str> = legacy
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|entry| entry.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(types, vec!["message", "message"]);
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&legacy).unwrap(), legacy);
    service.close().await;
}

/// ts: revision 71: only a bot:cards device that also holds bot:memory-text reads what an in-turn save wrote
#[tokio::test]
async fn revision_71_only_a_botcards_device_that_also_holds_botmemorytext_reads_what_an_inturn_save_wrote() {
    let saved = "Prefers the weekly digest on Monday mornings.";
    let driven = TestConversation::new(
        vec![
            user(1, "Send me the digest on Mondays."),
            assistant_with(
                2,
                "",
                "toolUse",
                Some(sjson!([{
                    "type": "toolCall",
                    "id": "call_memory_1",
                    "name": "bot_memory",
                    "arguments": { "operations": [{ "action": "add", "target": "user", "content": saved }] },
                }])),
                None,
            ),
            sjson!({
                "id": 3,
                "kind": "pi.tool-result",
                "model": [{
                    "role": "toolResult",
                    "toolCallId": "call_memory_1",
                    "toolName": "bot_memory",
                    "isError": false,
                    "content": [{ "type": "text", "text": "Saved." }],
                    "details": { "changed": 1, "targets": ["user"] },
                    "timestamp": 1_700_000_002_000u64,
                }],
            }),
            assistant(4, "Noted."),
        ],
        HashMap::new(),
    );
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let service = session_service(runtime);
    let memory_of = |session: Value| -> Vec<Option<String>> {
        session
            .get("entries")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("memory_update"))
            .map(|entry| entry.get("text").and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    let holder = service
        .session(BOT_ID, AudienceOptions { cards: true, memory_text: true, ..AudienceOptions::default() })
        .await
        .unwrap();
    assert_eq!(memory_of(holder.clone()), vec![Some(saved.to_owned())]);
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&holder).unwrap(), holder);

    let cards_only =
        service.session(BOT_ID, AudienceOptions { cards: true, ..AudienceOptions::default() }).await.unwrap();
    let entries = memory_of(cards_only);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], None, "a revision-27 card decoder never sees the text");
    assert_eq!(
        memory_of(
            service.session(BOT_ID, AudienceOptions { memory_text: true, ..AudienceOptions::default() }).await.unwrap()
        ),
        Vec::<Option<String>>::new()
    );
    service.close().await;
}

/// ts: revision 71: a live memory line carries its text only to bot:memory-text streams, at the same seq
#[tokio::test]
async fn revision_71_a_live_memory_line_carries_its_text_only_to_botmemorytext_streams_at_the_same_seq() {
    let saved = "Prefers the weekly digest on Monday mornings.";
    let ask = user(1, "Send me the digest on Mondays.");
    let driven = TestConversation::new(vec![ask.clone()], HashMap::new());
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let service = session_service(runtime);
    let mut holder = open_audience_stream(
        &service,
        AudienceOptions { cards: true, memory_text: true, ..AudienceOptions::default() },
        BOT_ID,
    )
    .await;
    let mut cards_only =
        open_audience_stream(&service, AudienceOptions { cards: true, ..AudienceOptions::default() }, BOT_ID).await;
    holder.until(|s| s.frames.len() >= 1, "the holder snapshot").await;
    cards_only.until(|s| s.frames.len() >= 1, "the cards-only snapshot").await;
    driven
        .emit(vec![
            ask,
            assistant_with(
                2,
                "",
                "toolUse",
                Some(sjson!([{
                    "type": "toolCall",
                    "id": "call_memory_live",
                    "name": "bot_memory",
                    "arguments": { "operations": [{ "action": "add", "target": "user", "content": saved }] },
                }])),
                None,
            ),
            sjson!({
                "id": 3,
                "kind": "pi.tool-result",
                "model": [{
                    "role": "toolResult",
                    "toolCallId": "call_memory_live",
                    "toolName": "bot_memory",
                    "isError": false,
                    "content": [{ "type": "text", "text": "Saved." }],
                    "details": { "changed": 1, "targets": ["user"] },
                    "timestamp": 1_700_000_002_000u64,
                }],
            }),
        ])
        .await;
    let memory_frame = |frames: &[Value]| -> Option<Value> {
        frames
            .iter()
            .find(|frame| {
                frame_type(frame) == "entry"
                    && frame
                        .get("payload")
                        .and_then(|p| p.get("entry"))
                        .and_then(|e| e.get("type"))
                        .and_then(Value::as_str)
                        == Some("memory_update")
            })
            .cloned()
    };
    holder.until(|s| memory_frame(&s.frames).is_some(), "the holder's memory line").await;
    cards_only.until(|s| memory_frame(&s.frames).is_some(), "the cards-only memory line").await;
    let shown = memory_frame(&holder.frames).unwrap();
    let bare = memory_frame(&cards_only.frames).unwrap();
    let shown_entry = shown.get("payload").and_then(|p| p.get("entry")).unwrap();
    let bare_entry = bare.get("payload").and_then(|p| p.get("entry")).unwrap();
    assert_eq!(shown_entry.get("text").and_then(Value::as_str), Some(saved));
    assert_eq!(bare_entry.get("text"), None, "a revision-27 card decoder never sees the text");
    assert_eq!(bare_entry.get("id"), shown_entry.get("id"));
    assert_eq!(frame_seq(&bare), frame_seq(&shown));
    holder.close().await;
    cards_only.close().await;
    service.close().await;
}

/// ts: phones see only the newest card of a revised suggestion, and a trigger card's label names what starts it
#[tokio::test]
async fn phones_see_only_the_newest_card_of_a_revised_suggestion_and_a_trigger_cards_label_names_what_starts_it() {
    let driven = TestConversation::new(
        vec![
            user(1, "Tell me when the report lands."),
            proposal_entry(
                2,
                "11111111-1111-4111-8111-111111111111",
                "Morning check-in",
                "Check in.",
                "Every day at 8:00 AM",
            ),
            sjson!({ "id": 3, "kind": "aiden.routine-proposal-status", "data": { "proposalId": "11111111-1111-4111-8111-111111111111", "status": "dismissed", "supersededBy": "22222222-2222-4222-8222-222222222222" } }),
            proposal_entry(
                4,
                "22222222-2222-4222-8222-222222222222",
                "Morning check-in",
                "Check in.",
                "Every day at 9:00 AM",
            ),
            sjson!({
                "id": 5,
                "kind": "aiden.routine-proposal",
                "data": { "proposalId": "33333333-3333-4333-8333-333333333333", "name": "Report landed", "prompt": "Summarize the report.", "trigger": { "kind": "webhook" }, "label": "When this routine's link is called" },
            }),
        ],
        HashMap::new(),
    );
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let service = session_service(runtime);
    let session = service.session(BOT_ID, AudienceOptions { cards: true, ..AudienceOptions::default() }).await.unwrap();
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&session).unwrap(), session);
    let cards: Vec<(String, String, String)> = session
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("routine_proposal"))
        .map(|e| {
            (
                e.get("proposalId").and_then(Value::as_str).unwrap_or("").to_owned(),
                e.get("label").and_then(Value::as_str).unwrap_or("").to_owned(),
                e.get("status").and_then(Value::as_str).unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        cards,
        vec![
            ("22222222-2222-4222-8222-222222222222".into(), "Every day at 9:00 AM · UTC".into(), "pending".into()),
            (
                "33333333-3333-4333-8333-333333333333".into(),
                "When this routine's link is called".into(),
                "pending".into()
            ),
        ],
    );
    service.close().await;
}

/// ts: a new card reaches bot:cards streams as an entry and other streams as a no-op at the same seq
#[tokio::test]
async fn a_new_card_reaches_botcards_streams_as_an_entry_and_other_streams_as_a_noop_at_the_same_seq() {
    let driven = TestConversation::new(vec![user(1, "Hi"), assistant(2, "Hello!")], HashMap::new());
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let service = session_service(runtime);
    let mut cards = open_card_stream(&service, true).await;
    let mut legacy = open_card_stream(&service, false).await;
    cards.until(|s| s.frames.len() >= 1, "the cards snapshot").await;
    legacy.until(|s| s.frames.len() >= 1, "the legacy snapshot").await;
    driven.emit(vec![user(1, "Hi"), assistant(2, "Hello!"), memory_review(3)]).await;
    driven.emit(vec![user(1, "Hi"), assistant(2, "Hello!"), memory_review(3), assistant(4, "Anything else?")]).await;
    cards.until(|s| s.frames.len() >= 3, "two frames after the snapshot").await;
    legacy.until(|s| s.frames.len() >= 3, "two frames after the snapshot").await;
    let card_types: Vec<&str> = cards.frames.iter().map(frame_type).collect();
    assert_eq!(card_types, vec!["snapshot", "entry", "entry"]);
    assert_eq!(
        cards.frames[1].get("payload").and_then(|p| p.get("entry")).and_then(|e| e.get("type")).and_then(Value::as_str),
        Some("memory_update"),
    );
    let legacy_types: Vec<&str> = legacy.frames.iter().map(frame_type).collect();
    assert_eq!(legacy_types, vec!["snapshot", "state", "entry"]);
    assert_eq!(
        legacy.frames[1].get("payload"),
        Some(&aiden_json::json!({ "state": "idle", "interrupted": false })),
        "the state it already had"
    );
    assert_eq!(
        legacy.frames[2]
            .get("payload")
            .and_then(|p| p.get("entry"))
            .and_then(|e| e.get("text"))
            .and_then(Value::as_str),
        Some("Anything else?"),
    );
    for stream in [&cards, &legacy] {
        assert!(gapless(&stream.frames), "gapless for every device");
    }
    cards.close().await;
    legacy.close().await;
    service.close().await;
}

fn memory_view(overrides: Option<(Option<i64>, &str)>) -> MemoryView {
    let (updated_at, revision) = overrides.unwrap_or((Some(1_787_151_600_000), "9f2c1a0b7d3e4f51"));
    let _ = revision;
    MemoryView {
        bot_id: BOT_ID.to_owned(),
        revision: "9f2c1a0b7d3e4f51".to_owned(),
        readable: true,
        memory: MemoryStoreView {
            entries: vec![MemoryEntry {
                id: "a1b2c3d4e5f60718".into(),
                text: "Weekly meal plan is vegetarian except Fridays.".into(),
            }],
            used_chars: 46,
            limit_chars: 2_200,
            over_budget: false,
        },
        user: MemoryStoreView {
            entries: vec![MemoryEntry { id: "0f1e2d3c4b5a6978".into(), text: "Prefers short answers.".into() }],
            used_chars: 22,
            limit_chars: 1_375,
            over_budget: false,
        },
        updated_at,
    }
}

struct FakeMemory {
    view: MemoryView,
    edits: Arc<Mutex<Vec<(String, MemoryEdit)>>>,
    edit: Arc<dyn Fn(MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> + Send + Sync>,
}

impl MemoryPort for FakeMemory {
    fn view(&self, _bot_id: String) -> BoxFut<'static, HostResult<MemoryView>> {
        let view = self.view.clone();
        Box::pin(async move { Ok(view) })
    }
    fn edit(&self, bot_id: String, edit: MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> {
        self.edits.lock().unwrap().push((bot_id, edit.clone()));
        (self.edit)(edit)
    }
}

fn memory_session(
    edit: Arc<dyn Fn(MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> + Send + Sync>,
) -> (AidenRemoteBotSessionService, Arc<Mutex<Vec<(String, MemoryEdit)>>>) {
    let edits = Arc::new(Mutex::new(Vec::new()));
    let fake = fake_runtime(BotSessionState::Idle);
    let harness = bots_harness(None, false);
    let memory = Arc::new(FakeMemory { view: memory_view(None), edits: Arc::clone(&edits), edit });
    let service = service_with_options(fake, harness.bots, |options| options.with_memory(memory));
    (service, edits)
}

/// ts: phones read memory in the shared fixture's shape
#[tokio::test]
async fn phones_read_memory_in_the_shared_fixtures_shape() {
    let fixture = contract_fixture();
    let fail_edit: Arc<dyn Fn(MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> + Send + Sync> =
        Arc::new(|_| Box::pin(async { panic!("no edit") }));
    let (service, _) = memory_session(fail_edit);
    let memory = service.memory(BOT_ID).await.unwrap();
    assert_eq!(memory.get("updatedAt").and_then(Value::as_str), Some("2026-08-19T15:00:00.000Z"));
    assert_eq!(sj(memory.get("memory").unwrap()), fixture["botMemory"]["memory"]);
    let fresh = project_aiden_remote_bot_memory(&memory_view(Some((None, "")))).unwrap();
    assert_eq!(fresh.get("updatedAt"), Some(&Value::Null));
    let mut from_fixture = memory_view(Some((
        Some(
            aiden_remote_proto::time::parse_rfc3339(fixture["botMemory"]["updatedAt"].as_str().unwrap(), "updatedAt")
                .unwrap(),
        ),
        "",
    )));
    from_fixture.bot_id = fixture["botMemory"]["botId"].as_str().unwrap().to_owned();
    from_fixture.revision = fixture["botMemory"]["revision"].as_str().unwrap().to_owned();
    from_fixture.memory.entries = fixture["botMemory"]["memory"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| MemoryEntry { id: e["id"].as_str().unwrap().into(), text: e["text"].as_str().unwrap().into() })
        .collect();
    from_fixture.user.entries = fixture["botMemory"]["user"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| MemoryEntry { id: e["id"].as_str().unwrap().into(), text: e["text"].as_str().unwrap().into() })
        .collect();
    from_fixture.user.used_chars = 58;
    assert_eq!(project_aiden_remote_bot_memory(&from_fixture).unwrap(), aj(&fixture["botMemory"]));
    expect_error(service.memory("bot_missing").await, ErrorCode::NotFound, 404);
    service.close().await;
}

/// ts: every memory view the store can load is one phones accept
#[tokio::test]
async fn every_memory_view_the_store_can_load_is_one_phones_accept() {
    use aiden_bots::memory::files::{bot_memory_directory, bot_memory_file};
    use aiden_bots::memory::store::{BotMemoryApplyOptions, BotMemoryOperation};
    use aiden_bots::memory::store::{BotMemoryStore, FileBotMemoryStore, memory_view as store_memory_view};
    use aiden_bots::memory::types::{BotMemoryEdit, BotMemoryTarget};
    let root = tempfile::tempdir().unwrap();
    let profile = root.path();
    std::fs::create_dir_all(bot_memory_directory(profile, BOT_ID).unwrap().parent().unwrap()).unwrap();
    std::fs::create_dir_all(bot_memory_directory(profile, BOT_ID).unwrap()).unwrap();
    let store = FileBotMemoryStore::new(profile);
    let facts: Vec<String> = (1..=65).map(|index| format!("Likes tea {index}.")).collect();
    assert!(facts.join("\n§\n").chars().count() < 2_750);
    for fact in &facts {
        let _ = store.apply(
            BOT_ID,
            BotMemoryTarget::User,
            &[BotMemoryOperation::Add { content: fact.clone() }],
            &BotMemoryApplyOptions::new(),
        );
    }
    let loaded = store.load(BOT_ID).unwrap();
    let saved = MemoryView::from(&store_memory_view(&loaded));
    assert_eq!(saved.user.entries.len(), 64, "the 65th save is refused");
    assert_eq!(
        project_aiden_remote_bot_memory(&saved)
            .unwrap()
            .get("user")
            .and_then(|u| u.get("entries"))
            .and_then(Value::as_array)
            .unwrap()
            .len(),
        64
    );

    std::fs::write(
        bot_memory_file(profile, BOT_ID, BotMemoryTarget::User).unwrap(),
        (1..=90).map(|index| format!("Planted {index}.")).collect::<Vec<_>>().join("\n§\n"),
    )
    .unwrap();
    let planted = MemoryView::from(&store_memory_view(&store.load(BOT_ID).unwrap()));
    let planted_projected = project_aiden_remote_bot_memory(&planted).unwrap();
    let planted_entries =
        planted_projected.get("user").and_then(|u| u.get("entries")).and_then(Value::as_array).unwrap();
    assert_eq!(planted_entries.len(), 64);
    assert_eq!(planted_entries[0].get("text").and_then(Value::as_str), Some("Planted 1."));
    let erased = store
        .edit(
            BOT_ID,
            &BotMemoryEdit::Remove { target: BotMemoryTarget::User, entry_id: planted.user.entries[0].id.clone() },
        )
        .unwrap();
    assert!(erased.ok);
    let after = MemoryView::from(&store_memory_view(&store.load(BOT_ID).unwrap()));
    let after_projected = project_aiden_remote_bot_memory(&after).unwrap();
    assert_eq!(
        after_projected
            .get("user")
            .and_then(|u| u.get("entries"))
            .and_then(Value::as_array)
            .and_then(|entries| entries.first())
            .and_then(|e| e.get("text"))
            .and_then(Value::as_str),
        Some("Planted 2."),
    );
}

/// ts: a memory edit is idempotent per request key and its failures carry the documented codes
#[tokio::test]
async fn a_memory_edit_is_idempotent_per_request_key_and_its_failures_carry_the_documented_codes() {
    let fixture = contract_fixture();
    let results: Arc<Mutex<std::collections::VecDeque<HostResult<MemoryEditResult>>>> =
        Arc::new(Mutex::new(std::collections::VecDeque::from([
            Ok(MemoryEditResult {
                ok: true,
                code: None,
                message: None,
                view: MemoryView { revision: "7a7a7a7a7a7a7a7a".into(), ..memory_view(None) },
            }),
            Ok(MemoryEditResult {
                ok: false,
                code: Some("entry_not_found".into()),
                message: Some("Not found.".into()),
                view: memory_view(None),
            }),
            Ok(MemoryEditResult {
                ok: false,
                code: Some("over_budget".into()),
                message: Some("Too long for About you.".into()),
                view: memory_view(None),
            }),
            Ok(MemoryEditResult {
                ok: false,
                code: Some("blocked".into()),
                message: Some("Blocked.".into()),
                view: memory_view(None),
            }),
            Ok(MemoryEditResult {
                ok: false,
                code: Some("invalid".into()),
                message: Some("Write 1 to 500 characters.".into()),
                view: memory_view(None),
            }),
        ])));
    let results_hook = Arc::clone(&results);
    let edit: Arc<dyn Fn(MemoryEdit) -> BoxFut<'static, HostResult<MemoryEditResult>> + Send + Sync> =
        Arc::new(move |_edit| {
            let result = results_hook.lock().unwrap().pop_front().expect("queued edit result");
            Box::pin(async move { result })
        });
    let (service, edits) = memory_session(edit);
    let request = aj(&fixture["botMemoryEdit"]["request"]);
    let applied = service.edit_memory(DEVICE_ID, BOT_ID, "memory-edit-key-0001", &request).await.unwrap();
    let replay = service.edit_memory(DEVICE_ID, BOT_ID, "memory-edit-key-0001", &request).await.unwrap();
    assert_eq!(applied.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(applied.get("view").and_then(|v| v.get("revision")).and_then(Value::as_str), Some("7a7a7a7a7a7a7a7a"));
    assert_eq!(replay, applied);
    assert_eq!(edits.lock().unwrap().len(), 1, "a replay never edits twice");

    let documented = fixture["botMemoryEdit"]["errors"].as_array().unwrap();
    let expectations: Vec<(u16, ErrorCode)> = vec![
        (documented[0]["status"].as_u64().unwrap() as u16, ErrorCode::MemoryEntryNotFound),
        (documented[1]["status"].as_u64().unwrap() as u16, ErrorCode::MemoryOverBudget),
        (documented[2]["status"].as_u64().unwrap() as u16, ErrorCode::MemoryBlocked),
        (422, ErrorCode::InvalidRequest),
    ];
    for (index, (status, code)) in expectations.iter().enumerate() {
        expect_error(
            service.edit_memory(DEVICE_ID, BOT_ID, &format!("memory-edit-key-01{index}0"), &request).await,
            *code,
            *status,
        );
    }
    for body in [
        aiden_json::json!({ "edit": { "kind": "replace", "target": "user", "entryId": "bad", "text": "x" } }),
        aiden_json::json!({ "edit": { "kind": "rewrite" } }),
        aiden_json::json!({}),
    ] {
        expect_error(
            service.edit_memory(DEVICE_ID, BOT_ID, "memory-edit-key-0900", &body).await,
            ErrorCode::InvalidRequest,
            400,
        );
    }
    service.close().await;
}

/// ts: answering a proposal from a phone is idempotent and an unknown proposal is not found
#[tokio::test]
async fn answering_a_proposal_from_a_phone_is_idempotent_and_an_unknown_proposal_is_not_found() {
    struct FakeRoutines {
        routines: Arc<Mutex<Vec<RoutineData>>>,
    }
    impl RoutinesPort for FakeRoutines {
        fn list(&self, _bot_id: String) -> BoxFut<'static, HostResult<Vec<RoutineData>>> {
            let routines = self.routines.lock().unwrap().clone();
            Box::pin(async move { Ok(routines) })
        }
        fn create(&self, _input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
            Box::pin(async { panic!("phones never create through this path") })
        }
        fn update(&self, _input: RoutinePatch) -> BoxFut<'static, HostResult<RoutineData>> {
            Box::pin(async { panic!("no update") })
        }
        fn delete(&self, _input: RoutinePatch) -> BoxFut<'static, HostResult<()>> {
            Box::pin(async { panic!("no delete") })
        }
    }
    struct FakeProposals {
        answers: Arc<Mutex<Vec<ProposalRespondInput>>>,
    }
    impl ProposalsPort for FakeProposals {
        fn respond(
            &self,
            input: ProposalRespondInput,
        ) -> BoxFut<'static, Result<ProposalRespondResult, ProposalsError>> {
            self.answers.lock().unwrap().push(input.clone());
            Box::pin(async move {
                if input.proposal_id != "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11" {
                    return Err(ProposalsError::code("routine_proposal_not_found", "gone"));
                }
                Ok(ProposalRespondResult {
                    status: "accepted".into(),
                    routine_id: Some("task_fixture_routine_03".into()),
                })
            })
        }
    }
    struct FakeNotifications;
    impl RoutineNotificationsPort for FakeNotifications {
        fn list(&self, _since: Option<i64>, _options: NotificationOptions) -> BoxFut<'static, HostResult<Value>> {
            Box::pin(async { Ok(aiden_json::json!({ "notifications": [], "now": "1970-01-01T00:00:00.000Z" })) })
        }
    }
    let fixture = contract_fixture();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let routines = Arc::new(Mutex::new(Vec::<RoutineData>::new()));
    let fake = fake_runtime(BotSessionState::Idle);
    let harness = bots_harness(None, false);
    let service = service_with_options(fake, harness.bots, |options| {
        options
            .with_routines(Arc::new(FakeRoutines { routines: Arc::clone(&routines) }))
            .with_proposals(Arc::new(FakeProposals { answers: Arc::clone(&answers) }))
            .with_routine_notifications(Arc::new(FakeNotifications))
            .with_default_timezone(Arc::new(|| "UTC".to_owned()))
            .with_now(Arc::new(|| 1_787_151_600_000))
    });
    let proposal_id = "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11";
    let request = aj(&fixture["botRoutineProposalRespond"]["request"]);
    let first =
        service.respond_routine_proposal(DEVICE_ID, BOT_ID, proposal_id, "proposal-key-00001", &request).await.unwrap();
    let replay =
        service.respond_routine_proposal(DEVICE_ID, BOT_ID, proposal_id, "proposal-key-00001", &request).await.unwrap();
    assert_eq!(first, aj(&fixture["botRoutineProposalRespond"]["response"]));
    assert_eq!(replay, first);
    assert_eq!(answers.lock().unwrap().len(), 1);
    let answered = answers.lock().unwrap()[0].clone();
    assert_eq!(answered.bot_id, BOT_ID);
    assert_eq!(answered.proposal_id, proposal_id);
    assert_eq!(answered.decision, "accept");
    expect_error(
        service
            .respond_routine_proposal(
                DEVICE_ID,
                BOT_ID,
                "0b6b7a52-6d0a-4a59-8a1e-2a8b0c4f7e22",
                "proposal-key-00002",
                &aiden_json::json!({ "decision": "dismiss" }),
            )
            .await,
        ErrorCode::RoutineProposalNotFound,
        404,
    );
    for (id, body) in [
        ("not-a-uuid", aiden_json::json!({ "decision": "accept" })),
        (proposal_id, aiden_json::json!({ "decision": "later" })),
    ] {
        expect_error(
            service.respond_routine_proposal(DEVICE_ID, BOT_ID, id, "proposal-key-00003", &body).await,
            ErrorCode::InvalidRequest,
            400,
        );
    }
    assert_eq!(service.routine_suggestions(BOT_ID).await.unwrap(), aj(&fixture["botRoutineSuggestions"]));
    routines.lock().unwrap().push(RoutineData {
        id: "routine_1".into(),
        bot_id: BOT_ID.into(),
        name: "".into(),
        prompt: "".into(),
        schedule: SjValue::Null,
        timezone: "UTC".into(),
        label: "".into(),
        enabled: true,
        next_run_at: None,
        last_run_at: None,
        last_result: None,
        last_error: None,
        updated_at: 1,
    });
    assert_eq!(service.routine_suggestions(BOT_ID).await.unwrap(), aiden_json::json!({ "suggestions": [] }));
    service.close().await;
}

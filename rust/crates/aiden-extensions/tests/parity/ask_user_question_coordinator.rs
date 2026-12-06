//! port-of: main/services/ask-user-question-coordinator.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_composer_core::ask_user_question::{
    ASK_USER_QUESTION_VERSION, AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionOption, AskUserQuestionPrompt,
    AskUserQuestionResponse, parse_iso_instant,
};
use aiden_core::Clock;
use aiden_extensions::ask_user_question::{
    AskUserQuestionCoordinator, AskUserQuestionRespondOutcome, AskUserQuestionSettledBy, QuestionRequestDescriptor,
};
use aiden_json::json;

struct MutableClock(Mutex<i64>);

impl MutableClock {
    fn new(ms: i64) -> Self {
        Self(Mutex::new(ms))
    }
    fn set(&self, ms: i64) {
        *self.0.lock().unwrap() = ms;
    }
}

impl Clock for MutableClock {
    fn now_ms(&self) -> i64 {
        *self.0.lock().unwrap()
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis((*self.0.lock().unwrap()).max(0) as u64)
    }
}

fn sample_questions() -> Vec<AskUserQuestion> {
    vec![AskUserQuestion {
        question: "Which approach?".to_owned(),
        header: "Approach".to_owned(),
        multi_select: false,
        options: vec![
            AskUserQuestionOption { label: "Direct".to_owned(), description: "Implement it now.".to_owned() },
            AskUserQuestionOption { label: "Guided".to_owned(), description: "Explain each step.".to_owned() },
        ],
    }]
}

fn option_answer_json(prompt_id: &str, answer: &str) -> aiden_json::Value {
    json!({
        "version": ASK_USER_QUESTION_VERSION,
        "promptId": prompt_id,
        "cancelled": false,
        "answers": [{ "questionIndex": 0, "kind": "option", "answer": answer }]
    })
}

/// ts: questionnaire responses are one-shot and renderer-document bound
#[tokio::test]
async fn questionnaire_responses_are_one_shot_and_renderer_document_bound() {
    let published: Arc<Mutex<Option<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            *pub_cb.lock().unwrap() = Some(p.clone());
            Ok(())
        }),
        None,
        None,
    );
    let pending = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-one".to_owned(),
            tool_call_id: "provider-call".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    assert_eq!(coordinator.pending_count(), 1);
    let prompt = published.lock().unwrap().clone().unwrap();
    let answer = option_answer_json(&prompt.prompt_id, "Direct");
    assert!(!coordinator.respond(&prompt.prompt_id, &answer, "document-two"));
    assert!(coordinator.respond(&prompt.prompt_id, &answer, "document-one"));
    assert_eq!(
        pending.await,
        AskUserQuestionResponse {
            prompt_id: prompt.prompt_id.clone(),
            cancelled: false,
            answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Direct".to_owned() }],
            timed_out: false,
        }
    );
    assert!(!coordinator.respond(&prompt.prompt_id, &answer, "document-one"));
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: abort and renderer detach settle pending prompts as cancelled
#[tokio::test]
async fn abort_and_renderer_detach_settle_pending_prompts_as_cancelled() {
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let pub_cb = prompts.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            pub_cb.lock().unwrap().push(p.prompt_id.clone());
            Ok(())
        }),
        None,
        None,
    );
    let signal = CancelSignal::new();
    let aborted = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-abort".to_owned(),
            tool_call_id: "call-abort".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        Some(signal.clone()),
    );
    signal.cancel();
    assert!(aborted.await.cancelled);

    let detached = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-detach".to_owned(),
            tool_call_id: "call-detach".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    coordinator.detach_stream("s-detach");
    assert!(detached.await.cancelled);
    assert_eq!(prompts.lock().unwrap().len(), 2);
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: a question asked after a detach reports itself unpublished; aborted or released ones do not
#[tokio::test]
async fn a_question_asked_after_a_detach_reports_itself_unpublished_aborted_or_released_ones_do_not() {
    let published: Arc<Mutex<Vec<String>>> = Arc::default();
    let short_circuited: Arc<Mutex<Vec<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let sc_cb = short_circuited.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            pub_cb.lock().unwrap().push(p.prompt_id.clone());
            Ok(())
        }),
        None,
        Some(Arc::new(move |p| sc_cb.lock().unwrap().push(p.clone()))),
    );
    coordinator.detach_stream("s-left");
    let response = coordinator
        .request(
            QuestionRequestDescriptor {
                stream_id: "s-left".to_owned(),
                tool_call_id: "call-late".to_owned(),
                questions: sample_questions(),
                timeout_ms: None,
            },
            "document-one",
            None,
        )
        .await;
    assert!(response.cancelled);
    {
        let sc = short_circuited.lock().unwrap();
        assert_eq!(sc.len(), 1);
        assert_eq!(sc[0].stream_id, "s-left");
        assert_eq!(sc[0].prompt_id, response.prompt_id);
        assert_eq!(sc[0].questions[0].question, "Which approach?");
    }
    assert!(published.lock().unwrap().is_empty());

    let aborted = CancelSignal::new();
    aborted.cancel();
    let _ = coordinator
        .request(
            QuestionRequestDescriptor {
                stream_id: "s-left".to_owned(),
                tool_call_id: "call-aborted".to_owned(),
                questions: sample_questions(),
                timeout_ms: None,
            },
            "document-one",
            Some(aborted),
        )
        .await;
    assert_eq!(short_circuited.lock().unwrap().len(), 1);

    coordinator.release_stream("s-left");
    let live = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-left".to_owned(),
            tool_call_id: "call-live".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    assert_eq!(published.lock().unwrap().len(), 1);
    coordinator.cancel_stream("s-left");
    let _ = live.await;
    assert_eq!(short_circuited.lock().unwrap().len(), 1);
}

/// ts: published prompts are withdrawn exactly once however they settle
#[tokio::test]
async fn published_prompts_are_withdrawn_exactly_once_however_they_settle() {
    let published: Arc<Mutex<Vec<String>>> = Arc::default();
    let withdrawn: Arc<Mutex<Vec<String>>> = Arc::default();
    let pub_cb = published.clone();
    let wd_cb = withdrawn.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            pub_cb.lock().unwrap().push(p.prompt_id.clone());
            Ok(())
        }),
        Some(Arc::new(move |id, _, _| wd_cb.lock().unwrap().push(id.to_owned()))),
        None,
    );
    let answered = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-answer".to_owned(),
            tool_call_id: "call-answer".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let first_id = published.lock().unwrap()[0].clone();
    coordinator.respond(&first_id, &option_answer_json(&first_id, "Direct"), "document-one");
    let _ = answered.await;

    let detached = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-gone".to_owned(),
            tool_call_id: "call-gone".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    coordinator.detach_stream("s-gone");
    coordinator.detach_stream("s-gone");
    let _ = detached.await;
    assert_eq!(*withdrawn.lock().unwrap(), *published.lock().unwrap());
}

/// ts: a prompt whose publication failed is never withdrawn
#[tokio::test]
async fn a_prompt_whose_publication_failed_is_never_withdrawn() {
    let withdrawn: Arc<Mutex<Vec<String>>> = Arc::default();
    let wd_cb = withdrawn.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(|_| Err("renderer gone".to_owned())),
        Some(Arc::new(move |id, _, _| wd_cb.lock().unwrap().push(id.to_owned()))),
        None,
    );
    let response = coordinator
        .request(
            QuestionRequestDescriptor {
                stream_id: "s-fail".to_owned(),
                tool_call_id: "call-fail".to_owned(),
                questions: sample_questions(),
                timeout_ms: None,
            },
            "document-one",
            None,
        )
        .await;
    assert!(response.cancelled);
    assert!(withdrawn.lock().unwrap().is_empty());
}

/// ts: an unanswered timed prompt tells the agent no answer arrived and reports late replies as expired
#[tokio::test]
async fn an_unanswered_timed_prompt_tells_the_agent_no_answer_arrived_and_reports_late_replies_as_expired() {
    let start_ms = parse_iso_instant("2026-09-27T10:00:00.000Z").unwrap() as i64;
    let clock = Arc::new(MutableClock::new(start_ms));
    let published: Arc<Mutex<Option<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::with_clock(
        Arc::new(move |p| {
            *pub_cb.lock().unwrap() = Some(p.clone());
            Ok(())
        }),
        None,
        None,
        clock.clone(),
    );
    let pending = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-timed".to_owned(),
            tool_call_id: "call-timed".to_owned(),
            questions: sample_questions(),
            timeout_ms: Some(90_000.0),
        },
        "document-one",
        None,
    );
    let prompt = published.lock().unwrap().clone().unwrap();
    assert_eq!(prompt.expires_at.as_deref(), Some("2026-09-27T10:01:30.000Z"));

    clock.set(start_ms + 89_999);
    coordinator.expire_due_prompts();
    assert_eq!(coordinator.pending_count(), 1);
    clock.set(start_ms + 90_000);
    coordinator.expire_due_prompts();
    let response = pending.await;
    assert!(response.timed_out);
    assert!(response.answers.is_empty());
    assert_eq!(coordinator.pending_count(), 0);

    let late = option_answer_json(&prompt.prompt_id, "Guided");
    assert_eq!(
        coordinator.respond_with_outcome(&prompt.prompt_id, &late, "document-one"),
        AskUserQuestionRespondOutcome::Expired
    );
    assert_eq!(
        coordinator.respond_with_outcome(&prompt.prompt_id, &late, "document-two"),
        AskUserQuestionRespondOutcome::Rejected
    );
}

/// ts: an answer that races past the deadline is settled as a timeout, never delivered
#[tokio::test]
async fn an_answer_that_races_past_the_deadline_is_settled_as_a_timeout_never_delivered() {
    let clock = Arc::new(MutableClock::new(1_000_000));
    let published: Arc<Mutex<Option<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::with_clock(
        Arc::new(move |p| {
            *pub_cb.lock().unwrap() = Some(p.clone());
            Ok(())
        }),
        None,
        None,
        clock.clone(),
    );
    let pending = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-race".to_owned(),
            tool_call_id: "call-race".to_owned(),
            questions: sample_questions(),
            timeout_ms: Some(30_000.0),
        },
        "document-one",
        None,
    );
    let prompt = published.lock().unwrap().clone().unwrap();
    clock.set(1_030_000);
    assert_eq!(
        coordinator.respond_with_outcome(
            &prompt.prompt_id,
            &option_answer_json(&prompt.prompt_id, "Direct"),
            "document-one"
        ),
        AskUserQuestionRespondOutcome::Expired
    );
    let response = pending.await;
    assert!(response.timed_out);
    assert!(response.answers.is_empty());
}

/// ts: prompts without a timeout wait for their owner and carry no deadline
#[tokio::test]
async fn prompts_without_a_timeout_wait_for_their_owner_and_carry_no_deadline() {
    let published: Arc<Mutex<Option<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            *pub_cb.lock().unwrap() = Some(p.clone());
            Ok(())
        }),
        None,
        None,
    );
    let pending = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-open".to_owned(),
            tool_call_id: "call-open".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let prompt = published.lock().unwrap().clone().unwrap();
    assert_eq!(prompt.expires_at, None);
    assert_eq!(
        coordinator.respond_with_outcome(
            &prompt.prompt_id,
            &option_answer_json(&prompt.prompt_id, "Direct"),
            "document-one"
        ),
        AskUserQuestionRespondOutcome::Answered
    );
    assert!(!pending.await.timed_out);
}

/// ts: a withdrawn prompt says whether its owner settled it or the host ended it
#[tokio::test]
async fn a_withdrawn_prompt_says_whether_its_owner_settled_it_or_the_host_ended_it() {
    let published: Arc<Mutex<Vec<AskUserQuestionPrompt>>> = Arc::default();
    let withdrawn: Arc<Mutex<Vec<(String, AskUserQuestionSettledBy)>>> = Arc::default();
    let pub_cb = published.clone();
    let wd_cb = withdrawn.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            pub_cb.lock().unwrap().push(p.clone());
            Ok(())
        }),
        Some(Arc::new(move |id, _, by| wd_cb.lock().unwrap().push((id.to_owned(), by)))),
        None,
    );
    let answered = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-owner".to_owned(),
            tool_call_id: "call-owner".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let closed = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-closed".to_owned(),
            tool_call_id: "call-closed".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let quit = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-quit".to_owned(),
            tool_call_id: "call-quit".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let list = published.lock().unwrap().clone();
    coordinator.respond(&list[0].prompt_id, &option_answer_json(&list[0].prompt_id, "Guided"), "document-one");
    coordinator.respond(
        &list[1].prompt_id,
        &json!({ "version": ASK_USER_QUESTION_VERSION, "promptId": list[1].prompt_id, "cancelled": true, "answers": [] }),
        "document-one",
    );
    coordinator.shutdown();
    let _ = tokio::join!(answered, closed, quit);
    assert_eq!(
        *withdrawn.lock().unwrap(),
        vec![
            (list[0].prompt_id.clone(), AskUserQuestionSettledBy::Owner),
            (list[1].prompt_id.clone(), AskUserQuestionSettledBy::Owner),
            (list[2].prompt_id.clone(), AskUserQuestionSettledBy::Host),
        ]
    );
}

/// ts: a prompt answered from inside its own publication is still withdrawn exactly once
#[tokio::test]
async fn a_prompt_answered_from_inside_its_own_publication_is_still_withdrawn_exactly_once() {
    let withdrawn: Arc<Mutex<Vec<(String, AskUserQuestionSettledBy)>>> = Arc::default();
    let coord_slot: Arc<Mutex<Option<AskUserQuestionCoordinator>>> = Arc::default();
    let slot_cb = coord_slot.clone();
    let wd_cb = withdrawn.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            let coord = slot_cb.lock().unwrap().clone().unwrap();
            coord.respond(&p.prompt_id, &option_answer_json(&p.prompt_id, "Direct"), "document-one");
            Ok(())
        }),
        Some(Arc::new(move |id, _, by| wd_cb.lock().unwrap().push((id.to_owned(), by)))),
        None,
    );
    *coord_slot.lock().unwrap() = Some(coordinator.clone());
    let response = coordinator
        .request(
            QuestionRequestDescriptor {
                stream_id: "s-sync".to_owned(),
                tool_call_id: "call-sync".to_owned(),
                questions: sample_questions(),
                timeout_ms: None,
            },
            "document-one",
            None,
        )
        .await;
    assert!(!response.cancelled);
    assert_eq!(*withdrawn.lock().unwrap(), vec![(response.prompt_id, AskUserQuestionSettledBy::Owner)]);
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: a publication that throws after settling its own prompt keeps the answer and still withdraws
#[tokio::test]
async fn a_publication_that_throws_after_settling_its_own_prompt_keeps_the_answer_and_still_withdraws() {
    let withdrawn: Arc<Mutex<Vec<String>>> = Arc::default();
    let coord_slot: Arc<Mutex<Option<AskUserQuestionCoordinator>>> = Arc::default();
    let slot_cb = coord_slot.clone();
    let wd_cb = withdrawn.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            let coord = slot_cb.lock().unwrap().clone().unwrap();
            coord.respond(&p.prompt_id, &option_answer_json(&p.prompt_id, "Direct"), "document-one");
            Err("channel lost after the answer".to_owned())
        }),
        Some(Arc::new(move |id, _, _| wd_cb.lock().unwrap().push(id.to_owned()))),
        None,
    );
    *coord_slot.lock().unwrap() = Some(coordinator.clone());
    let response = coordinator
        .request(
            QuestionRequestDescriptor {
                stream_id: "s-throw".to_owned(),
                tool_call_id: "call-throw".to_owned(),
                questions: sample_questions(),
                timeout_ms: None,
            },
            "document-one",
            None,
        )
        .await;
    assert!(!response.cancelled);
    assert_eq!(*withdrawn.lock().unwrap(), vec![response.prompt_id]);
}

/// ts: after shutdown a new question is cancelled without being shown
#[tokio::test]
async fn after_shutdown_a_new_question_is_cancelled_without_being_shown() {
    let published: Arc<Mutex<Vec<String>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            pub_cb.lock().unwrap().push(p.prompt_id.clone());
            Ok(())
        }),
        None,
        None,
    );
    coordinator.shutdown();
    let response = coordinator
        .request(
            QuestionRequestDescriptor {
                stream_id: "s-late".to_owned(),
                tool_call_id: "call-late".to_owned(),
                questions: sample_questions(),
                timeout_ms: None,
            },
            "document-one",
            None,
        )
        .await;
    assert!(response.cancelled);
    assert!(published.lock().unwrap().is_empty());
    assert_eq!(coordinator.pending_count(), 0);
}

/// ts: the first answer wins across the owner and a paired host
#[tokio::test]
async fn the_first_answer_wins_across_the_owner_and_a_paired_host() {
    let published: Arc<Mutex<Option<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            *pub_cb.lock().unwrap() = Some(p.clone());
            Ok(())
        }),
        None,
        None,
    );
    let pending = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-race".to_owned(),
            tool_call_id: "call-race".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let prompt = published.lock().unwrap().clone().unwrap();
    assert_eq!(
        coordinator.respond_as_host(&prompt.prompt_id, &option_answer_json(&prompt.prompt_id, "Guided")),
        AskUserQuestionRespondOutcome::Answered
    );
    assert!(!coordinator.respond(&prompt.prompt_id, &option_answer_json(&prompt.prompt_id, "Direct"), "document-one"));
    assert_eq!(
        coordinator.respond_as_host(&prompt.prompt_id, &option_answer_json(&prompt.prompt_id, "Direct")),
        AskUserQuestionRespondOutcome::Rejected
    );
    assert_eq!(
        pending.await.answers,
        vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Guided".to_owned() }]
    );
}

/// ts: an invalid answer leaves the question waiting for a valid one
#[tokio::test]
async fn an_invalid_answer_leaves_the_question_waiting_for_a_valid_one() {
    let published: Arc<Mutex<Option<AskUserQuestionPrompt>>> = Arc::default();
    let pub_cb = published.clone();
    let coordinator = AskUserQuestionCoordinator::new(
        Arc::new(move |p| {
            *pub_cb.lock().unwrap() = Some(p.clone());
            Ok(())
        }),
        None,
        None,
    );
    let pending = coordinator.request(
        QuestionRequestDescriptor {
            stream_id: "s-invalid".to_owned(),
            tool_call_id: "call-invalid".to_owned(),
            questions: sample_questions(),
            timeout_ms: None,
        },
        "document-one",
        None,
    );
    let prompt = published.lock().unwrap().clone().unwrap();
    assert_eq!(
        coordinator.respond_with_outcome(
            &prompt.prompt_id,
            &option_answer_json(&prompt.prompt_id, "Not an option"),
            "document-one"
        ),
        AskUserQuestionRespondOutcome::Rejected
    );
    assert_eq!(coordinator.pending_count(), 1);
    assert_eq!(
        coordinator.respond_with_outcome(
            &prompt.prompt_id,
            &option_answer_json(&prompt.prompt_id, "Direct"),
            "document-one"
        ),
        AskUserQuestionRespondOutcome::Answered
    );
    assert_eq!(
        pending.await.answers,
        vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Direct".to_owned() }]
    );
}

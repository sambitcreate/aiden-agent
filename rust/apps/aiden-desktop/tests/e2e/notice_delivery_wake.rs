//! Rust-only (TS `notice-delivery.test.ts` drives `NoticeDelivery` over fake deps; its 1:1 port is
//! aiden-chat-orchestration's): the desktop's delivery deps wake a chat as `notice-delivery-main.ts`
//! does. A waking notice in a chat with an active keep-going goal starts a goal round
//! (`startGoalRound` → `goalTurnHooks().noticeRound`), and `startTurn(chatId)` with no post runs a
//! follow-up turn on the saved chat, the saved notice as its input, without saving it again.

use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::notice_delivery::{AgentNoticeOutcome, AgentNoticePost, StartTurnResult};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_json::Value;
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};

const REVIEW_PROMPT: &str = "You are now checking whether the goal set in this chat is done";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn check_back_post(chat_id: &str, text: &str, wake: bool) -> AgentNoticePost {
    let notice =
        agent_notice(AgentNoticeSource::CheckBack, AgentNoticeTone::Info, "Checking back", "See the deploy", false)
            .expect("a notice");
    AgentNoticePost { chat_id: chat_id.to_owned(), notice: notice.to_value(), text: text.to_owned(), wake }
}

fn requests_with(app: &AppHarness, needle: &str) -> usize {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .filter(|r| aiden_json::to_string(&r.body).contains(needle))
        .count()
}

fn user_messages_with(app: &AppHarness, chat_id: &str, needle: &str) -> usize {
    let chat = app.state().services.chats.get(chat_id).ok().flatten().expect("the chat");
    chat.get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                .filter(|m| m.get("content").and_then(Value::as_str).is_some_and(|c| c.contains(needle)))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn a_waking_notice_in_a_chat_with_an_active_goal_starts_a_goal_round() {
    let mut app = launched();
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "Shipped."}"#, None)
        .expect("script reviewer");
    let first = app.provider.enqueue_streamed_reply("Ship the release").expect("script the goal's turn");
    app.send("/goal Ship the release");
    first.push(E2E_ASSISTANT_RESPONSE);
    // The review that follows this turn stays open, so the goal is still active for the notice.
    app.provider.hold_completions();
    first.finish(false);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("the goal's chat").to_owned();
    let before = app.state().goal_for(&chat_id).expect("an active goal");
    assert_eq!(before.status, aiden_chat_orchestration::goal::GoalStatus::Active);

    let text = "[Aiden follow-up: check-back]\n\nThe deploy notice for the goal round.";
    let outcome: Arc<Mutex<Option<AgentNoticeOutcome>>> = Arc::default();
    let sink = Arc::clone(&outcome);
    let post = check_back_post(&chat_id, text, true);
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::post(s, post, move |result| *sink.lock().expect("outcome") = Some(result));
    });
    app.wait_until("the notice is delivered", |_| outcome.lock().expect("outcome").is_some());
    let delivered = outcome.lock().expect("outcome").clone().expect("an outcome");
    let AgentNoticeOutcome::Woke { stream_id, .. } = &delivered else {
        panic!("a waking notice with an active goal wakes the chat: {delivered:?}")
    };
    assert!(stream_id.starts_with("goal-"), "a goal round answers it, not a follow-up turn: {stream_id}");
    app.wait_until("the round reads the notice", |a| requests_with(a, "The deploy notice for the goal round.") > 0);
    assert_eq!(user_messages_with(&app, &chat_id, "The deploy notice for the goal round."), 1, "saved once");
    let after = app.state().goal_for(&chat_id).expect("the goal");
    assert!(after.rounds > before.rounds, "a notice round counts as a round: {before:?} -> {after:?}");
    app.provider.release_completions();
}

#[test]
fn a_follow_up_turn_without_a_post_answers_the_saved_notice() {
    let mut app = launched();
    app.send("Watch the deploy");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    let text = "[Aiden follow-up: check-back]\n\nThe saved deploy notice.";

    // The notice is saved first (`append`), as `wakeSaved` finds it.
    let (reply, mut appended) = tokio::sync::oneshot::channel();
    let post = check_back_post(&chat_id, text, true);
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::apply(s, aiden_desktop::notice_delivery::NoticeOp::Append(post, reply));
    });
    assert!(matches!(appended.try_recv(), Ok(Ok(_))), "the notice is saved");
    let requests_before = requests_with(&app, "The saved deploy notice.");
    assert_eq!(requests_before, 0);

    let (reply, mut started) = tokio::sync::oneshot::channel();
    let chat = chat_id.clone();
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::apply(
            s,
            aiden_desktop::notice_delivery::NoticeOp::StartTurn(chat, None, reply),
        );
    });
    let result = started.try_recv().expect("answered at once").expect("no thrown error");
    let StartTurnResult::Started { stream_id, message_id } = &result else {
        panic!("a saved notice starts its follow-up turn: {result:?}")
    };
    assert!(stream_id.starts_with("followup-"), "{stream_id}");
    assert_eq!(message_id, &None, "nothing new is saved");
    app.wait_until("the turn reads the saved notice", |a| requests_with(a, "The saved deploy notice.") > 0);
    app.wait_until("the turn ends", |a| !a.state().turns.live.contains_key(&chat_id));
    assert_eq!(user_messages_with(&app, &chat_id, "The saved deploy notice."), 1, "the notice is not saved twice");

    // Busy while another turn holds the chat.
    app.provider.hold_completions();
    app.send("Another question");
    app.wait_until("the turn is live", |a| a.state().turns.live.contains_key(&chat_id));
    let (reply, mut busy) = tokio::sync::oneshot::channel();
    let chat = chat_id.clone();
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::apply(
            s,
            aiden_desktop::notice_delivery::NoticeOp::StartTurn(chat, None, reply),
        );
    });
    assert_eq!(busy.try_recv().expect("answered").expect("no error"), StartTurnResult::Busy);
    app.provider.release_completions();
    app.wait_until("the turn ends", |a| !a.state().turns.live.contains_key(&chat_id));
}

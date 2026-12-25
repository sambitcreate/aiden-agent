//! A question whose time ran out while its card was open (`chat-pane.tsx`): the agent goes on, the
//! card stays, and an answer given now is offered as a follow-up message.

use aiden_composer_core::ask_user_question::{
    AskUserQuestionPrompt, AskUserQuestionResponse, format_late_ask_user_question_follow_up,
    retain_expired_ask_user_question_for_late_answer,
};
use aiden_extensions::ask_user_question::AskUserQuestionRespondOutcome;
use aiden_feature_composer::{ExpiryState, QuestionState};

use crate::app::App;

/// What the open chat keeps of a question the agent stopped waiting for.
#[derive(Debug, Clone, Default)]
pub struct LateAnswers {
    /// The chat it belongs to; leaving that chat drops it.
    chat_id: String,
    /// The expired question, while its card is still open.
    expired: Option<AskUserQuestionPrompt>,
    /// The answer given after the deadline, as the message it would become.
    answer: Option<String>,
}

fn kept<'a>(app: &'a mut App, chat_id: &str) -> &'a mut LateAnswers {
    if app.turns.late.chat_id != chat_id {
        app.turns.late = LateAnswers { chat_id: chat_id.to_owned(), ..LateAnswers::default() };
    }
    &mut app.turns.late
}

fn withdraw(app: &mut App, chat_id: &str) -> Option<AskUserQuestionPrompt> {
    app.turns.question_since.remove(chat_id);
    app.turns.pending_questions.remove(chat_id)
}

/// The agent stopped waiting for `prompt_id`: it no longer needs the person, but an open card keeps
/// what they picked so far.
pub(super) fn expired(app: &mut App, prompt_id: &str) {
    let waiting = app.turns.pending_questions.iter().find(|(_, prompt)| prompt.prompt_id == prompt_id);
    let Some(chat_id) = waiting.map(|(chat_id, _)| chat_id.clone()) else { return };
    let prompt = withdraw(app, &chat_id);
    if app.open_chat_id() == Some(chat_id.as_str()) {
        kept(app, &chat_id).expired = prompt;
    }
    app.sync();
}

/// The turn that asked is over, so its card goes with it, unless its time had already run out.
pub(super) fn turn_ended(app: &mut App, chat_id: &str) {
    let prompt = withdraw(app, chat_id);
    if app.open_chat_id() != Some(chat_id) {
        return;
    }
    let now = app.now() as f64;
    match retain_expired_ask_user_question_for_late_answer(prompt.as_ref(), now).cloned() {
        Some(prompt) => kept(app, chat_id).expired = Some(prompt),
        None => app.composer.question = QuestionState::default(),
    }
}

/// The expired question the open chat still shows, and the notice above the composer. A question
/// the agent is waiting for comes first; the offer to send a late answer waits behind it.
pub(crate) fn shown(app: &mut App, chat_id: &str) -> (Option<AskUserQuestionPrompt>, Option<ExpiryState>) {
    if app.open_chat_id() != Some(app.turns.late.chat_id.as_str()) || app.turns.late.chat_id != chat_id {
        app.turns.late = LateAnswers::default();
        return (None, None);
    }
    if let Some(waiting) = app.turns.pending_questions.get(chat_id) {
        let stale = app.turns.late.expired.as_ref().is_some_and(|prompt| prompt.prompt_id != waiting.prompt_id);
        if stale {
            app.turns.late.expired = None;
        }
        return (None, None);
    }
    // A new turn starts with a clean composer (`resetLiveTurnCore`).
    if let (Some(prompt), Some(live)) = (&app.turns.late.expired, app.turns.live.get(chat_id))
        && live.stream_id.as_ref() != Some(&prompt.stream_id)
    {
        app.turns.late.expired = None;
    }
    let late = &app.turns.late;
    let notice = match (&late.expired, &late.answer) {
        (Some(_), _) => Some(ExpiryState::Expired),
        (None, Some(_)) => Some(ExpiryState::LateAnswer),
        (None, None) => None,
    };
    (late.expired.clone(), notice)
}

/// Settles the desktop's own question. An answer that came too late becomes a follow-up offer;
/// skipping it then offers nothing. False when the question is not this window's.
pub(crate) fn answer(app: &mut App, response: &AskUserQuestionResponse) -> bool {
    let open = app.turns.late.expired.take_if(|prompt| prompt.prompt_id == response.prompt_id);
    let was_expired = open.is_some();
    let prompt = open.or_else(|| {
        app.turns.pending_questions.values().find(|prompt| prompt.prompt_id == response.prompt_id).cloned()
    });
    // Once the deadline passed the agent has moved on; there is nobody to ask.
    let outcome = if was_expired {
        AskUserQuestionRespondOutcome::Expired
    } else {
        app.services.extensions.respond_question(&response.prompt_id, response)
    };
    match outcome {
        AskUserQuestionRespondOutcome::Rejected => return false,
        AskUserQuestionRespondOutcome::Answered => {}
        AskUserQuestionRespondOutcome::Expired => {
            if let (Some(prompt), Some(chat_id)) = (prompt, app.open_chat_id().map(str::to_owned)) {
                kept(app, &chat_id).answer = (!response.cancelled)
                    .then(|| format_late_ask_user_question_follow_up(&prompt.questions, &response.answers))
                    .flatten();
            }
        }
    }
    true
}

/// "Discard", or "Send as follow-up" / "Queue follow-up": the answer goes like a typed message, and
/// what is in the message box stays there. `queue` puts it behind the running reply.
pub(crate) fn settle_offer(app: &mut App, send: bool, queue: impl FnOnce(&mut App, String) -> Result<(), String>) {
    let Some(text) = app.turns.late.answer.clone() else { return };
    if send {
        let busy = app.open_chat_busy() || app.turns.manual_compacting.contains_key(&app.composer_chat_id());
        let sent = if busy {
            queue(app, text)
        } else {
            app.send_message(&text).map(|()| {
                let chat_id = app.composer_chat_id();
                super::queue::resume_empty(app, &chat_id);
            })
        };
        if let Err(error) = sent {
            let message = if error.is_empty() { "Couldn't send that answer." } else { &error };
            app.toast_error_now(message, None);
            return;
        }
    }
    app.turns.late.answer = None;
    app.sync();
}

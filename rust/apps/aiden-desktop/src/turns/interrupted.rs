//! Interrupted reply detection and Resume (`main/services/interrupted-reply.ts`).

use aiden_agent_runtime::effects::EffectStore;
use aiden_chat_orchestration::interrupted_wait::{InterruptedWait, format_recovered_ask_user_question_answers};
use aiden_chat_orchestration::pending_attention::InterruptedRunSource;
use aiden_composer_core::ask_user_question::{AskUserQuestionPrompt, AskUserQuestionResponse};

use crate::app::App;

/// The visible follow-up message sent when the person clicks Resume on an interrupted reply.
pub const RESUME_TURN: &str = "Continue where you left off.";

/// Parse an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SS(.sss)?Z`) into epoch milliseconds.
pub fn parse_rfc3339_utc_ms(iso: &str) -> Option<i64> {
    let s = iso.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hms, frac) = match time.split_once('.') {
        Some((hms, f)) => (hms, Some(f)),
        None => (time, None),
    };
    let mut t = hms.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if t.next().is_some() || !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return None;
    }
    let millis: i64 = match frac {
        None => 0,
        Some(f) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let padded = format!("{f:0<3}");
            padded[..3].parse().ok()?
        }
    };
    // Howard Hinnant's civil-to-days algorithm (epoch 1970-01-01).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    let total_secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(total_secs * 1_000 + millis)
}

/// Returns `true` when `chat_id`'s latest foreground run in `effects` ended as `interrupted`
/// (cut short by a quit or crash, never by Stop or normal completion).
pub fn is_chat_reply_interrupted(effects: &EffectStore, chat_id: &str) -> bool {
    aiden_agent_runtime::interrupted::chat_reply_interrupted(effects, chat_id)
}

/// `chats:interruptedWaits`: the cards the chat's cut-short reply was waiting on, questions
/// first. The Resume card offers each again; the Inbox's Interrupted row names the oldest.
/// Empty unless the chat's latest foreground run was interrupted, so a resumed chat stops
/// offering its old waits.
pub fn saved_waits_for_chat(app: &App, chat_id: &str) -> Vec<InterruptedWait> {
    let Some(run) = aiden_agent_runtime::interrupted::latest_interrupted_run(&app.services.effects, chat_id) else {
        return Vec::new();
    };
    app.services.interrupted_waits.for_run(chat_id, run.started_at)
}

/// First recovered question wait for `chat_id`, converted into a composer [`AskUserQuestionPrompt`].
pub fn recovered_question_for_chat(app: &App, chat_id: &str) -> Option<(String, AskUserQuestionPrompt)> {
    let waits = saved_waits_for_chat(app, chat_id);
    for wait in waits {
        if let InterruptedWait::Question { wait_id, questions, .. } = wait {
            return Some((
                wait_id.clone(),
                AskUserQuestionPrompt {
                    prompt_id: wait_id.clone(),
                    stream_id: format!("recovered-{wait_id}"),
                    tool_call_id: format!("recovered-{wait_id}"),
                    questions,
                    expires_at: None,
                },
            ));
        }
    }
    None
}

/// Dismiss a recovered question (`chats:dismissInterruptedWait`): removes it from persisted waits
/// so reopening the chat does not show it again.
pub fn dismiss_recovered_question(app: &mut App, chat_id: &str, wait_id: &str) {
    app.services.interrupted_waits.forget(wait_id, Some(chat_id));
    app.turns.recovered_question_waits.remove(chat_id);
    app.turns.recovered_answer_sending.remove(chat_id);
    app.composer.question.submitting = false;
    app.sync();
}

/// Submit an answer to a recovered question as a new message. Tracks per-chat sending state so
/// another chat's question stays usable while this chat's append is in flight, and frees this
/// chat's question if sending fails.
pub fn submit_recovered_question_answer(
    app: &mut App,
    chat_id: &str,
    wait_id: &str,
    prompt: &AskUserQuestionPrompt,
    response: &AskUserQuestionResponse,
) {
    app.turns.recovered_answer_sending.insert(chat_id.to_owned());
    app.composer.question.submitting = true;
    if app.turns.hold_recovered_answer_chats.contains(chat_id) {
        // Test seam: keep this chat's answer in flight until settled explicitly.
        app.sync();
        return;
    }
    let text = format_recovered_ask_user_question_answers(&prompt.questions, &response.answers);
    let result = app.send_message(&text);
    app.turns.recovered_answer_sending.remove(chat_id);
    match result {
        Ok(()) => {
            app.services.interrupted_waits.forget(wait_id, Some(chat_id));
            app.turns.recovered_question_waits.remove(chat_id);
        }
        Err(err) => {
            app.toast_error_now(&err, None);
        }
    }
    app.composer.question.submitting = false;
    app.sync();
}

/// Settle a held recovered-question answer (used when an async append finishes or rejects).
pub fn finish_held_recovered_answer(app: &mut App, chat_id: &str, wait_id: &str, ok: bool) {
    app.turns.hold_recovered_answer_chats.remove(chat_id);
    app.turns.recovered_answer_sending.remove(chat_id);
    if ok {
        app.services.interrupted_waits.forget(wait_id, Some(chat_id));
        app.turns.recovered_question_waits.remove(chat_id);
    }
    app.sync();
}

/// The effect store as [`InterruptedRunSource`] (`piRuntimeEffectStore`, read for the Inbox).
pub struct EffectRunSource<'a>(pub &'a EffectStore);

impl InterruptedRunSource for EffectRunSource<'_> {
    fn initialize(&self) -> Result<(), String> {
        self.0.initialize().map_err(|error| error.to_string())
    }

    fn latest_interrupted_run_started_at(&self, chat_id: &str) -> Result<Option<f64>, String> {
        Ok(aiden_agent_runtime::interrupted::latest_interrupted_run(self.0, chat_id).map(|run| run.started_at))
    }
}

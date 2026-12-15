//! One-time self-intro for a newly created Bot (`main/services/bot-runtime/bot-intro.ts`).

use crate::bot_input_entry::is_bot_input_entry_kind;
use crate::bot_session_service::{BotSendInput, BotSessionService, BotSessionState};
use crate::durable_harness::ASSISTANT_ENTRY_KIND;

/// Prefix of the fixed per-Bot self-intro request id.
pub const BOT_INTRO_REQUEST_PREFIX: &str = "intro:";

/// Fixed self-intro prompt sent to a newly created Bot.
pub const BOT_INTRO_PROMPT: &str = "Introduce yourself to me for the first time, in two or three short sentences.\n\
Say what you understand your job to be from your instructions, then ask what I need from you first.\n\
End with up to five short replies I can tap, one per line, written exactly like:\n\
A) First choice\n\
B) Second choice\n\
Don't use any tools.";

/// Deterministic per-Bot self-intro request id (`intro:<botId>`).
pub fn bot_intro_request_id(bot_id: &str) -> String {
    format!("{BOT_INTRO_REQUEST_PREFIX}{bot_id}")
}

/// Ask a new Bot to introduce itself. Returns `false` unless the Bot is idle with a usable model
/// and has no prior user/assistant messages.
pub async fn send_bot_intro(service: &BotSessionService, bot_id: &str) -> Result<bool, String> {
    let state = service.state(bot_id).await?;
    if !matches!(state, BotSessionState::Idle) {
        return Ok(false);
    }
    let conv = service.conversation(bot_id).await?;
    let ctx = conv.context(None).map_err(|e| e.to_string())?;
    if ctx.entries.iter().any(|e| is_bot_input_entry_kind(&e.kind) || e.kind == ASSISTANT_ENTRY_KIND) {
        return Ok(false);
    }
    let mut input = BotSendInput::new(BOT_INTRO_PROMPT);
    input.request_id = Some(bot_intro_request_id(bot_id));
    input.hidden = true;
    let _ = service.send(bot_id, input).await?;
    Ok(true)
}

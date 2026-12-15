//! IPC handlers for Bot hand-off cards (`bots:answerHandoff`, `bots:openHandoff`).
//! Port of `main/handlers/bot-handoffs.ts`.

use std::sync::Arc;

pub use aiden_bot_runtime::bot_handoff_open::BotHandoffOpened;
use aiden_bot_runtime::bot_handoff_open::opened_str;
use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, BotHandoffs};
use aiden_json::{Object, Value, json};
use aiden_shared::bots::handoffs::BotHandoffOutcome;
use async_trait::async_trait;

use crate::bot_params::{parse_bot_handoff_answer, parse_bot_handoff_open};
use crate::ipc::{HandlerRegistrar, IpcResult, RendererDocumentOwner, to_serde_value};

/// IPC channel for answering a waiting hand-off card.
pub const BOT_ANSWER_HANDOFF_CHANNEL: &str = "bots:answerHandoff";
/// IPC channel for opening a hand-off card's target.
pub const BOT_OPEN_HANDOFF_CHANNEL: &str = "bots:openHandoff";

/// Host port for opening a hand-off card.
#[async_trait]
pub trait BotHandoffOpenPort: Send + Sync {
    async fn open(&self, bot_id: &str, wait_id: &str, owner: &RendererDocumentOwner) -> IpcResult<BotHandoffOpened>;
}

/// Register `bots:answerHandoff` and `bots:openHandoff`.
pub fn register_bot_handoff_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    handoffs: Arc<BotHandoffs>,
    open_port: Arc<dyn BotHandoffOpenPort>,
) {
    registrar.register(
        BOT_ANSWER_HANDOFF_CHANNEL,
        Arc::new(move |_owner, input| {
            let handoffs = handoffs.clone();
            Box::pin(async move {
                let parsed = parse_bot_handoff_answer(&input)?;
                let mut answer = Object::new();
                answer.insert(
                    "outcome".to_owned(),
                    Value::from(match parsed.outcome {
                        BotHandoffOutcome::Done => "done",
                        BotHandoffOutcome::Skipped => "skipped",
                    }),
                );
                if let Some(note) = parsed.note {
                    answer.insert("note".to_owned(), Value::from(note));
                }
                let result = handoffs.answer(&parsed.bot_id, &parsed.wait_id, &to_serde_value(&Value::Object(answer)));
                if result == BotHandoffAnswerOutcome::Invalid {
                    return Err("That answer doesn\u{2019}t match the card.".to_owned());
                }
                Ok(json!({ "answered": result == BotHandoffAnswerOutcome::Answered }))
            })
        }),
    );

    registrar.register(
        BOT_OPEN_HANDOFF_CHANNEL,
        Arc::new(move |owner, input| {
            let open_port = open_port.clone();
            Box::pin(async move {
                let parsed = parse_bot_handoff_open(&input)?;
                let opened = open_port.open(&parsed.bot_id, &parsed.wait_id, &owner).await?;
                Ok(json!({ "opened": opened_str(opened) }))
            })
        }),
    );
}

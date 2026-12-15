//! IPC handler for answering Bot access requests (`bots:answerAccessRequest`).
//! Port of `main/handlers/bot-access-requests.ts`.

use std::sync::Arc;

use aiden_json::json;
use aiden_shared::bots::access_requests::BotAccessChoice;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::bot_params::parse_bot_access_answer;
use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel name for answering a Bot's pending access request.
pub const BOT_ANSWER_ACCESS_REQUEST_CHANNEL: &str = "bots:answerAccessRequest";

/// Response returned by `bots:answerAccessRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAccessRequestAnswerResponse {
    pub answered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_for_future: Option<bool>,
}

/// Host port for `register_bot_access_request_handlers`.
#[async_trait]
pub trait BotAccessRequestHandlerPort: Send + Sync {
    async fn answer(
        &self,
        bot_id: &str,
        wait_id: &str,
        choice: BotAccessChoice,
    ) -> IpcResult<BotAccessRequestAnswerResponse>;
}

/// Register `bots:answerAccessRequest`.
/// Renderer answers carry only the Bot, current attempt and offered choice.
pub fn register_bot_access_request_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    port: Arc<dyn BotAccessRequestHandlerPort>,
) {
    registrar.register(
        BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = port.clone();
            Box::pin(async move {
                let parsed = parse_bot_access_answer(&input)?;
                let reply = port.answer(&parsed.bot_id, &parsed.wait_id, parsed.choice).await?;
                let mut map = aiden_json::Object::new();
                map.insert("answered".to_owned(), json!(reply.answered));
                if reply.saved_for_future == Some(true) {
                    map.insert("savedForFuture".to_owned(), json!(true));
                }
                Ok(aiden_json::Value::Object(map))
            })
        }),
    );
}

//! Webhook trigger handler (`main/services/bot-routine-events/webhook.ts`).

use std::sync::Arc;

use crate::dispatcher::{BotRoutineEvent, EventEmitPort};
use crate::store::{BOT_ROUTINE_EVENT_PAYLOAD_CHARS, BOT_WEBHOOK_BODY_BYTES, BotEventRoutineStore};
use crate::util::{js_trim, sha256_bytes, slice_utf16, stringify_pretty, utf16_len};

const PRETTY_MAX_DEPTH: usize = 16;

/// `BotWebhookRequest`.
#[derive(Debug, Clone)]
pub struct BotWebhookRequest {
    pub token: String,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// `BotWebhookResponse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotWebhookResponse {
    pub status: u16,
}

fn json_depth(text: &str, limit: usize) -> usize {
    let mut depth = 0usize;
    let mut deepest = 0usize;
    let mut in_string = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if in_string {
            if c == '\\' {
                chars.next();
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' | '{' => {
                depth += 1;
                if depth > deepest {
                    deepest = depth;
                }
                if deepest > limit {
                    return deepest;
                }
            }
            ']' | '}' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    deepest
}

/// `webhookPayload`: the text the Bot sees, plain text as sent and shallow JSON pretty-printed.
/// Deep or long JSON stays as sent, so a crafted body never grows into a huge string.
pub fn webhook_payload(content_type: &str, body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    // `TextDecoder` drops one byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if content_type != "application/json" {
        return Some(slice_utf16(text, BOT_ROUTINE_EVENT_PAYLOAD_CHARS * 2));
    }
    if utf16_len(text) > BOT_ROUTINE_EVENT_PAYLOAD_CHARS || json_depth(text, PRETTY_MAX_DEPTH) > PRETTY_MAX_DEPTH {
        // Only checked: serde_json skips ignored values without recursion, so any depth is safe.
        serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
        return Some(slice_utf16(text, BOT_ROUTINE_EVENT_PAYLOAD_CHARS));
    }
    let parsed = aiden_json::parse(text).ok()?;
    Some(slice_utf16(&stringify_pretty(&parsed), BOT_ROUTINE_EVENT_PAYLOAD_CHARS * 2))
}

/// `BotWebhookHandler`.
pub struct BotWebhookHandler {
    store: BotEventRoutineStore,
    dispatcher: Arc<dyn EventEmitPort>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl BotWebhookHandler {
    /// An accepted call answers 202 with no body and never says whether the routine ran. A store
    /// failure is the listener's error, not a refused token.
    pub async fn handle(&self, request: BotWebhookRequest) -> Result<BotWebhookResponse, String> {
        let answer = |status| Ok(BotWebhookResponse { status });
        let routine = self.store.find_by_token(&request.token).await.map_err(|error| error.to_string())?;
        let Some(routine) = routine.filter(|routine| routine.enabled) else { return answer(404) };
        if request.body.len() > BOT_WEBHOOK_BODY_BYTES {
            return answer(413);
        }
        let content_type = request.content_type.as_deref().unwrap_or("text/plain");
        let content_type = js_trim(content_type.split(';').next().unwrap_or_default()).to_lowercase();
        if content_type != "application/json" && content_type != "text/plain" {
            return answer(415);
        }
        let Some(payload) = webhook_payload(&content_type, &request.body) else { return answer(400) };
        // Identical bodies within a minute are one event.
        let minute = (self.now)().div_euclid(60_000);
        let mut event = format!("{minute}\0").into_bytes();
        event.extend_from_slice(&request.body);
        let mut event_id = sha256_bytes(&event);
        event_id.truncate(32);
        self.dispatcher
            .emit(&routine.bot_id, &routine.id, BotRoutineEvent::simple(event_id, payload))
            .await
            .map_err(|error| error.to_string())?;
        answer(202)
    }
}

/// `createBotWebhookHandler`.
pub fn create_bot_webhook_handler(
    store: BotEventRoutineStore,
    dispatcher: Arc<dyn EventEmitPort>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> BotWebhookHandler {
    BotWebhookHandler { store, dispatcher, now }
}

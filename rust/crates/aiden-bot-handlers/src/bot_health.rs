//! IPC handlers for a Bot's health report and on-demand checks.
//! Port of `main/handlers/bot-health.ts`.

use std::sync::Arc;

use aiden_bots::health::BotHealthReport;
use aiden_json::Value;
use async_trait::async_trait;

use crate::bot_params::parse_bot_id;
use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel for reading the newest health report.
pub const BOT_HEALTH_REPORT_CHANNEL: &str = "bots:health:report";
/// IPC channel for running health checks on demand (never starts a Bot computer).
pub const BOT_HEALTH_CHECK_CHANNEL: &str = "bots:health:check";

fn parse_bot_health_input(input: &Value) -> IpcResult<String> {
    let Some(fields) = input.as_object() else {
        return Err("Invalid bot health fields.".to_owned());
    };
    if fields.keys().any(|k| k != "botId") {
        return Err("Invalid bot health fields.".to_owned());
    }
    parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))
}

/// Host port for `register_bot_health_handlers`.
#[async_trait]
pub trait BotHealthHandlerPort: Send + Sync {
    fn report(&self, bot_id: &str) -> Option<BotHealthReport>;
    async fn check(&self, bot_id: &str) -> IpcResult<BotHealthReport>;
}

/// Register `bots:health:report` and `bots:health:check`.
pub fn register_bot_health_handlers<R: HandlerRegistrar>(registrar: &mut R, port: Arc<dyn BotHealthHandlerPort>) {
    let report_port = port.clone();
    registrar.register(
        BOT_HEALTH_REPORT_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = report_port.clone();
            Box::pin(async move {
                let bot_id = parse_bot_health_input(&input)?;
                match port.report(&bot_id) {
                    None => Ok(Value::Null),
                    Some(report) => aiden_json::to_value(&report).map_err(|e| e.to_string()),
                }
            })
        }),
    );

    registrar.register(
        BOT_HEALTH_CHECK_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = port.clone();
            Box::pin(async move {
                let bot_id = parse_bot_health_input(&input)?;
                let report = port.check(&bot_id).await?;
                aiden_json::to_value(&report).map_err(|e| e.to_string())
            })
        }),
    );
}

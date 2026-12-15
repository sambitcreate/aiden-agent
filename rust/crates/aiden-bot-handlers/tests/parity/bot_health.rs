//! port-of: main/handlers/bot-health.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_health::{
    BOT_HEALTH_CHECK_CHANNEL, BOT_HEALTH_REPORT_CHANNEL, BotHealthHandlerPort, register_bot_health_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_bots::health::{BotHealthReport, BotHealthTrigger};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

struct HealthPort {
    checked: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl BotHealthHandlerPort for HealthPort {
    fn report(&self, bot_id: &str) -> Option<BotHealthReport> {
        (bot_id == "bot-1").then(|| BotHealthReport {
            bot_id: "bot-1".to_owned(),
            checked_at: 1,
            trigger: BotHealthTrigger::Manual,
            routine_id: None,
            results: vec![],
        })
    }

    async fn check(&self, bot_id: &str) -> IpcResult<BotHealthReport> {
        self.checked.lock().unwrap().push(bot_id.to_owned());
        Ok(BotHealthReport {
            bot_id: bot_id.to_owned(),
            checked_at: 1,
            trigger: BotHealthTrigger::Manual,
            routine_id: None,
            results: vec![],
        })
    }
}

fn setup() -> (BotHandlerRegistry, Arc<Mutex<Vec<String>>>) {
    let checked = Arc::new(Mutex::new(Vec::new()));
    let mut registry = BotHandlerRegistry::new();
    register_bot_health_handlers(&mut registry, Arc::new(HealthPort { checked: checked.clone() }));
    (registry, checked)
}

/// ts: report returns the newest report or null
#[tokio::test]
async fn report_returns_newest_report_or_null() {
    let (registry, _) = setup();
    let res = registry.invoke_live(BOT_HEALTH_REPORT_CHANNEL, json!({ "botId": "bot-1" })).await.unwrap();
    assert_eq!(res.get("botId").unwrap(), &json!("bot-1"));
    assert_eq!(
        registry.invoke_live(BOT_HEALTH_REPORT_CHANNEL, json!({ "botId": "bot-2" })).await.unwrap(),
        Value::Null
    );
}

/// ts: check runs the checks for that Bot once
#[tokio::test]
async fn check_runs_checks_for_that_bot_once() {
    let (registry, checked) = setup();
    registry.invoke_live(BOT_HEALTH_CHECK_CHANNEL, json!({ "botId": "bot-2" })).await.unwrap();
    assert_eq!(*checked.lock().unwrap(), vec!["bot-2".to_owned()]);
}

/// ts: extra fields are rejected before anything runs
#[tokio::test]
async fn extra_fields_rejected_before_anything_runs() {
    let (registry, checked) = setup();
    assert!(registry.invoke_live(BOT_HEALTH_CHECK_CHANNEL, json!({ "botId": "bot-2", "force": true })).await.is_err());
    assert!(checked.lock().unwrap().is_empty());
}

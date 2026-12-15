//! port-of: main/handlers/bot-rules.test.ts

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_memory::BotExistsPort;
use aiden_bot_handlers::bot_rules::{BOT_RULES_GET_CHANNEL, BOT_RULES_UPDATE_CHANNEL, register_bot_rule_handlers};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_bots::rules::store::{BotRuleStore, BotRuleStoreOptions};
use aiden_bots::rules::types::default_bot_rules;
use aiden_json::json;
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const BOT: &str = "bot:chief";

struct SetBotExists(Arc<Mutex<HashSet<String>>>);

#[async_trait]
impl BotExistsPort for SetBotExists {
    async fn exists(&self, bot_id: &str) -> IpcResult<bool> {
        Ok(self.0.lock().unwrap().contains(bot_id))
    }
}

struct Fixture {
    _dir: TempDir,
    bots: Arc<Mutex<HashSet<String>>>,
    rules: Arc<BotRuleStore>,
    registry: BotHandlerRegistry,
}

fn setup() -> Fixture {
    let dir = TempDir::new().unwrap();
    let bots = Arc::new(Mutex::new(HashSet::from([BOT.to_owned()])));
    let bots_for_store = bots.clone();
    let rules = Arc::new(BotRuleStore::new(BotRuleStoreOptions::new(dir.path(), move |id| {
        bots_for_store.lock().unwrap().contains(id)
    })));
    let mut registry = BotHandlerRegistry::new();
    register_bot_rule_handlers(&mut registry, rules.clone(), Arc::new(SetBotExists(bots.clone())));
    Fixture { _dir: dir, bots, rules, registry }
}

/// ts: a Bot's rules round-trip: change a built-in rule, add, edit and remove one of its own
#[tokio::test]
async fn bot_rules_round_trip() {
    let f = setup();
    let initial = f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap();
    assert_eq!(
        initial,
        json!({ "botId": BOT, "revision": 0, "rules": aiden_json::to_value(&default_bot_rules()).unwrap() })
    );

    let changed = f
        .registry
        .invoke_live(
            BOT_RULES_UPDATE_CHANNEL,
            json!({ "botId": BOT, "revision": 0, "change": { "type": "set_behavior", "ruleId": "default.purchase", "behavior": "hand_off" } }),
        )
        .await
        .unwrap();
    assert_eq!(changed.get("ok").unwrap(), &json!(true));

    let added = f
        .registry
        .invoke_live(
            BOT_RULES_UPDATE_CHANNEL,
            json!({ "botId": BOT, "revision": 1, "change": { "type": "add_custom", "text": "book a flight", "behavior": "ask" } }),
        )
        .await
        .unwrap();
    assert_eq!(added.get("ok").unwrap(), &json!(true));
    let custom_id = added
        .get("view")
        .unwrap()
        .get("rules")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r.get("text").and_then(aiden_json::Value::as_str) == Some("book a flight"))
        .unwrap()
        .get("id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();

    let edited = f
        .registry
        .invoke_live(
            BOT_RULES_UPDATE_CHANNEL,
            json!({ "botId": BOT, "revision": 2, "change": { "type": "edit_custom", "ruleId": custom_id, "behavior": "hand_off" } }),
        )
        .await
        .unwrap();
    assert_eq!(edited.get("ok").unwrap(), &json!(true));

    let view = f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap();
    assert_eq!(view.get("revision").unwrap(), &json!(3));
    assert_eq!(view.get("rules").unwrap(), &aiden_json::to_value(&f.rules.rules(BOT).unwrap()).unwrap());
    assert_eq!(
        view.get("rules")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r.get("id").and_then(aiden_json::Value::as_str) == Some("default.purchase"))
            .unwrap()
            .get("behavior")
            .unwrap(),
        &json!("hand_off")
    );
    assert_eq!(
        view.get("rules")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r.get("id").and_then(aiden_json::Value::as_str) == Some(custom_id.as_str()))
            .unwrap()
            .get("behavior")
            .unwrap(),
        &json!("hand_off")
    );

    let removed = f
        .registry
        .invoke_live(
            BOT_RULES_UPDATE_CHANNEL,
            json!({ "botId": BOT, "revision": 3, "change": { "type": "remove_custom", "ruleId": custom_id } }),
        )
        .await
        .unwrap();
    assert_eq!(removed.get("ok").unwrap(), &json!(true));
    let after_remove = f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap();
    assert!(
        !after_remove
            .get("rules")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.get("id").and_then(aiden_json::Value::as_str) == Some(custom_id.as_str()))
    );
}

/// ts: a refused edit is a result with the current rules, and changes nothing
#[tokio::test]
async fn refused_edit_returns_result_with_current_rules_and_changes_nothing() {
    let f = setup();
    f.registry
        .invoke_live(
            BOT_RULES_UPDATE_CHANNEL,
            json!({ "botId": BOT, "revision": 0, "change": { "type": "add_custom", "text": "order food", "behavior": "ask" } }),
        )
        .await
        .unwrap();
    let before = f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap();
    let rev = before.get("revision").unwrap().as_i64().unwrap();

    let refusals = [
        (json!({ "type": "set_behavior", "ruleId": "locked.money", "behavior": "ask" }), "locked"),
        (json!({ "type": "remove_custom", "ruleId": "default.delete" }), "locked"),
        (json!({ "type": "remove_custom", "ruleId": "custom.0b8a3f5e-2c11-4d5f-9b7a-0123456789ab" }), "not_found"),
        (json!({ "type": "add_custom", "text": "x".repeat(121), "behavior": "ask" }), "invalid"),
        (json!({ "type": "add_custom", "text": "do something", "behavior": "ask" }), "invalid"),
    ];
    for (change, reason) in refusals {
        let result = f
            .registry
            .invoke_live(BOT_RULES_UPDATE_CHANNEL, json!({ "botId": BOT, "revision": rev, "change": change }))
            .await
            .unwrap();
        assert_eq!(result.get("ok").unwrap(), &json!(false));
        assert_eq!(result.get("reason").unwrap(), &json!(reason));
        assert_eq!(result.get("view").unwrap(), &before);
    }

    let stale = f
        .registry
        .invoke_live(
            BOT_RULES_UPDATE_CHANNEL,
            json!({ "botId": BOT, "revision": 0, "change": { "type": "add_custom", "text": "book a hotel", "behavior": "ask" } }),
        )
        .await
        .unwrap();
    assert_eq!(stale.get("ok").unwrap(), &json!(false));
    assert_eq!(stale.get("reason").unwrap(), &json!("stale"));
    assert_eq!(stale.get("view").unwrap(), &before);
    assert_eq!(f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap(), before);
}

/// ts: malformed requests throw, and an unknown or deleted Bot has no rules
#[tokio::test]
async fn malformed_requests_throw_and_unknown_or_deleted_bot_has_no_rules() {
    let f = setup();
    assert!(f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(42)).await.unwrap_err().contains("Invalid bot id"));
    assert!(
        f.registry
            .invoke_live(BOT_RULES_GET_CHANNEL, json!("bot/../../etc"))
            .await
            .unwrap_err()
            .contains("Invalid bot id")
    );
    assert!(
        f.registry
            .invoke_live(BOT_RULES_GET_CHANNEL, json!("bot:someone-else"))
            .await
            .unwrap_err()
            .contains("no longer exists")
    );

    let valid = json!({
        "botId": BOT,
        "revision": 0,
        "change": { "type": "set_behavior", "ruleId": "default.purchase", "behavior": "ask" }
    });
    let malformed = vec![
        json!(null),
        json!([]),
        json!({ "botId": BOT, "revision": 0 }),
        json!({ "botId": BOT, "revision": 0, "change": valid.get("change").unwrap(), "extra": true }),
        json!({ "botId": BOT, "revision": -1, "change": valid.get("change").unwrap() }),
        json!({ "botId": BOT, "revision": 1.5, "change": valid.get("change").unwrap() }),
        json!({ "botId": BOT, "revision": "0", "change": valid.get("change").unwrap() }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "set_behavior", "ruleId": "default.purchase", "behavior": "allowed" } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "set_behavior", "ruleId": "default.purchase", "behavior": "ask", "text": "smuggled" } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "set_behavior", "ruleId": "../rules", "behavior": "ask" } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "rewrite_all", "rules": [] } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "toString" } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "add_custom", "text": 7, "behavior": "ask" } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "add_custom", "text": "x".repeat(5_000), "behavior": "ask" } }),
        json!({ "botId": BOT, "revision": 0, "change": { "type": "edit_custom", "ruleId": "custom.0b8a3f5e-2c11-4d5f-9b7a-0123456789ab" } }),
    ];
    for input in malformed {
        assert!(f.registry.invoke_live(BOT_RULES_UPDATE_CHANNEL, input).await.is_err());
    }
    assert_eq!(
        f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap().get("revision").unwrap(),
        &json!(0)
    );

    assert!(
        f.registry
            .invoke_live(
                BOT_RULES_UPDATE_CHANNEL,
                json!({ "botId": "bot:someone-else", "revision": 0, "change": valid.get("change").unwrap() }),
            )
            .await
            .unwrap_err()
            .contains("no longer exists")
    );
    f.bots.lock().unwrap().remove(BOT);
    assert!(f.registry.invoke_live(BOT_RULES_GET_CHANNEL, json!(BOT)).await.unwrap_err().contains("no longer exists"));
    assert!(f.registry.invoke_live(BOT_RULES_UPDATE_CHANNEL, valid).await.unwrap_err().contains("no longer exists"));
}

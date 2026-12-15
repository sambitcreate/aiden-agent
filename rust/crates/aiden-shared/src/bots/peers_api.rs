//! Renderer peer IPC client (`renderer/lib/bot-peers-api.ts`). Closed owner controls: messages
//! and delegation provenance have no IPC ingress.

use aiden_json::{Value, json};

use super::peers::{
    exchange_belongs_to, parse_bot_peer_catalog, parse_bot_peer_evidence, parse_bot_peer_exchange_detail,
    parse_bot_peer_exchange_list, parse_bot_peer_mutation, parse_bot_peer_mutation_result, parse_bot_peer_settings,
    parse_bot_peer_stop_mutation, parse_bot_peer_stop_result,
};

fn exchange_owner(bot_id: &str, exchange_id: &str, value: &Value) -> Result<(), String> {
    let id_matches = value.get("id").and_then(Value::as_str) == Some(exchange_id);
    if !id_matches || !exchange_belongs_to(value, bot_id) {
        return Err("The exchange belongs to another Bot.".to_owned());
    }
    Ok(())
}

type BotPeerInvoke = Box<dyn Fn(&str, &Value) -> Result<Value, String>>;

/// The peer IPC client over an invoke function.
pub struct BotPeerApi {
    invoke: BotPeerInvoke,
}

/// `createBotPeerApi`.
pub fn create_bot_peer_api(invoke: impl Fn(&str, &Value) -> Result<Value, String> + 'static) -> BotPeerApi {
    BotPeerApi { invoke: Box::new(invoke) }
}

fn parse_error(message: &str) -> String {
    message.to_owned()
}

impl BotPeerApi {
    /// `settings(botId)`.
    pub fn settings(&self, bot_id: &str) -> Result<Value, String> {
        let raw = (self.invoke)("bots:peers:settings", &json!({ "botId": bot_id }))?;
        let result = parse_bot_peer_settings(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        if result.get("botId").and_then(Value::as_str) != Some(bot_id) {
            return Err("The pair settings belong to another Bot.".to_owned());
        }
        Ok(result)
    }

    /// `catalog(botId)`.
    pub fn catalog(&self, bot_id: &str) -> Result<Value, String> {
        let raw = (self.invoke)("bots:peers:catalog", &json!({ "botId": bot_id }))?;
        let result = parse_bot_peer_catalog(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        if result.get("botId").and_then(Value::as_str) != Some(bot_id) {
            return Err("The pair catalog belongs to another Bot.".to_owned());
        }
        Ok(result)
    }

    /// `mutate(input)`.
    pub fn mutate(&self, input: &Value) -> Result<Value, String> {
        let command = parse_bot_peer_mutation(input).map_err(|_| parse_error("Invalid peer record."))?;
        let raw = (self.invoke)("bots:peers:mutate", &command)?;
        let result = parse_bot_peer_mutation_result(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
        let changed_id = ok && result.get("mutationId") != command.get("mutationId");
        let changed_bot = result
            .get("snapshot")
            .and_then(|snapshot| snapshot.get("botId"))
            .is_some_and(|snapshot_bot| Some(snapshot_bot) != command.get("botId"));
        if changed_id || changed_bot {
            return Err("The pair decision receipt changed.".to_owned());
        }
        Ok(result)
    }

    /// `exchanges(botId)`.
    pub fn exchanges(&self, bot_id: &str) -> Result<Value, String> {
        let raw = (self.invoke)("bots:peers:exchanges", &json!({ "botId": bot_id }))?;
        let result = parse_bot_peer_exchange_list(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        if result.get("botId").and_then(Value::as_str) != Some(bot_id) {
            return Err("The exchange list belongs to another Bot.".to_owned());
        }
        Ok(result)
    }

    /// `exchange(botId, exchangeId)`.
    pub fn exchange(&self, bot_id: &str, exchange_id: &str) -> Result<Option<Value>, String> {
        let raw = (self.invoke)("bots:peers:exchange", &json!({ "botId": bot_id, "exchangeId": exchange_id }))?;
        if raw.is_null() {
            return Ok(None);
        }
        let result = parse_bot_peer_exchange_detail(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        exchange_owner(bot_id, exchange_id, &result)?;
        Ok(Some(result))
    }

    /// `stop(input)`.
    pub fn stop(&self, input: &Value) -> Result<Value, String> {
        let command = parse_bot_peer_stop_mutation(input).map_err(|_| parse_error("Invalid peer record."))?;
        let raw = (self.invoke)("bots:peers:stop", &command)?;
        let result = parse_bot_peer_stop_result(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        if result.get("ok").and_then(Value::as_bool) == Some(true)
            && result.get("mutationId") != command.get("mutationId")
        {
            return Err("The Stop decision receipt changed.".to_owned());
        }
        if let Some(exchange) = result.get("exchange") {
            let bot_id = command.get("botId").and_then(Value::as_str).unwrap_or_default();
            let exchange_id = command.get("exchangeId").and_then(Value::as_str).unwrap_or_default();
            exchange_owner(bot_id, exchange_id, exchange)?;
        }
        Ok(result)
    }

    /// `evidence(botId, exchangeId, kind)`.
    pub fn evidence(&self, bot_id: &str, exchange_id: &str, kind: &str) -> Result<Option<Value>, String> {
        let raw =
            (self.invoke)("bots:peers:evidence", &json!({ "botId": bot_id, "exchangeId": exchange_id, "kind": kind }))?;
        if raw.is_null() {
            return Ok(None);
        }
        let result = parse_bot_peer_evidence(&raw).map_err(|_| parse_error("Invalid peer record."))?;
        if result.get("exchangeId").and_then(Value::as_str) != Some(exchange_id)
            || result.get("kind").and_then(Value::as_str) != Some(kind)
        {
            return Err("The exchange evidence changed.".to_owned());
        }
        Ok(Some(result))
    }
}

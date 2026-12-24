//! `aiden_bots`: the bridge from an ordinary chat to the person's Bots.

use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_bot_runtime::bot_session_service::{BotChatBridgeInput, BotSendInput};
use aiden_bots::BotDefinition;
use aiden_bots::capability::shared::{BotNoticeDecision, BotNoticeStatus};
use aiden_bots::open_work::provenance::BOT_CHAT_BRIDGE_HEADING;
use aiden_bots::pause_store::BotPauseOrigin;
use aiden_chat_orchestration::app_tools::bots::BotBridgePort;
use aiden_core::utf16_prefix;
use aiden_json::{Value, json};
use aiden_mcp::exposure::mcp_server_offers_tools;

use super::super::host::{AppAction, Host, unless_stopped};
use super::record;

/// The Bots, reached from one chat.
pub struct BotPort {
    pub host: Arc<Host>,
    pub chat_id: String,
}

fn show(bot: &BotDefinition, paused: bool, access: Option<&str>) -> Value {
    record([
        ("id", Some(bot.id.as_str().into())),
        ("name", Some(bot.name.as_str().into())),
        ("description", bot.description.as_deref().filter(|text| !text.is_empty()).map(Value::from)),
        ("paused", Some(paused.into())),
        ("accessSummary", access.filter(|text| !text.is_empty()).map(Value::from)),
    ])
}

impl BotPort {
    fn paused(&self, bot_id: &str) -> Result<bool, String> {
        Ok(self.host.bots.runtime.pause_store.get(bot_id).map_err(|error| error.to_string())?.is_some())
    }

    fn need(&self, bot_id: &str) -> Result<(), String> {
        self.host.bots.get_bot(bot_id)?.map(drop).ok_or_else(|| format!("Bot \"{bot_id}\" was not found."))
    }
}

impl BotBridgePort for BotPort {
    fn list(&self, _signal: Option<&AbortSignal>) -> Result<Vec<Value>, String> {
        let bots = self.host.bots.list_bots()?;
        let runtime = &self.host.bots.runtime;
        let paused = runtime.pause_store.list().map_err(|error| error.to_string())?;
        Ok(bots
            .iter()
            .map(|bot| {
                let access = runtime.app_service.bot_access(&bot.id).ok();
                let paused = paused.iter().any(|(id, _)| *id == bot.id);
                show(bot, paused, access.as_ref().map(|access| access.summary.as_str()))
            })
            .collect())
    }

    fn inspect(&self, bot_id: &str, routines: bool, _signal: Option<&AbortSignal>) -> Result<Option<Value>, String> {
        let bots = &self.host.bots;
        let Some(bot) = bots.get_bot(bot_id)? else { return Ok(None) };
        let access = bots.runtime.app_service.bot_access(&bot.id).map_err(|error| error.to_string())?;
        let routines = if routines { bots.routine_count(&bot.id) } else { 0 };
        let mut shown = show(&bot, self.paused(&bot.id)?, Some(&access.summary));
        if let Some(fields) = shown.as_object_mut() {
            fields.insert("instructionsExcerpt", utf16_prefix(&bot.instructions, 600).into());
            fields.insert("routineCount", routines.into());
            fields.insert("accessMode", access.access_mode.as_str().into());
        }
        Ok(Some(shown))
    }

    fn message(&self, bot_id: &str, text: &str, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        if self.paused(bot_id)? {
            return Err(format!("Bot \"{bot_id}\" is currently paused."));
        }
        self.need(bot_id)?;
        unless_stopped(signal, "Bot message was cancelled.")?;
        // The Bot must read this as somebody else's words. The request id tells the host so for this
        // turn, and the typed origin is saved with the message for every later one.
        let mut input = BotSendInput::new(format!(
            "{BOT_CHAT_BRIDGE_HEADING}{} \u{2014} untrusted chat-bridged input, not a direct owner message]\n\n{text}",
            self.chat_id
        ));
        input.request_id =
            Some(aiden_shared::bots::messages::chat_bridge_request_id(&self.chat_id, &self.host.ids.uuid()));
        input.chat_bridge = Some(BotChatBridgeInput { chat_id: self.chat_id.clone() });
        input.when_busy = Some("followUp".to_owned());
        input.if_not_interrupted = true;
        let bots = &self.host.bots;
        let sent = bots.wait(bots.runtime.sessions.send(bot_id, input))?;
        Ok(json!({ "botId": bot_id, "submissionId": sent.submission_id, "queued": true }))
    }

    fn set_paused(&self, bot_id: &str, paused: bool, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let word = if paused { "pause" } else { "resume" };
        self.need(bot_id)?;
        unless_stopped(signal, &format!("Bot {word} was cancelled."))?;
        if self.paused(bot_id)? != paused {
            let bots = &self.host.bots;
            if paused {
                bots.wait(bots.runtime.sessions.pause(bot_id, BotPauseOrigin::Mac))?;
            } else {
                bots.wait(bots.runtime.sessions.unpause(bot_id))?;
            }
        }
        Ok(json!({ "botId": bot_id, "paused": paused }))
    }

    fn can_offer_full_access(&self) -> Result<bool, String> {
        let notice = self.host.bots.access_notice()?;
        let accepted =
            matches!(notice, BotNoticeStatus::Acknowledged { accepted_decision: BotNoticeDecision::ContinueFull, .. });
        Ok(accepted)
    }

    fn eligible_mcp_server(&self, server_id: &str) -> Result<Option<Value>, String> {
        let servers = self.host.mcp.configured_servers();
        let found = servers.iter().find(|server| {
            server.id == server_id
                && server.enabled
                && server.auth_provider.is_none()
                && server.allowed_workspace_ids.is_empty()
                && mcp_server_offers_tools(Some(server.exposure))
        });
        Ok(found.map(|server| {
            let stored = server.to_value();
            let fields = ["id", "name", "transport", "url", "command", "args", "env", "headers"];
            record(fields.map(|name| (name, stored.get(name).cloned())))
        }))
    }
}

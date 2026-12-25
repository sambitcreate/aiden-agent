//! `aiden bots …` (`command` in `packages/cli/src/bots.ts:887-982`), and the Bot access notice.

use aiden_bot_runtime::bot_approvals::public_bot_approval_prompt;

use super::super::*;
use super::inventory::blocking_here;

/// `BOTS_USAGE` (`packages/cli/src/bots.ts:120-129`).
mod usage {
    pub(super) const ACKNOWLEDGE: &str = r#"Usage: bots acknowledge '{"version":"<version from bots notice>","decision":"continue_full|customize_first","confirmedForeground":true}'"#;
    pub(super) const CREATE: &str = "Usage: bots create <JSON file with bot and optional access>";
    pub(super) const UPDATE: &str = "Usage: bots update <JSON file with the Bot update>";
    pub(super) const ACCESS: &str = "Usage: bots access <bot-id> [JSON file with expectedRevision and access]";
    pub(super) const CHAT: &str = "Usage: bots chat <bot-id> <JSON file with providerId and model>";
    pub(super) const CHAT_ACCESS: &str =
        "Usage: bots chat-access <JSON file with botId, chatId, expectedRevision and access>";
    pub(super) const SEND: &str = "Usage: bots send <bot-id> <JSON file with text and requestId>";
    pub(super) const APPROVE: &str = "Usage: bots approve <wait-id> allow|deny";
    pub(super) const ALL: &str = "Usage: bots list|get|catalog|notice|acknowledge|create|update|access|chat|chat-access|pause|unpause|enable-durable|session|send|resume|dismiss|stop|delete|approvals|approve";
}

const REQUEST_NEEDED: &str = "Provide a Bot id and request UUID.";
const NOT_DURABLE: &str = "Durable sessions are not enabled.";

fn printed<T: serde::Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// The text `key` of a file the person wrote.
fn needed(raw: &Value, key: &str) -> Result<String, String> {
    raw.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("{key} is required."))
}

/// A file that says what a Bot may use. Earlier versions of this server had limits beside `access`, so a
/// key that is not `known` is refused, where main leaves it out.
fn access_file(file: Option<&str>, usage: &str, known: &[&str]) -> Result<Value, String> {
    let raw: Value = require_json_file(file, usage)?;
    let keys = raw.as_object().ok_or_else(|| usage.to_owned())?.keys();
    match keys.into_iter().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(format!("The file contains unsupported fields ({key}). {usage}")),
        None => Ok(raw),
    }
}

impl CliBots {
    /// Asks the shared Bot service, off the async threads.
    pub(in crate::serve_startup) async fn with_application<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&BotApplicationService) -> Result<T, BotApplicationError> + Send + 'static,
    ) -> Result<T, String> {
        let application = self.application.clone();
        let answer = tokio::task::spawn_blocking(move || ask(&application)).await;
        answer.map_err(|error| error.to_string())?.map_err(|error| error.to_string())
    }

    /// Reads one Bot.
    pub fn get_bot(&self, bot_id: &str) -> Result<Option<Value>, String> {
        let bot = self.bot_store.get(bot_id).map_err(|error| error.to_string())?;
        bot.map(|bot| printed(&bot)).transpose()
    }

    /// Lists every Bot.
    pub fn list_bots(&self) -> Result<Vec<Value>, String> {
        self.bot_store.list().map_err(|error| error.to_string())?.iter().map(printed).collect()
    }

    /// Saves the server owner's answer to the Bot access notice. Only an exact answer to the current
    /// notice counts (`acknowledgeNotice`, `bots.ts:929-930`).
    ///
    /// # Errors
    /// Returns an error if the answer is not exact, takes back one already given, or can't be saved.
    pub fn acknowledge_notice(&self, acknowledgement: &Value) -> Result<Value, String> {
        blocking_here(|| {
            self.application.initialize().map_err(|error| error.to_string())?;
            let store = &self.capability_store;
            let status = store.acknowledge_notice(CLI_BOT_OWNER_AUDIENCE_ID, acknowledgement, None, false);
            Ok(status.map_err(|error| error.to_string())?.to_value())
        })
    }

    /// Clears a paired device's answer to the Bot access notice.
    pub fn revoke_bot_notice_audience(
        &self,
        device_id: &str,
    ) -> Result<bool, aiden_bots::capability::shared::CapabilityError> {
        self.capability_store.initialize()?;
        self.capability_store.revoke_notice_audience(device_id)
    }

    /// What waits for the person's answer, oldest first, as every app shows it.
    fn shown_approvals(&self, bot_id: Option<&str>) -> Vec<Value> {
        if !self.is_durable_active() {
            return Vec::new();
        }
        let waiting = self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner);
        let mut asked: Vec<&PendingBotApproval> =
            waiting.values().filter(|wait| bot_id.is_none_or(|bot_id| wait.prompt.bot_id == bot_id)).collect();
        asked.sort_by_key(|wait| (wait.created_at, wait.prompt.wait_id.clone()));
        asked.into_iter().map(|wait| public_bot_approval_prompt(&wait.prompt).to_value()).collect()
    }

    /// Answers what waits as `wait_id`. False if nothing does any more.
    pub(in crate::serve_startup) fn answer_approval(&self, wait_id: &str, allow: bool) -> bool {
        let wait = self.pending_approvals.lock().unwrap_or_else(PoisonError::into_inner).remove(wait_id);
        let answer = wait.and_then(|wait| wait.responder.lock().unwrap_or_else(PoisonError::into_inner).take());
        answer.is_some_and(|answer| answer.send(allow).is_ok())
    }

    /// Executes a `bots <subcommand>` control operation.
    pub async fn command(self: &Arc<Self>, args: &[String]) -> Result<Value, String> {
        let action = args.first().map_or("list", String::as_str);
        let id = args.get(1).map(String::as_str).filter(|id| !id.is_empty());
        let input = args.get(2).map(String::as_str).filter(|input| !input.is_empty());
        let bot = |usage: &str| id.ok_or_else(|| usage.to_owned());
        let request = || match (id, input) {
            (Some(bot_id), Some(request_id)) if self.is_durable_active() => Ok((bot_id, request_id)),
            _ => Err(REQUEST_NEEDED.to_owned()),
        };
        match action {
            "enable-durable" => self.enable_durable().await,
            "session" if !self.is_durable_active() => {
                Err("Run bots enable-durable, then restart the daemon.".to_owned())
            }
            "session" => self.durable_session_snapshot(bot("Usage: bots session <bot-id>")?).await,
            "send" => {
                let bot_id = id.filter(|_| self.is_durable_active()).ok_or_else(|| usage::SEND.to_owned())?;
                self.send_from_file(bot_id, input).await
            }
            "resume" => {
                let (bot_id, request_id) = request()?;
                self.resume_durable(bot_id, Some(request_id)).await
            }
            "dismiss" => {
                let (bot_id, request_id) = request()?;
                self.dismiss_durable(bot_id, Some(request_id)).await
            }
            "stop" | "delete" if !self.is_durable_active() => Err(NOT_DURABLE.to_owned()),
            "stop" => {
                let bot_id = bot("Usage: bots stop <bot-id>")?;
                self.stop_bot_active_turns(bot_id).await;
                Ok(json!({ "botId": bot_id, "stopped": true }))
            }
            "delete" => {
                let bot_id = bot("Usage: bots delete <bot-id>")?;
                self.delete_bot(bot_id).await?;
                Ok(json!({ "botId": bot_id, "deleted": true }))
            }
            "approvals" => Ok(Value::Array(self.shown_approvals(id))),
            "approve" => match (id, input) {
                (Some(wait_id), Some(answer @ ("allow" | "deny"))) if self.is_durable_active() => {
                    Ok(json!(self.answer_approval(wait_id, answer == "allow")))
                }
                _ => Err(usage::APPROVE.to_owned()),
            },
            "list" => printed(&self.with_application(BotApplicationService::list).await?),
            "get" => {
                let bot_id = bot("Usage: bots get <bot-id>")?.to_owned();
                printed(&self.with_application(move |application| application.get(&bot_id)).await?)
            }
            "catalog" => {
                let bot_id = id.map(str::to_owned);
                let ask = move |application: &BotApplicationService| {
                    application.capability_catalog(CLI_BOT_OWNER_AUDIENCE_ID, bot_id.as_deref())
                };
                printed(&self.with_application(ask).await?)
            }
            "notice" => {
                self.with_application(BotApplicationService::initialize).await?;
                let status = blocking_here(|| self.capability_store.notice_status(CLI_BOT_OWNER_AUDIENCE_ID));
                Ok(status.map_err(|error| error.to_string())?.to_value())
            }
            "acknowledge" => {
                let answer = bot(usage::ACKNOWLEDGE)?;
                let answer = serde_json::from_str(answer)
                    .map_err(|_| format!("The acknowledgement is not valid JSON. {}", usage::ACKNOWLEDGE))?;
                self.acknowledge_notice(&answer)
            }
            "create" => self.create_from_file(id).await,
            "update" => {
                let update: BotUpdateInput = require_json_file(id, usage::UPDATE)?;
                printed(&self.with_application(move |application| application.update_bot(&update)).await?)
            }
            "access" => {
                let bot_id = bot(usage::ACCESS)?.to_owned();
                self.bot_access_from_file(bot_id, input).await
            }
            "chat" => {
                let bot_id = bot(usage::CHAT)?.to_owned();
                let raw: Value = require_json_file(input, usage::CHAT)?;
                let chosen = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
                let chat = CreateBotChatInput {
                    audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
                    bot_id,
                    provider_id: chosen("providerId"),
                    model: chosen("model"),
                    chat_id: None,
                    assert_current: None,
                };
                printed(&self.with_application(move |application| application.create_chat(&chat)).await?)
            }
            "chat-access" => {
                let raw = access_file(id, usage::CHAT_ACCESS, &["botId", "chatId", "expectedRevision", "access"])?;
                let (bot_id, chat_id) = (needed(&raw, "botId")?, needed(&raw, "chatId")?);
                let expected = needed(&raw, "expectedRevision")?;
                let access = raw.get("access").cloned().ok_or_else(|| "access is required.".to_owned())?;
                let access: AppChatAccessUpdate =
                    parse_bot_chat_access_update(&access).map_err(|error| error.to_string())?.into();
                let ask = move |application: &BotApplicationService| {
                    application.update_chat_access(CLI_BOT_OWNER_AUDIENCE_ID, &bot_id, &chat_id, &expected, &access)
                };
                printed(&self.with_application(ask).await?)
            }
            "pause" => self.pause_bot(bot("Usage: bots pause <bot-id>")?, BotPauseOrigin::Cli).await,
            "unpause" => self.unpause_bot(bot("Usage: bots unpause <bot-id>")?).await,
            _ => Err(usage::ALL.to_owned()),
        }
    }

    async fn send_from_file(self: &Arc<Self>, bot_id: &str, file: Option<&str>) -> Result<Value, String> {
        let raw: Value = require_json_file(file, usage::SEND)?;
        let obj = raw.as_object().ok_or_else(|| "Bot send payload must be a JSON object.".to_owned())?;
        for key in obj.keys() {
            if !matches!(key.as_str(), "text" | "requestId" | "attachments") {
                return Err(format!("Bot send payload contains unsupported fields ({key})."));
            }
        }
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Bot send requires non-empty text.".to_owned())?;
        let request_id = obj.get("requestId").and_then(Value::as_str);
        if let Some(rid) = request_id
            && (rid.starts_with("routine:") || rid.starts_with("botreply:"))
        {
            return Err("Reserved request id prefix is not allowed for CLI bots send.".to_owned());
        }
        let attachments = obj.get("attachments").and_then(Value::as_array).cloned();
        self.send_durable(bot_id, text, request_id, attachments).await
    }

    async fn create_from_file(&self, file: Option<&str>) -> Result<Value, String> {
        let raw = access_file(file, usage::CREATE, &["bot", "access"])?;
        let bot = raw.get("bot").cloned().ok_or_else(|| usage::CREATE.to_owned())?;
        let bot: BotCreateInput =
            serde_json::from_value(bot).map_err(|error| format!("Invalid Bot configuration: {error}"))?;
        let input = CreateBotApplicationInput {
            audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
            bot_id: None,
            bot,
            preset_id: None,
            source: None,
            access: raw.get("access").map(parse_bot_access_update_value).transpose()?,
            grant_full_web_search: false,
        };
        printed(&self.with_application(move |application| application.create_bot(input)).await?)
    }

    async fn bot_access_from_file(&self, bot_id: String, file: Option<&str>) -> Result<Value, String> {
        if file.is_none() {
            return printed(&self.with_application(move |application| application.bot_access(&bot_id)).await?);
        }
        let raw = access_file(file, usage::ACCESS, &["expectedRevision", "access"])?;
        let access = raw.get("access").ok_or_else(|| "access is required.".to_owned())?;
        let input = UpdateBotAccessInput {
            audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
            bot_id,
            expected_revision: needed(&raw, "expectedRevision")?,
            access: parse_bot_access_update_value(access)?,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
        };
        printed(&self.with_application(move |application| application.update_bot_access(&input)).await?)
    }
}

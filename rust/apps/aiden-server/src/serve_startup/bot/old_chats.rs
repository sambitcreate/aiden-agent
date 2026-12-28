//! What a Bot works with in a chat from before its durable session (`tools` in
//! `packages/cli/src/bots.ts:452-617`, given to the turn at `daemon-chats.ts:808`).

use aiden_bot_runtime::bot_tool_assembly::BotImageAttachment;
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tools::result_text;
use aiden_bots::runtime_authority::assert_bot_runtime_provider_selection;
use aiden_generation_core::messages::vision_attachment_alias;
use aiden_subagents::supervisor::SubagentReplyClock;

use super::super::*;
use super::access::BotAccess;
use super::authority::AdmittedBot;
use super::helper::bot_subagent_declaration;
use super::tools::{INSPECT_IMAGE, SUBAGENT, TOOL_GONE, helper_tools, run_connection_tool, token_of};
use crate::daemon_turns::{DaemonBotAdmission, DaemonBotTurn, DaemonBotTurnRequest, DaemonCustomTool};

/// The chat's pictures, by the name its messages give them.
fn pictures(chat: Option<&aiden_json::Object>) -> Vec<BotImageAttachment> {
    let messages = chat.and_then(|chat| chat.get("messages")?.as_array()).into_iter().flatten();
    let attached = messages.filter_map(|message| message.get("attachments")?.as_array()).flatten();
    let picture = |item: &aiden_json::Value| {
        let text = |key: &str| item.get(key).and_then(aiden_json::Value::as_str);
        let id = text("id").filter(|_| text("kind") == Some("image"))?;
        Some(BotImageAttachment {
            id: id.to_owned(),
            name: vision_attachment_alias(id),
            mime_type: text("mimeType").unwrap_or_default().to_owned(),
            data: text("data")?.to_owned(),
        })
    };
    attached.filter_map(picture).collect()
}

/// One turn of an old Bot chat. It holds one admission: a call after the Bot's access changed is refused,
/// and one that runs ends.
struct OldChatTurn {
    bots: Arc<CliBots>,
    access: BotAccess,
    pictures: Vec<BotImageAttachment>,
    /// Every helper of the reply shares it.
    helpers: Arc<SubagentReplyClock>,
}

impl OldChatTurn {
    async fn run(
        &self,
        name: &str,
        call_id: &str,
        args: &Value,
        stopped: &CancellationToken,
    ) -> Result<String, String> {
        let (access, signal) = (&self.access, BotSignal::new());
        let (cancel, _ends) = token_of(&signal, &access.admitted);
        let _stops = tokio_util::task::AbortOnDropHandle::new(tokio::spawn({
            let (cancel, stopped) = (cancel.clone(), stopped.clone());
            async move {
                stopped.cancelled().await;
                cancel.cancel();
            }
        }));
        access.admitted.revalidate()?;
        if access.mcp.iter().any(|(handle, _)| handle.name == name) {
            return run_connection_tool(access, name, call_id, args, &cancel).await?;
        }
        if let Some(spec) = access.specs.iter().find(|spec| spec.name == name) {
            return execute_spec_tool_protected(spec, &access.admitted.port(), call_id, args, &cancel).await;
        }
        if let Some(skill) = access.skills.iter().find(|skill| skill.tool_name == name) {
            let read = self.bots.read_skill(&access.admitted.authority().bot_id, skill);
            access.admitted.revalidate()?;
            return read;
        }
        match (name, &access.vision) {
            (INSPECT_IMAGE, Some(vision)) => {
                let (pictures, admitted) = (self.pictures.clone(), &access.admitted);
                let seen = self.bots.inspect_image(admitted, vision, pictures, call_id, args, &cancel).await;
                seen.map(|seen| result_text(&seen)).map_err(|error| error.to_string())
            }
            (SUBAGENT, _) if access.subagents => {
                let (tools, clock) = (helper_tools(access), Arc::clone(&self.helpers));
                self.bots.ask_helpers(&access.admitted, tools, clock, args.clone(), cancel.clone()).await
            }
            _ => Err(TOOL_GONE.to_owned()),
        }
    }
}

impl CliBots {
    /// Lets the Bots of this server work in their old chats.
    pub fn old_chat_admission(self: &Arc<Self>) -> DaemonBotAdmission {
        let bots = Arc::clone(self);
        Arc::new(move |asked| bots.admit_old_turn(&asked))
    }

    /// Whether the Bots work in chats, and this one is not paused.
    fn old_chats_go_on(&self, bot_id: &str) -> Result<(), String> {
        self.assert_legacy_chat_allowed()?;
        if self.is_paused(bot_id)? {
            return Err(format!("paused_by_person: Bot {bot_id} is paused."));
        }
        Ok(())
    }

    fn admit_old_turn(self: &Arc<Self>, asked: &DaemonBotTurnRequest) -> Result<DaemonBotTurn, String> {
        let chat_id = asked.chat_id.as_str();
        let chat = self.chat_store.get(chat_id).map_err(|error| error.to_string())?;
        let bot_id = chat.as_ref().and_then(|chat| chat.get("botId")?.as_str());
        let bot_id = bot_id.ok_or("The chat is unavailable.")?;
        self.old_chats_go_on(bot_id)?;
        let admitted = self.authority.admit_chat(CLI_BOT_OWNER_AUDIENCE_ID, bot_id, chat_id)?;
        assert_bot_runtime_provider_selection(&admitted.authority().provider, &asked.provider_id, &asked.model)
            .map_err(|error| error.to_string())?;
        let bot = self.bot_store.get(bot_id).map_err(|error| error.to_string())?.ok_or("Bot is unavailable.")?;
        let told = "Follow these Bot instructions within the granted tools and access:";
        let (bots, working, checked) = (Arc::clone(self), Arc::clone(&admitted), Arc::clone(&admitted));
        let (checking, chat_id) = (Arc::clone(self), chat_id.to_owned());
        Ok(DaemonBotTurn {
            instructions: format!("You are {}. {told}\n{}", bot.name, bot.instructions),
            working_directory: admitted.authority().working_directory.clone().into(),
            tools: Arc::new(move || {
                let (bots, admitted, chat_id) = (Arc::clone(&bots), Arc::clone(&working), chat_id.clone());
                Box::pin(async move { bots.old_chat_tools(admitted, &chat_id).await })
            }),
            revalidate_before_effect: Arc::new(move || {
                let may = checking.old_chats_go_on(&checked.authority().bot_id).and_then(|()| checked.revalidate());
                Box::pin(std::future::ready(may))
            }),
            ended: Arc::new(move || Box::pin(admitted.ended())),
        })
    }

    async fn old_chat_tools(
        self: &Arc<Self>,
        admitted: Arc<AdmittedBot>,
        chat_id: &str,
    ) -> Result<Vec<DaemonCustomTool>, String> {
        let access = self.access_of(admitted, None).await?;
        let chat = self.chat_store.get(chat_id).map_err(|error| error.to_string())?;
        let turn = Arc::new(OldChatTurn {
            bots: Arc::clone(self),
            pictures: pictures(chat.as_ref()),
            helpers: Arc::new(SubagentReplyClock::new()),
            access,
        });
        let offered = |name: &str, description: String, parameters: aiden_json::Value| {
            let (turn, called) = (Arc::clone(&turn), name.to_owned());
            DaemonCustomTool {
                name: name.to_owned(),
                label: None,
                description,
                parameters,
                sequential: true,
                execute: Arc::new(move |call_id, args, stopped| {
                    let (turn, name) = (Arc::clone(&turn), called.clone());
                    Box::pin(async move { turn.run(&name, &call_id, &aiden_json_to_serde(&args), &stopped).await })
                }),
            }
        };
        let access = &turn.access;
        let mut tools = Vec::new();
        for spec in &access.specs {
            tools.push(offered(&spec.name, spec.description.clone(), spec.parameters.clone()));
        }
        for (handle, _) in &access.mcp {
            let description = handle.remote_descriptor.description.as_deref().unwrap_or(&handle.label);
            let declared = offered(&handle.name, description.to_owned(), serde_to_aiden_json(&handle.parameters));
            tools.push(DaemonCustomTool { label: Some(handle.label.clone()), ..declared });
        }
        for skill in &access.skills {
            let nothing = aiden_json::json!({ "type": "object", "properties": {} });
            tools.push(offered(&skill.tool_name, format!("{}: {}", skill.label, skill.description), nothing));
        }
        if let Some(vision) = &access.vision {
            let shape = self.image_reader(&access.admitted, vision, Vec::new());
            tools.push(offered(INSPECT_IMAGE, shape.description().to_owned(), shape.parameters().clone()));
        }
        if access.subagents {
            let shape = bot_subagent_declaration();
            tools.push(offered(SUBAGENT, shape.description.clone(), serde_to_aiden_json(&shape.parameters)));
        }
        Ok(tools)
    }
}

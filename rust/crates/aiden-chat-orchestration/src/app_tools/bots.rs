//! `aiden_bots` (`bot-bridge-tool.ts`): reach Bots from an ordinary chat.
//!
//! A message sent here arrives as a `chat-bridge:` turn: not from the owner, unattended, with the
//! Bot's memory and proposal tools withheld.

use std::sync::Arc;

use aiden_app_proposals::{DetailRow, ProposalKind, ScopeInput, compute_proposal_digest};
use aiden_approvals::coordinator::AbortSignal;
use aiden_core::utf16_len;
use aiden_json::{Value, json};
use aiden_shared::bots::bot_types::{BOT_AVATAR_COLORS, BOT_AVATAR_SHAPES};
use aiden_shared::bots::capabilities::{bot_access_summaries, bot_full_computer_label};
use aiden_tools::seam::ToolSpec;

use super::chats::Privilege;
use super::{Call, Declaration, Outcome, ProposalTurn, Record, answer, outside_answer, schema, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_bots";
/// Its `load_tools` line.
pub const SUMMARY: &str =
    "List, inspect, pause, resume, message, or propose creating Aiden Bots and granting MCP access.";

/// What the tool needs from the app.
pub trait BotBridgePort: Send + Sync {
    /// `{ id, name, description?, paused, accessSummary? }` each.
    fn list(&self, signal: Option<&AbortSignal>) -> Result<Vec<Value>, String>;
    /// The same with `instructionsExcerpt`, `routineCount` and `accessMode`.
    fn inspect(&self, bot_id: &str, routines: bool, signal: Option<&AbortSignal>) -> Result<Option<Value>, String>;
    /// `{ botId, submissionId, queued }`.
    fn message(&self, bot_id: &str, text: &str, signal: Option<&AbortSignal>) -> Result<Value, String>;
    /// `{ botId, paused }`.
    fn set_paused(&self, bot_id: &str, paused: bool, signal: Option<&AbortSignal>) -> Result<Value, String>;
    /// Whether the person already accepted the Full Access notice.
    fn can_offer_full_access(&self) -> Result<bool, String>;
    /// The stored record of a server Bots may use: on, and not limited to some workspaces.
    fn eligible_mcp_server(&self, server_id: &str) -> Result<Option<Value>, String>;
}

struct Tool {
    turn: Arc<ProposalTurn>,
    privilege: Privilege,
    platform: &'static str,
    port: Arc<dyn BotBridgePort>,
}

fn text<'a>(record: &'a Value, name: &str) -> &'a str {
    record.get(name).and_then(Value::as_str).unwrap_or_default()
}

impl Tool {
    /// The Bot a control acts on; a chat with no access controls none.
    fn control<'a>(&self, call: &'a Call<'_>, action: &str) -> Result<&'a str, String> {
        if self.privilege == Privilege::None {
            return Err(format!("Action \"{action}\" on Bots is unavailable from a read-only or no-access chat."));
        }
        call.need("botId", &format!("Provide botId to {action} a Bot."))
    }

    fn run(&self, call: &Call<'_>) -> Outcome {
        let signal = call.signal;
        match call.text("action") {
            Some("list") => Ok(answer(&json!({ "bots": self.port.list(signal)? }))),
            Some("inspect") => {
                let id = call.need("botId", "Provide botId to inspect a Bot.")?;
                let bot = self.port.inspect(id, true, signal)?.ok_or_else(|| missing_bot(id))?;
                Ok(answer(&json!({ "bot": bot })))
            }
            Some("message") => {
                let id = self.control(call, "message")?;
                let words = call.text("text").unwrap_or_default().trim();
                if words.is_empty() {
                    return Err("Provide a non-empty message text.".to_owned());
                }
                Ok(outside_answer(&self.port.message(id, words, signal)?))
            }
            Some(action @ ("pause" | "resume")) => {
                let id = self.control(call, action)?;
                Ok(answer(&self.port.set_paused(id, action == "pause", signal)?))
            }
            Some("propose_create") => self.propose_create(call),
            Some("propose_mcp_grant") => self.propose_grant(call),
            _ => Err("Unsupported aiden_bots action.".to_owned()),
        }
    }

    fn propose_create(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        let filled = |name: &str| call.text(name).map(str::trim).filter(|text| !text.is_empty());
        let name = filled("name").ok_or("Provide a name for the new Bot.")?;
        let instructions = filled("instructions").ok_or("Provide instructions for the new Bot.")?;
        let known = |field: &str, all: &[&str], fallback: &'static str| {
            call.text(field).filter(|value| all.contains(value)).unwrap_or(fallback).to_owned()
        };
        let (web, shell) = (call.flag("enableWebSearch") == Some(true), call.flag("enableShell") == Some(true));
        let payload = |access: &str| {
            Record::default()
                .with("name", name)
                .maybe("description", filled("description"))
                .with("instructions", instructions)
                .with(
                    "avatar",
                    json!({
                        "version": 1,
                        "shape": known("avatarShape", &BOT_AVATAR_SHAPES, "orb"),
                        "color": known("avatarColor", &BOT_AVATAR_COLORS, "sky"),
                    }),
                )
                .with("enableWebSearch", web)
                .with("enableShell", shell)
                .with("accessMode", access)
                .build()
        };
        let offers_full = self.port.can_offer_full_access()?;
        call.check()?;
        let mut access = vec!["Bot home folder"];
        access.extend(web.then_some("Web search"));
        access.extend(shell.then_some("Shell"));
        let access = access.join(", ");

        let mut card = self.turn.draft(
            ProposalKind::BotCreate,
            format!("Create Bot: {name}"),
            format!("Create a new durable Bot \"{name}\" with the selected access scope."),
            payload("custom"),
        );
        card.details = vec![DetailRow::new("Name", name)];
        card.details.extend(filled("description").map(|words| DetailRow::new("Description", words)));
        card.details.push(DetailRow::new("Requested access", access.as_str()));
        let long = instructions.contains('\n') || utf16_len(instructions) > 60;
        card.details.push(DetailRow { multiline: Some(long), ..DetailRow::new("Instructions", instructions) });
        if offers_full {
            card.scope_options = vec![
                ScopeInput {
                    description: Some(format!("Only {access}.")),
                    ..ScopeInput::new("custom", "Minimal custom access", payload("custom"))
                },
                ScopeInput {
                    description: Some(bot_access_summaries(Some(self.platform)).0),
                    ..ScopeInput::new("full", &bot_full_computer_label(Some(self.platform)), payload("full"))
                },
            ];
            card.default_scope_id = Some("custom".to_owned());
        }
        card.approve_label = Some("Create Bot".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id, "name": name })))
    }

    fn propose_grant(&self, call: &Call<'_>) -> Outcome {
        let bot_id = call.need("botId", "Provide botId.")?;
        let server_id = call.need("mcpServerId", "Provide mcpServerId to grant to the Bot.")?;
        self.turn.can_present()?;
        let bot = self.port.inspect(bot_id, false, call.signal)?;
        let server = self.port.eligible_mcp_server(server_id)?;
        call.check()?;
        let bot = bot.ok_or_else(|| missing_bot(bot_id))?;
        let server = server
            .ok_or_else(|| format!("MCP server \"{server_id}\" was not found or is not eligible/enabled for Bots."))?;
        let (bot_name, server_name) = (text(&bot, "name"), text(&server, "name"));
        if text(&bot, "accessMode") == "full" {
            return Ok(answer(&json!({
                "status": "already_covered",
                "message": format!("\"{bot_name}\" already has Full access and can use all enabled MCP servers."),
            })));
        }
        let mut card = self.turn.draft(
            ProposalKind::BotMcpGrant,
            format!("Grant {server_name} to {bot_name}"),
            format!("Allow Bot \"{bot_name}\" to use MCP server \"{server_name}\"."),
            grant_payload(text(&bot, "id"), &server),
        );
        card.details = vec![
            DetailRow::new("Bot", bot_name),
            DetailRow::new("MCP server", server_name),
            DetailRow::mono("Server ID", text(&server, "id")),
            DetailRow::new("Transport", text(&server, "transport")),
        ];
        card.approve_label = Some("Grant Access".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id })))
    }
}

fn missing_bot(id: &str) -> String {
    format!("Bot \"{id}\" was not found.")
}

/// The change a grant card pins: this Bot, and this server exactly as it is configured now.
/// Approving builds it again from the live record and applies the card only when both are equal.
pub fn grant_payload(bot_id: &str, server: &Value) -> Value {
    let filled = |name: &str| Some(text(server, name)).filter(|text| !text.is_empty());
    let digest = |name: &str| {
        let record = server.get(name).filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({}));
        compute_proposal_digest(ProposalKind::BotMcpGrant, &record)
    };
    Record::default()
        .with("botId", bot_id)
        .with("mcpServerId", text(server, "id"))
        .with("expectedTransport", text(server, "transport"))
        .maybe("expectedUrl", filled("url"))
        .maybe("expectedCommand", filled("command"))
        .maybe("expectedArgs", server.get("args").cloned())
        .with("expectedEnvDigest", digest("env"))
        .with("expectedHeadersDigest", digest("headers"))
        .build()
}

/// `createAidenBotsTool`.
pub fn aiden_bots_tool(
    turn: Arc<ProposalTurn>,
    privilege: Privilege,
    platform: &'static str,
    port: Arc<dyn BotBridgePort>,
) -> ToolSpec {
    let state = Tool { turn, privilege, platform, port };
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&["list", "inspect", "message", "pause", "resume", "propose_create", "propose_mcp_grant"]),
        )],
        &[
            ("botId", schema::text(1, 128)),
            ("text", schema::text(1, 4000)),
            ("name", schema::text(1, 80)),
            ("description", schema::short(240)),
            ("instructions", schema::text(1, 8000)),
            ("avatarShape", schema::text(1, 32)),
            ("avatarColor", schema::text(1, 32)),
            ("enableWebSearch", schema::flag()),
            ("enableShell", schema::flag()),
            ("mcpServerId", schema::text(1, 128)),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Manage Aiden Bots",
            description: "List, inspect, pause, resume (explicit approval), or send a message to Aiden Bots (explicit approval); or propose creating a new Bot (defaults to safe Custom minimal access via a 1-click card) or granting an MCP connection to a Custom-access Bot.".to_owned(),
            parameters,
            cancelled: "Bot management request was cancelled.",
        },
        move |call| state.run(call),
    )
}

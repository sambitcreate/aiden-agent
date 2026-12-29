//! Which tools a Bot may use, and which need the person's approval
//! (`main/services/bot-runtime/bot-tool-policy.ts`).

pub use aiden_composio::service_tool::composio_service_call_requires_foreground;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aiden_bots::file_tool_router::BOT_FILE_TOOL_NAMES;
use aiden_bots::ingress::{
    SELF_READOUT_TOOL_NAMES, bot_ingress_allows_tool_with_peer as ingress_bot_ingress_allows_tool_with_peer,
    bot_run_unattended as ingress_bot_run_unattended, bot_turn_attended as ingress_bot_turn_attended, bot_turn_of,
};
use aiden_bots::mcp_inventory::{BotMcpRemoteTool, bot_composio_service_descriptor};
use aiden_bots::open_work::BOT_OPEN_WORK_TOOL;
use aiden_bots::proactive::{BOT_AWAIT_EVENT_TOOL_NAME, BOT_ROUTINE_NO_UPDATE_TOOL_NAME};
use aiden_bots::rules::tool::BOT_LIST_RULES_TOOL_NAME;
use aiden_bots::runtime_authority::{BotRuntimeEffectiveAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::suggest_connection::SUGGEST_CONNECTION_TOOL_NAME;
use aiden_bots::types::{BOT_ROUTINES_TOOL_NAME, UPDATE_BOT_TOOL_NAME};
use aiden_bots::wake_ups::BOT_WAKE_UP_TOOL_NAME;
use aiden_browser::policies::{BROWSER_BOT_OMITTED_TOOLS, is_browser_tool_name};
use aiden_composer_core::ask_user_question::ASK_USER_QUESTION_TOOL_NAME;
use serde_json::Value;
use url::Url;

use crate::bot_execution_scope::bot_execution_scope;
use crate::connector_calendar_policy::calendar_watch_call_allowed;
use crate::contracts::{
    BOT_HANDOFF_TOOL_NAME, BOT_REQUEST_ACCESS_TOOL_NAME, BOT_SIGN_IN_TOOL_NAME, bot_whole_computer_label,
};
use crate::error::BotResult;

/// `WEB_SEARCH_TOOL`.
pub const WEB_SEARCH_TOOL: &str = "web_search";
/// `SUBAGENT_TOOL`.
pub const SUBAGENT_TOOL: &str = "subagent";
/// `ROUTINE_TOOL`.
pub const ROUTINE_TOOL: &str = BOT_ROUTINES_TOOL_NAME;
/// `ROUTINE_NOTES_TOOL`.
pub const ROUTINE_NOTES_TOOL: &str = "routine_notes";
/// `ROUTINE_NO_UPDATE_TOOL`.
pub const ROUTINE_NO_UPDATE_TOOL: &str = BOT_ROUTINE_NO_UPDATE_TOOL_NAME;
/// `AWAIT_EVENT_TOOL`.
pub const AWAIT_EVENT_TOOL: &str = BOT_AWAIT_EVENT_TOOL_NAME;
/// `WAKE_UP_TOOL`.
pub const WAKE_UP_TOOL: &str = BOT_WAKE_UP_TOOL_NAME;
/// `BOT_BROWSER_GATEWAY_TOOL`.
pub const BOT_BROWSER_GATEWAY_TOOL: &str = "browser";
/// `SHARE_IMAGE_TOOL_NAME`.
pub const SHARE_IMAGE_TOOL_NAME: &str = "share_image";
/// `SKILL_TOOL_NAME`.
pub const SKILL_TOOL_NAME: &str = "skill";
/// `INSPECT_IMAGE_TOOL_NAME`.
pub const INSPECT_IMAGE_TOOL_NAME: &str = "inspect_image";
/// `BOT_MESSAGE_TOOL_NAME`.
pub const BOT_MESSAGE_TOOL_NAME: &str = "message_bot";
/// `BOT_WORKSPACE_CHATS_TOOL_NAME`.
pub const BOT_WORKSPACE_CHATS_TOOL_NAME: &str = "workspace_chats";
/// `BOT_PROPOSE_PLAN_TOOL_NAME`.
pub const BOT_PROPOSE_PLAN_TOOL_NAME: &str = "propose_plan";
/// `BOT_PLAN_STEP_TOOL_NAME`.
pub const BOT_PLAN_STEP_TOOL_NAME: &str = "plan_step";
/// `BOT_COMPUTER_TOOL_NAME`.
pub const BOT_COMPUTER_TOOL_NAME: &str = "computer";
/// `BOT_COMPUTER_SHELL_TOOL_NAME`.
pub const BOT_COMPUTER_SHELL_TOOL_NAME: &str = "computer_shell";
/// `BOT_INTRO_REQUEST_PREFIX`.
pub const BOT_INTRO_REQUEST_PREFIX: &str = "intro:";
/// `BOT_CHAT_ENDING_REQUEST_PREFIX`.
pub const BOT_CHAT_ENDING_REQUEST_PREFIX: &str = "routine:chatdone:";

const UNATTENDED_WITHHELD: [&str; 11] = [
    "ask_user_question",
    "routines",
    "subagent",
    "hand_off",
    "sign_in",
    "browser",
    "propose_skill",
    "browser_status",
    "browser_open",
    "browser_navigate",
    "browser_resize",
];
const UNATTENDED_WITHHELD_EXTRA: [&str; 11] = [
    "browser_set_appearance",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_press",
    "browser_scroll",
    "browser_evaluate",
    "browser_wait_for",
    "browser_recording_start",
    "browser_recording_stop",
    "browser_close",
];

fn unattended_withheld(name: &str) -> bool {
    UNATTENDED_WITHHELD.contains(&name) || UNATTENDED_WITHHELD_EXTRA.contains(&name) || name == "browser_recording_stop"
}

/// The authority slice tool policy reads (`BotRuntimeEffectiveAuthority`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotToolAuthority {
    /// `"full"` or `"custom"`.
    pub access_mode: String,
    /// `"full_mac"`, `"scoped"` or `"off"`.
    pub files_mode: String,
    /// Managed Bot home granted.
    pub bot_home: bool,
    /// Shell enabled.
    pub shell_enabled: bool,
    /// Ordinary capability kinds (`web`, `browser`, `computer`, `computer_use`, `schedules`, `subagents`, `tasks`).
    pub other_capabilities: Vec<String>,
    /// Whether a vision provider is bound.
    pub has_vision_provider: bool,
}

impl Default for BotToolAuthority {
    fn default() -> Self {
        Self {
            access_mode: "full".to_owned(),
            files_mode: "full_mac".to_owned(),
            bot_home: false,
            shell_enabled: false,
            other_capabilities: Vec::new(),
            has_vision_provider: false,
        }
    }
}

impl BotToolAuthority {
    /// Adapt a real effective runtime authority.
    pub fn from_runtime(authority: &BotRuntimeEffectiveAuthority) -> Self {
        let files_mode = match authority.files.mode {
            aiden_bots::runtime_authority::BotRuntimeFileAuthorityMode::FullMac => "full_mac",
            aiden_bots::runtime_authority::BotRuntimeFileAuthorityMode::Scoped => "scoped",
            aiden_bots::runtime_authority::BotRuntimeFileAuthorityMode::Off => "off",
        };
        Self {
            access_mode: authority.access_mode.clone(),
            files_mode: files_mode.to_owned(),
            bot_home: authority.files.bot_home,
            shell_enabled: authority.shell.enabled,
            other_capabilities: authority.other_capabilities.iter().map(|entry| entry.kind.clone()).collect(),
            has_vision_provider: authority.vision_provider.is_some(),
        }
    }

    /// Whether an ordinary capability of this kind is granted.
    pub fn has(&self, kind: &str) -> bool {
        self.other_capabilities.iter().any(|entry| entry == kind)
    }
}

type McpToolsFn = Arc<dyn Fn() -> BotResult<BTreeMap<String, BotRuntimeMcpToolAuthority>> + Send + Sync>;
type SkillNamesFn = Arc<dyn Fn() -> BotResult<BTreeSet<String>> + Send + Sync>;
type SkillKeyFn = Arc<dyn Fn(&str) -> BotResult<Option<String>> + Send + Sync>;
type ServerFn = Arc<dyn Fn(&str) -> BotResult<Option<String>> + Send + Sync>;
type DescriptorFn = Arc<dyn Fn(&str) -> BotResult<Option<BotMcpRemoteTool>> + Send + Sync>;

/// Everything the policy needs about one Bot, read fresh for each decision.
#[derive(Clone)]
pub struct BotToolFacts {
    /// Current authority slice.
    pub authority: BotToolAuthority,
    /// Whether the Bot's own model takes images.
    pub supports_images: bool,
    /// Bot folder, Full Mac and approved locations the file tools can reach.
    pub file_locations: usize,
    /// The Bot has its own computer.
    pub has_computer: bool,
    /// Model-facing MCP tool name to its exact grant.
    pub mcp_tools: McpToolsFn,
    /// Model-facing skill tool names.
    pub skill_tool_names: SkillNamesFn,
    /// Internal skill identity for the `skill` tool's name argument.
    pub skill_tool_key_for: Option<SkillKeyFn>,
    /// Live tools/list entry of a granted MCP tool.
    pub mcp_tool_descriptor: Option<DescriptorFn>,
    /// The server a granted MCP tool runs on.
    pub mcp_tool_server: Option<ServerFn>,
}

impl BotToolFacts {
    /// Bare facts with no MCP tools or skills.
    pub fn new(authority: BotToolAuthority, supports_images: bool, file_locations: usize, has_computer: bool) -> Self {
        Self {
            authority,
            supports_images,
            file_locations,
            has_computer,
            mcp_tools: Arc::new(|| Ok(BTreeMap::new())),
            skill_tool_names: Arc::new(|| Ok(BTreeSet::new())),
            skill_tool_key_for: None,
            mcp_tool_descriptor: None,
            mcp_tool_server: None,
        }
    }

    /// Set the MCP grants.
    pub fn with_mcp_tools(mut self, tools: BTreeMap<String, BotRuntimeMcpToolAuthority>) -> Self {
        self.mcp_tools = Arc::new(move || Ok(tools.clone()));
        self
    }

    /// Set the MCP grants closure.
    pub fn with_mcp_tools_fn(mut self, tools: McpToolsFn) -> Self {
        self.mcp_tools = tools;
        self
    }

    /// Set the skill names closure.
    pub fn with_skill_tool_names_fn(mut self, names: SkillNamesFn) -> Self {
        self.skill_tool_names = names;
        self
    }

    /// Set the skill key closure.
    pub fn with_skill_tool_key_for(mut self, key: SkillKeyFn) -> Self {
        self.skill_tool_key_for = Some(key);
        self
    }

    /// Set the live descriptor closure.
    pub fn with_mcp_tool_descriptor(mut self, descriptor: DescriptorFn) -> Self {
        self.mcp_tool_descriptor = Some(descriptor);
        self
    }

    /// Set the closure that names a tool's server.
    pub fn with_mcp_tool_server(mut self, server: ServerFn) -> Self {
        self.mcp_tool_server = Some(server);
        self
    }
}

/// The ingress facts of one input (`botTurnOf`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotTurnFacts {
    /// Another Bot's message or reply.
    pub bot_message: bool,
    /// An input kept from the removed `tg:` channel: never the owner's, never attended.
    pub retired_ingress: bool,
    /// Routine.
    pub routine: bool,
    /// Self-introduction.
    pub intro: bool,
    /// Approved peer.
    pub peer: bool,
    /// A message an ordinary chat sent: unattended, and never the owner's.
    pub chat_bridge: bool,
}

/// The turn being prepared, for offer-time rules (`BotToolTurn`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BotToolTurn {
    /// Another Bot's message or reply.
    pub bot_message: bool,
    /// An input kept from the removed `tg:` channel: never the owner's, never attended.
    pub retired_ingress: bool,
    /// Routine runs get no question or hand-off card.
    pub routine: bool,
    /// Host-owned peer provenance.
    pub peer: bool,
    /// A message an ordinary chat sent: unattended, and never the owner's.
    pub chat_bridge: bool,
    /// Deciding what the chat declares, not whether a call runs.
    pub offer: bool,
}

impl BotToolTurn {
    /// A call that answers `turns`: whatever limits one of them limits the call.
    pub fn of(turns: &[BotTurnFacts], peer_ingress: bool) -> Self {
        Self {
            bot_message: turns.iter().any(|turn| turn.bot_message),
            retired_ingress: turns.iter().any(|turn| turn.retired_ingress),
            routine: turns.iter().any(|turn| turn.routine),
            peer: turns.iter().any(|turn| turn.peer) || peer_ingress,
            chat_bridge: turns.iter().any(|turn| turn.chat_bridge),
            offer: false,
        }
    }
}

/// `botTurnOf`: ingress rules of one input.
pub fn bot_turn_of_request(request_id: Option<&str>) -> BotTurnFacts {
    let facts = bot_turn_of(request_id);
    BotTurnFacts {
        bot_message: facts.bot_message,
        retired_ingress: facts.retired_ingress,
        routine: facts.routine,
        intro: facts.intro,
        peer: facts.peer,
        chat_bridge: facts.chat_bridge,
    }
}

/// `botRunUnattended`.
pub fn bot_run_unattended<S: AsRef<str>>(request_ids: &[Option<S>]) -> bool {
    ingress_bot_run_unattended(request_ids)
}

/// `botTurnAttended`.
pub fn bot_turn_attended<S: AsRef<str>>(request_ids: &[Option<S>]) -> bool {
    ingress_bot_turn_attended(request_ids)
}

/// `botTurnFromDesktop`: every input of the run is a message the person sent from this desktop (the
/// Bot's chat pane or its bubble, which use bare request UUIDs). A connector app from such a run may
/// mount on its own.
pub fn bot_turn_from_desktop<S: AsRef<str>>(request_ids: &[Option<S>]) -> bool {
    let bare_uuid = |id: &str| id.len() == 36 && uuid::Uuid::try_parse(id).is_ok();
    bot_turn_attended(request_ids) && request_ids.iter().all(|id| id.as_ref().is_some_and(|id| bare_uuid(id.as_ref())))
}

/// `botIngressAllowsTool` with explicit ambient peer ingress.
pub fn bot_ingress_allows_tool_with_peer(name: &str, request_ids: &[Option<&str>], peer_ingress: bool) -> bool {
    bot_ingress_allows_tool_with_peer_impl(name, request_ids, peer_ingress)
}

fn bot_ingress_allows_tool_with_peer_impl(name: &str, request_ids: &[Option<&str>], peer_ingress: bool) -> bool {
    ingress_bot_ingress_allows_tool_with_peer(name, request_ids, peer_ingress)
}

/// `botIngressAllowsTool`.
pub fn bot_ingress_allows_tool(name: &str, request_ids: &[Option<&str>]) -> bool {
    bot_ingress_allows_tool_with_peer_impl(name, request_ids, false)
}

/// `botIngressRefusal` with explicit ambient peer ingress.
pub fn bot_ingress_refusal_with_peer(name: &str, request_ids: &[Option<&str>], peer_ingress: bool) -> String {
    aiden_bots::ingress::bot_ingress_refusal_with_peer(name, request_ids, peer_ingress)
}

/// `botIngressRefusal`.
pub fn bot_ingress_refusal(name: &str, request_ids: &[Option<&str>]) -> String {
    aiden_bots::ingress::bot_ingress_refusal(name, request_ids)
}

/// `BotToolVerdict`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotToolVerdict {
    /// Whether the tool may run.
    pub allowed: bool,
    /// Why it was refused.
    pub reason: Option<String>,
}

impl BotToolVerdict {
    /// Allowed.
    pub fn allow() -> Self {
        Self { allowed: true, reason: None }
    }

    /// Refused with a reason.
    pub fn deny(reason: impl Into<String>) -> Self {
        Self { allowed: false, reason: Some(reason.into()) }
    }
}

fn verdict(allowed: bool, reason: &str) -> BotToolVerdict {
    if allowed { BotToolVerdict::allow() } else { BotToolVerdict::deny(reason) }
}

fn has_capability(facts: &BotToolFacts, kind: &str) -> bool {
    facts.authority.has(kind)
}

fn proposes_url_watch(args: Option<&Value>) -> bool {
    let Some(record) = args.and_then(Value::as_object) else { return false };
    let action = record.get("action").and_then(Value::as_str);
    if !matches!(action, Some("propose" | "revise")) {
        return false;
    }
    let Some(trigger) = record.get("trigger").and_then(Value::as_object) else { return false };
    if trigger.get("kind").and_then(Value::as_str) != Some("watch") {
        return false;
    }
    trigger.get("source").and_then(Value::as_object).and_then(|source| source.get("type")).and_then(Value::as_str)
        == Some("url")
}

fn is_composio_descriptor(descriptor: Option<&BotMcpRemoteTool>) -> bool {
    descriptor == Some(&bot_composio_service_descriptor())
}

fn args_action_is(args: Option<&Value>, expected: &str) -> bool {
    args.and_then(Value::as_object).and_then(|object| object.get("action")).and_then(Value::as_str) == Some(expected)
}

/// Whether the Bot may use `name` now (`botToolVerdict`), with ambient peer ingress explicit.
pub async fn bot_tool_verdict_with_peer(
    name: &str,
    facts: &BotToolFacts,
    turn: BotToolTurn,
    args: Option<&Value>,
    peer_ingress: bool,
) -> BotResult<BotToolVerdict> {
    let authority = &facts.authority;
    let peer_turn = turn.peer || (!turn.offer && peer_ingress);
    if name == aiden_bots::ingress::BOT_PEER_TOOL_NAME {
        return Ok(verdict(
            !turn.bot_message && !turn.chat_bridge,
            "Approved-peer messaging is off for a Bot-message or chat-bridged turn.",
        ));
    }
    if name == BOT_WORKSPACE_CHATS_TOOL_NAME {
        if turn.retired_ingress || peer_turn {
            return Ok(BotToolVerdict::deny("Chats in workspaces are off on peer turns."));
        }
        return Ok(verdict(
            !((turn.bot_message || turn.chat_bridge) && args_action_is(args, "start")),
            if turn.chat_bridge && !turn.bot_message {
                "A chat-bridged turn can't start chats."
            } else {
                "A Bot-message turn can't start chats."
            },
        ));
    }
    if peer_turn
        && (unattended_withheld(name)
            || [
                BOT_MESSAGE_TOOL_NAME,
                BOT_REQUEST_ACCESS_TOOL_NAME,
                BOT_PROPOSE_PLAN_TOOL_NAME,
                BOT_PLAN_STEP_TOOL_NAME,
                WAKE_UP_TOOL,
                ROUTINE_NOTES_TOOL,
                ROUTINE_NO_UPDATE_TOOL,
                AWAIT_EVENT_TOOL,
                "bot_memory",
                SUGGEST_CONNECTION_TOOL_NAME,
            ]
            .contains(&name)
            || SELF_READOUT_TOOL_NAMES.contains(&name))
    {
        return Ok(BotToolVerdict::deny(
            "Peer work cannot request person approval, change routines or person memory, sign in, create wake-ups or spawn subagents.",
        ));
    }
    if name == BOT_PROPOSE_PLAN_TOOL_NAME || name == BOT_PLAN_STEP_TOOL_NAME {
        return Ok(verdict(
            !turn.retired_ingress && !turn.routine && !turn.chat_bridge,
            "Plans are off for this Bot turn.",
        ));
    }
    if name == BOT_REQUEST_ACCESS_TOOL_NAME {
        if authority.access_mode != "custom" || authority.files_mode == "full_mac" {
            return Ok(BotToolVerdict::deny(format!("This Bot can already use {}.", bot_whole_computer_label())));
        }
        return Ok(verdict(authority.files_mode == "scoped", "File access is off for this Bot."));
    }
    if name == BOT_MESSAGE_TOOL_NAME {
        return Ok(verdict(
            !turn.retired_ingress && !turn.routine && !turn.chat_bridge,
            "Messaging other Bots is off for this turn.",
        ));
    }
    if (turn.bot_message || turn.chat_bridge) && (unattended_withheld(name) || name == WAKE_UP_TOOL) {
        return Ok(BotToolVerdict::deny("This tool is not available on an unattended bridged turn."));
    }
    if name == INSPECT_IMAGE_TOOL_NAME {
        return Ok(verdict(
            !facts.supports_images && authority.has_vision_provider,
            "Image understanding is off for this Bot.",
        ));
    }
    if name == BOT_OPEN_WORK_TOOL {
        return Ok(verdict(has_capability(facts, "tasks"), "Task tracking is off for this Bot."));
    }
    if name == UPDATE_BOT_TOOL_NAME {
        return Ok(BotToolVerdict::allow());
    }
    if SELF_READOUT_TOOL_NAMES.contains(&name) {
        let what = if name == BOT_LIST_RULES_TOOL_NAME { "Rules" } else { "Usage" };
        return Ok(verdict(
            !turn.bot_message && !turn.retired_ingress && !turn.chat_bridge,
            &format!("{what} readout is unavailable on this Bot turn."),
        ));
    }
    if name == WEB_SEARCH_TOOL {
        return Ok(verdict(has_capability(facts, "web"), "Web search is off for this Bot."));
    }
    if aiden_bots::tool_authority::is_computer_use_capability_tool(name) {
        return Ok(verdict(has_capability(facts, "computer_use"), "Computer Use is off for this Bot."));
    }
    if name == BOT_COMPUTER_TOOL_NAME || name == BOT_COMPUTER_SHELL_TOOL_NAME {
        if !has_capability(facts, "computer") {
            return Ok(BotToolVerdict::deny("The computer is off for this Bot."));
        }
        if !facts.has_computer {
            return Ok(BotToolVerdict::deny("This Bot doesn't have a computer yet."));
        }
        if name == BOT_COMPUTER_TOOL_NAME && !facts.supports_images {
            return Ok(BotToolVerdict::deny(
                "This Bot's model can't see images, so it can't use its computer's screen.",
            ));
        }
        return Ok(BotToolVerdict::allow());
    }
    if name == SUBAGENT_TOOL {
        return Ok(verdict(has_capability(facts, "subagents"), "Subagents are off for this Bot."));
    }
    if BOT_FILE_TOOL_NAMES.contains(&name) {
        return Ok(verdict(facts.file_locations > 0, "File access is off for this Bot."));
    }
    if name == "run_command" {
        return Ok(verdict(authority.shell_enabled, "The shell is off for this Bot."));
    }
    if name == SHARE_IMAGE_TOOL_NAME {
        return Ok(verdict(authority.bot_home, "Sharing images is off for this Bot."));
    }
    if name == ROUTINE_TOOL {
        if !has_capability(facts, "schedules") || turn.retired_ingress || turn.routine {
            return Ok(BotToolVerdict::deny("Routines are off for this Bot turn."));
        }
        if proposes_url_watch(args) && !has_capability(facts, "web") && !has_capability(facts, "browser") {
            return Ok(BotToolVerdict::deny(
                "Watching a web address needs Web search or the Browser in this Bot's access.",
            ));
        }
        return Ok(BotToolVerdict::allow());
    }
    if name == ASK_USER_QUESTION_TOOL_NAME {
        return Ok(verdict(!turn.retired_ingress && !turn.routine, "Questions are off for this Bot."));
    }
    if name == BOT_HANDOFF_TOOL_NAME {
        return Ok(verdict(!turn.retired_ingress && !turn.routine, "Hand-offs are off for this Bot."));
    }
    if name == BOT_SIGN_IN_TOOL_NAME {
        let where_ = has_capability(facts, "browser") || (has_capability(facts, "computer") && facts.has_computer);
        return Ok(verdict(
            where_ && !turn.retired_ingress && !turn.routine,
            "Sign-in needs the Browser or a computer in this Bot's access.",
        ));
    }
    if name == BOT_BROWSER_GATEWAY_TOOL || is_browser_tool_name(name) {
        if BROWSER_BOT_OMITTED_TOOLS.contains(&name) {
            return Ok(BotToolVerdict::deny("A Bot's browser can't run page scripts or record."));
        }
        return Ok(verdict(
            has_capability(facts, "browser") && !turn.retired_ingress && !turn.routine,
            "The browser is off for this Bot.",
        ));
    }
    if name == SUGGEST_CONNECTION_TOOL_NAME {
        return Ok(BotToolVerdict::allow());
    }
    if name == WAKE_UP_TOOL {
        return Ok(verdict(!turn.routine && !turn.retired_ingress, "Wake-ups are off for this Bot turn."));
    }
    if name == ROUTINE_NOTES_TOOL {
        return Ok(BotToolVerdict::allow());
    }
    if name == ROUTINE_NO_UPDATE_TOOL {
        return Ok(verdict(
            (turn.offer || turn.routine) && !turn.peer && !turn.retired_ingress,
            "Quiet routine signals are only for routine runs.",
        ));
    }
    if name == AWAIT_EVENT_TOOL {
        return Ok(verdict(
            !turn.retired_ingress && !turn.peer && !turn.bot_message,
            "Waits are off for this Bot turn.",
        ));
    }
    if name == SKILL_TOOL_NAME {
        let granted = (facts.skill_tool_names)()?;
        if granted.is_empty() {
            return Ok(BotToolVerdict::deny("No skills are enabled for this Bot."));
        }
        let Some(requested) =
            args.and_then(Value::as_object).and_then(|object| object.get("name")).and_then(Value::as_str)
        else {
            return Ok(BotToolVerdict::allow());
        };
        let key = match &facts.skill_tool_key_for {
            Some(lookup) => lookup(requested)?,
            None => None,
        };
        return Ok(verdict(key.is_some_and(|key| granted.contains(&key)), "This skill is not enabled for this Bot."));
    }
    let tools = (facts.mcp_tools)()?;
    if tools.contains_key(name) {
        if let Some(scope) = bot_execution_scope(None)
            && let Some(watch) = &scope.claim.connector_restriction
        {
            let adapter = watch.pointer("/binding/adapter").and_then(Value::as_str).unwrap_or("");
            let raw = match &facts.mcp_tool_descriptor {
                Some(decode) => decode(name)?,
                None => None,
            };
            let granted = tools.get(name);
            if adapter == "composio-calendar-v1" {
                let watch_tools = watch.pointer("/binding/tools").and_then(Value::as_array);
                let fingerprint_matches = watch_tools.is_some_and(|list| {
                    list.iter().any(|tool| {
                        tool.get("exactFingerprint").and_then(Value::as_str)
                            == granted.map(|grant| grant.exact_fingerprint.as_str())
                    })
                });
                if !is_composio_descriptor(raw.as_ref())
                    || !fingerprint_matches
                    || (args.is_some()
                        && !calendar_watch_call_allowed(watch, args.unwrap_or(&Value::Null), crate::error::now_ms()))
                {
                    return Ok(BotToolVerdict::deny(
                        "This Calendar watch permits one verified read of its accepted account, calendar and window.",
                    ));
                }
            } else {
                let Some(raw) = raw.as_ref() else {
                    return Ok(BotToolVerdict::deny(
                        "This watch may read only its accepted mailbox with its verified read operation.",
                    ));
                };
                let mailbox = watch.pointer("/binding/mailbox").and_then(Value::as_str);
                let watch_tools = watch.pointer("/binding/tools").and_then(Value::as_array);
                let fingerprint_matches = watch_tools.is_some_and(|list| {
                    list.iter().any(|tool| {
                        tool.get("exactFingerprint").and_then(Value::as_str)
                            == granted.map(|grant| grant.exact_fingerprint.as_str())
                    })
                });
                if raw.name != "mail_messages_search" || !fingerprint_matches {
                    return Ok(BotToolVerdict::deny(
                        "This watch may read only its accepted mailbox with its verified read operation.",
                    ));
                }
                if let Some(args) = args {
                    let valid = args.as_object().and_then(|object| object.get("mailbox")).and_then(Value::as_str);
                    if valid.is_none() || valid != mailbox {
                        return Ok(BotToolVerdict::deny("This watch cannot switch its accepted mailbox or account."));
                    }
                }
            }
        }
        if (turn.routine || turn.retired_ingress || turn.peer || turn.chat_bridge)
            && let Some(args) = args
            && composio_service_call_requires_foreground(args)
        {
            let raw = match &facts.mcp_tool_descriptor {
                Some(decode) => decode(name)?,
                None => None,
            };
            if is_composio_descriptor(raw.as_ref()) {
                return Ok(BotToolVerdict::deny("Composio connection setup needs the person in the foreground."));
            }
        }
        return Ok(BotToolVerdict::allow());
    }
    Ok(BotToolVerdict::deny("This tool is not available to this Bot."))
}

/// `botToolVerdict`.
pub async fn bot_tool_verdict(
    name: &str,
    facts: &BotToolFacts,
    turn: BotToolTurn,
    args: Option<&Value>,
) -> BotResult<BotToolVerdict> {
    bot_tool_verdict_with_peer(name, facts, turn, args, false).await
}

/// The approval summary when `name` needs the person's approval before it runs, else `None`.
pub async fn bot_tool_approval_summary_with_peer(
    name: &str,
    args: Option<&Value>,
    facts: &BotToolFacts,
    peer_ingress: bool,
) -> BotResult<Option<String>> {
    let _ = peer_ingress;
    if name == SHARE_IMAGE_TOOL_NAME {
        return Ok(Some(aiden_bots::rules::composio::summarize_tool_call(name, args.unwrap_or(&Value::Null))));
    }
    if BOT_FILE_TOOL_NAMES.contains(&name)
        || name == "run_command"
        || name == WEB_SEARCH_TOOL
        || name == BOT_OPEN_WORK_TOOL
        || name == UPDATE_BOT_TOOL_NAME
    {
        return Ok(None);
    }
    if name == BOT_BROWSER_GATEWAY_TOOL || is_browser_tool_name(name) {
        return Ok(None);
    }
    if name == BOT_COMPUTER_TOOL_NAME || name == BOT_COMPUTER_SHELL_TOOL_NAME {
        return Ok(None);
    }
    if let Some(scope) = bot_execution_scope(None)
        && let Some(watch) = &scope.claim.connector_restriction
        && watch.pointer("/binding/adapter").and_then(Value::as_str) == Some("composio-calendar-v1")
        && calendar_watch_call_allowed(watch, args.unwrap_or(&Value::Null), crate::error::now_ms())
    {
        let raw = match &facts.mcp_tool_descriptor {
            Some(decode) => decode(name)?,
            None => None,
        };
        if is_composio_descriptor(raw.as_ref()) {
            return Ok(None);
        }
    }
    let tools = (facts.mcp_tools)()?;
    let Some(grant) = tools.get(name) else { return Ok(None) };
    if grant.effect != "mutating" {
        return Ok(None);
    }
    let raw = match &facts.mcp_tool_descriptor {
        Some(decode) => decode(name)?,
        None => None,
    };
    if is_composio_descriptor(raw.as_ref()) {
        return Ok(Some(aiden_composio::operation_text::composio_approval_summary(args.unwrap_or(&Value::Null))));
    }
    Ok(Some(aiden_bots::rules::composio::summarize_tool_call(name, args.unwrap_or(&Value::Null))))
}

/// `botToolApprovalSummary`.
pub async fn bot_tool_approval_summary(
    name: &str,
    args: Option<&Value>,
    facts: &BotToolFacts,
) -> BotResult<Option<String>> {
    bot_tool_approval_summary_with_peer(name, args, facts, false).await
}

/// `botMcpLiveToolGrantFacts` helper re-export for callers building facts.
pub fn live_tool_grant_facts(live: &BotMcpRemoteTool) -> Option<BotRuntimeMcpToolAuthority> {
    aiden_bots::tool_authority::bot_mcp_live_tool_grant_facts(live)
}

/// A helper building a URL from a string (for tests and callers alike).
pub fn parse_url(value: &str) -> Option<Url> {
    Url::parse(value).ok()
}

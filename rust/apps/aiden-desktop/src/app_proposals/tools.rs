//! Which of the tools that manage Aiden a turn gets (`llm-client.ts`).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_chat_orchestration::app_tools::{
    ProposalTurn, app_window::aiden_window_tool, automation::aiden_propose_automation_tool, bots::aiden_bots_tool,
    chats::Privilege, chats::aiden_manage_chats_tool, git::aiden_git_tool, mcp::aiden_manage_mcp_tool,
    providers::aiden_manage_providers_tool, pull_request::pull_request_tool, skill::aiden_propose_skill_tool,
    studio::create_images_studio_tool, system::aiden_system_proposals_tool, terminal_panel::terminal_panel_tool,
    usage::aiden_usage_tool, voice::VoiceLimits, voice::aiden_voice_tool, workspaces::FolderRules,
    workspaces::aiden_manage_workspaces_tool,
};
use aiden_chat_orchestration::unattended_turn::UnattendedTurn;
use aiden_hooks::HooksToolSurface;
use aiden_json::Value;
use aiden_tools::seam::ToolSpec;
use aiden_tts::{TTS_LIMITS, TTS_MODEL_IDS};

use super::DesktopAppProposals;
use super::host::{DEFAULT_WORKSPACE_ID, text};
use super::ports::{
    AutomationPort, BotPort, ChatPort, ChatUsage, GitPort, MainWindow, McpPort, ProviderPort, PullRequests, SkillPort,
    StudioChat, SystemPort, TerminalPort, VoiceControls, WorkspacePort,
};
use super::turn::AppTurn;
use crate::hosts::settings::hooks_supported;

/// The chat turn the tools are for.
pub struct AppToolsTurn {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    /// The chat's access (`permission` of `llm-client.ts`): "none", "ask" or "full".
    pub permission: String,
    pub folder: Option<PathBuf>,
    /// Someone at this computer's own window asked; a paired device did otherwise.
    pub on_this_computer: bool,
    pub audience: UnattendedTurn,
    /// The turn runs these tools. Otherwise its prompt only names them, which must not take the
    /// running turn's place.
    pub runs: bool,
}

/// The tools that manage Aiden itself, git and pull requests included (`declaresAppTools`). A Bot has
/// its own tools, and a scheduled run gets none: its task's access can be narrower than the
/// workspace access these read.
pub fn build_app_tools(proposals: &Arc<DesktopAppProposals>, turn: AppToolsTurn) -> Vec<Arc<ToolSpec>> {
    if turn.audience.bot || turn.audience.scheduled_run {
        return Vec::new();
    }
    let host = &proposals.host;
    let permission = turn.permission.as_str();
    let privilege = match permission {
        "full" => Privilege::Full,
        "ask" => Privilege::Ask,
        _ => Privilege::None,
    };
    let running =
        AppTurn { on_this_computer: turn.on_this_computer, quick_chat: turn.audience.quick_chat, ..AppTurn::default() };
    let running = Arc::new(running);
    if turn.runs {
        proposals.reviews.begin_turn(&turn.chat_id, &running);
    }
    let folder = turn.folder.filter(|_| permission != "none");
    let (chat_id, workspace_id) = (turn.chat_id.as_str(), turn.workspace_id.as_deref());
    let workspace = workspace_id.and_then(|id| host.workspace(id).ok().flatten());
    let workspace_name = workspace.as_ref().and_then(|workspace| text(workspace, "name"));

    let (shown_in, shown) = (turn.chat_id.clone(), Arc::downgrade(proposals));
    let mut cards = ProposalTurn::new(
        chat_id,
        Arc::clone(&proposals.service),
        Arc::clone(&host.ids),
        Box::new(move |refs| {
            if let Some(proposals) = shown.upgrade() {
                proposals.note_shown(&shown_in, refs);
            }
        }),
    );
    if let Some(id) = workspace_id {
        cards = cards.in_workspace(id, workspace_name);
    }
    let cards = Arc::new(cards);

    let audience = &turn.audience;
    let hooks = hooks_supported()
        && turn.on_this_computer
        && !audience.unattended
        && aiden_hooks::runs_workspace_chat_hooks(&HooksToolSurface {
            usage_source: audience.usage_source.clone(),
            interaction_surface: audience.interaction_surface.clone(),
            bot: audience.bot,
            assistant: audience.assistant,
            ..HooksToolSurface::default()
        });
    let platform = if cfg!(target_os = "macos") { "darwin" } else { "linux" };
    let rules =
        FolderRules { home: Some(host.home.clone()), blocked: vec![host.user_data.clone(), host.config_dir.clone()] };
    let mut specs = vec![
        aiden_window_tool(Arc::new(MainWindow { host: Arc::clone(host) })),
        create_images_studio_tool(Arc::new(StudioChat {
            reviews: Arc::clone(&proposals.reviews),
            turn: Arc::clone(&running),
            chat_id: turn.chat_id.clone(),
        })),
        aiden_manage_mcp_tool(
            Arc::clone(&cards),
            Arc::new(McpPort { host: Arc::clone(host), workspace_id: turn.workspace_id.clone() }),
        ),
        aiden_manage_providers_tool(Arc::clone(&cards), Arc::new(ProviderPort { host: Arc::clone(host) })),
        aiden_manage_chats_tool(
            chat_id,
            workspace_id.unwrap_or(DEFAULT_WORKSPACE_ID),
            privilege,
            Arc::new(ChatPort { host: Arc::clone(host), chat_id: turn.chat_id.clone() }),
        ),
        aiden_manage_workspaces_tool(
            Arc::clone(&cards),
            privilege,
            rules,
            Arc::new(WorkspacePort { host: Arc::clone(host) }),
        ),
    ];
    if host.bots.capabilities.bots {
        let port = Arc::new(BotPort { host: Arc::clone(host), chat_id: turn.chat_id.clone() });
        specs.push(aiden_bots_tool(Arc::clone(&cards), privilege, platform, port));
    }
    specs.extend([
        aiden_propose_skill_tool(
            Arc::clone(&cards),
            folder.is_some(),
            Arc::new(SkillPort { host: Arc::clone(host), folder: folder.clone() }),
        ),
        aiden_propose_automation_tool(
            Arc::clone(&cards),
            folder.is_some(),
            hooks,
            Arc::new(AutomationPort {
                host: Arc::clone(host),
                chat_id: turn.chat_id.clone(),
                workspace_id: turn.workspace_id.clone(),
                folder: folder.clone(),
            }),
        ),
        aiden_voice_tool(
            VoiceLimits {
                models: &TTS_MODEL_IDS,
                delivery_note_max: TTS_LIMITS.delivery_note_max_chars,
                dictation_history: permission != "none",
            },
            Arc::new(VoiceControls { host: Arc::clone(host), chat_id: turn.chat_id.clone() }),
        ),
        aiden_system_proposals_tool(cards, Arc::new(SystemPort { host: Arc::clone(host) })),
    ]);
    // A chat with no workspace has a folder of its own, but no terminals.
    let scratch = workspace.as_ref().is_some_and(|it| it.get("noWorkspace") == Some(&Value::Bool(true)));
    if let Some(id) = workspace_id.filter(|_| folder.is_some() && permission != "read-only" && !scratch) {
        let port = TerminalPort { host: Arc::clone(host), workspace_id: id.to_owned() };
        specs.push(terminal_panel_tool(Arc::new(port)));
    }
    specs.push(aiden_usage_tool(Arc::new(ChatUsage { host: Arc::clone(host), chat_id: turn.chat_id.clone() })));
    if let Some(folder) = folder {
        let can_mutate = permission != "read-only";
        let git =
            GitPort { git: Arc::clone(&proposals.reviews.git), turn: Arc::clone(&running), folder: folder.clone() };
        specs.push(aiden_git_tool(can_mutate, Arc::new(git)));
        let pull_requests = PullRequests::new(folder, Arc::clone(&host.github));
        specs.push(pull_request_tool(can_mutate, audience.unattended, Arc::new(pull_requests)));
    }
    specs.retain(|spec| !audience.excluded_tool_names.contains(&spec.name));
    specs.iter_mut().for_each(|spec| running.guard(spec));
    specs.into_iter().map(Arc::new).collect()
}

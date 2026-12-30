//! Prompt assembly, sections, on-demand tool deferral, memory extension, and frozen turn state.
//!
//! # Wave-2 wiring (`w2-desktop-turns`, `w2-server`)
//!
//! The desktop and server `PromptSource` impls still return a fixed v0.1 sentence. To send the
//! TS prompt, implement [`crate::service::PromptSource::assemble_prompt_with_memory`] with
//! [`assemble_workspace_prompt_with_memory`] (base prompt from the chat's folder, branch and
//! approval mode, then the memory extension LAST) and send `assembly.system_prompt` as the head
//! system message's content. [`ChatPromptAssembly::prompt_sections`] is the context meter's
//! breakdown (`GenerationContextOptions::prompt_sections`), NOT `SystemMessage.sections`: pi
//! renders a system message as its content followed by every section, so putting the memory or
//! skills text there sends it twice. `SystemMessage.sections` carries only the refreshed sections
//! ([`AgentsInstructionRefresher`], [`ChatMcpServersSection`]). Register `assembly.stable_head`
//! with `aiden_generation_core::prompt_cache::StableHeadRegistry` for the 4th Anthropic
//! breakpoint, and journal branch/permission/memory changes through [`plan_chat_turn_state`]
//! rather than a new system prompt.
//!
//! Memory: give the service a `MemoryFactsPort` (`GenerationService::with_memory_facts`) backed by
//! `aiden_memory::MemoryReader::always_on(scope_id, 6)` at `MAIN_MEMORY_BUSY_TIMEOUT_MS`, gated by
//! `aiden_memory::memory_enabled_for_chat`. Return the facts in the reader's order (newest first),
//! which is the order TS `formatAlwaysOnMemory` renders; only `MemoryScope::Workspace` has memory
//! in v0.1.

pub mod assembly;
pub mod assistant;
pub mod design_notes;
pub mod frozen_state;
pub mod head;
pub mod memory_ext;
pub mod on_demand;
pub(crate) mod on_demand_turn;
pub mod sections;
pub mod system;

pub use assembly::{
    ApprovedFactsReader, ChatPromptAssembly, ChatPromptAssemblyInput, ChatPromptBot, PromptExtension,
    PromptModelOptions, PromptSectionsBreakdown, RuntimeContributionSnapshot, WorkspaceChatBasePrompt,
    WorkspaceChatBasePromptInput, assemble_chat_prompt, assemble_workspace_prompt_with_memory,
    build_workspace_chat_base_prompt, extension_skills_prompt, extension_volatile_system_prompt,
    resolve_contribution_snapshot,
};
pub use assistant::{AssistantPromptInput, build_assistant_system_prompt, with_unattended_assistant_contract};
pub use design_notes::{
    CANVAS_STATUS_SECTION, DESIGN_INSPECT_PAGE_DATA_LINE, DESIGN_LIVE_KILL_SWITCH, DESIGN_MD_MAX_BYTES, DESIGN_MD_NAME,
    DESIGN_MODE_KILL_SWITCH, DESIGN_MODE_SECTION, DESIGN_PAGE_INSPECT_NOTE_MAX_PAGES, DESIGN_PAGE_INSPECT_SECTION,
    DESIGN_PAGE_INSPECT_WAIT_MS, DesignAppRootsFn, DesignAppRootsResult, DesignMdFailureStatus, DesignMdInvalidReason,
    DesignMdLintFn, DesignMdOffer, DesignMdOffers, DesignMdReader, DesignMdRootEntry, DesignMdSource, DesignMdState,
    DesignMdSummary, DesignMdTurn, DesignMdTurnDeps, DesignPromptMode, LIMITED_APP_PROMPT_MARKER,
    LIVE_APP_PROMPT_MARKER, LIVE_DESIGN_MD_PROMPT_BULLET, LocatedDesignMd, WrittenPageReport,
    canvas_status_note_if_changed, canvas_status_note_text, canvas_status_notes_in, create_design_md_turn,
    design_inspect_note_text, design_inspect_notes_in, design_live_enabled, design_live_enabled_with,
    design_md_offer_sentence, design_md_status_sentence, design_mode_enabled, design_mode_enabled_with,
    design_mode_prompt_section, is_safe_workspace_relative_path, locate_design_md, with_canvas_status_note,
    with_design_inspect_note, with_design_mode_section, with_journaled_canvas_status_note,
};
pub use frozen_state::{
    CHAT_HEAD_STATE_ENTRY, ChatHeadEntry, ChatStateRecord, ChatTurnState, ChatTurnStatePlan,
    DESIGN_CANVAS_EXTENSION_ID, GOAL_REMINDER_CUSTOM_TYPE, JournaledChatState, MemoryFactRecord,
    STATE_UPDATE_CUSTOM_TYPE, TURN_NOTE_CUSTOM_TYPE, WithoutForgottenFactsSession, chat_head_entry,
    chat_head_journaling, chat_state_record, chat_state_request_messages, chat_state_update_message,
    chat_state_update_text, extension_chat_state, fact_hash, journaled_chat_state, memory_lines, plan_chat_turn_state,
    turn_note_message, with_approved_memory_facts, with_head_chat_state, without_forgotten_facts, without_memory_facts,
};
pub use head::{GitBranchLookup, PromptHeadPlan, WorkspaceHeadTurn, plan_workspace_prompt_head, turn_git_branch};
pub use memory_ext::{
    MEMORY_EXTENSION_ID, MEMORY_SYSTEM_PROMPT, MemoryRecallMatch, RECALL_MEMORY_TOOL_NAME, RecallFn,
    approved_memory_fact_lines, create_memory_extension, create_memory_extension_with, format_always_on_memory,
    format_memory_fact_line, saves_memory, with_memory_guidance,
};
pub use on_demand::{
    AdmittedTool, LOAD_TOOLS_TOOL_NAME, MAX_ON_DEMAND_ROUTING_CHARACTERS, ON_DEMAND_DECLARED_ENTRY,
    ON_DEMAND_TOOL_NAMES, OnDemandLoadNote, OnDemandTools, create_on_demand_tools, declare_on_demand_load_notes,
    declare_on_demand_summary, default_on_demand_tool_names, has_on_demand_load_notes, is_codemode_callable,
    on_demand_catalog_line, on_demand_declared_names, on_demand_tool_summary, on_demand_tools_used,
    partition_codemode_tools, shared_catalog_line,
};
pub use sections::{
    AGENTS_INSTRUCTION_BYTES, AgentsInstructionRefresher, CONNECTORS_WITHHELD_TURN_NOTE, ChatMcpServersSection,
    DiscoverableTool, MAX_JOURNALED_SECTION_BYTES, MCP_SERVERS_SECTION, MCP_SERVERS_SECTION_ENTRY,
    McpServerInstructionSnapshot, McpServersSectionOptions, McpServersSectionRefresher, PROMPT_SECTION_KEY_FILE,
    ToolDiscoveryMetadata, agents_instruction_nonce, chat_prompt_secret, forget_prompt_section_device_keys,
    journaled_mcp_servers_section, mcp_instruction_limits, mcp_servers_section_limits, prompt_section_device_key,
    render_mcp_servers_section, snapshot_mcp_server_instructions, truncate_agents_instructions,
    without_mcp_servers_section,
};
pub use system::{
    BOT_HONESTY_RULES, BROWSER_AGENT_GUIDANCE, BotDefinition, BotManagedWorkspaceResolution,
    BotWorkspacePromptAuthority, COMPUTER_USE_AGENT_GUIDANCE, ChatSystemPromptPermission, ChatSystemPromptWithSections,
    DEVICE_AGENT_GUIDANCE, FOLLOW_PULL_REQUEST_GUIDANCE, PI_CHAT_SYSTEM_PROMPT, PromptSkillResource,
    RESPONSE_FORMAT_GUIDANCE, SUBAGENT_PARENT_SECURITY_GUIDANCE, SkillMetadata, SkillRegistrySnapshot,
    aiden_app_guidance, build_system_prompt, build_system_prompt_with_sections, escape_prompt_text,
    format_available_skills, format_skills_for_system_prompt, with_bot_managed_workspace, with_bot_persona,
    with_bot_runtime_instructions,
};

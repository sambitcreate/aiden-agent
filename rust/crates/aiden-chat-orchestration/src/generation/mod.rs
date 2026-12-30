//! Generation lifecycle modules: start policy, context fitting, emergency outcome copy, and
//! initialization terminal persistence.

pub(crate) mod chat_media;
pub mod context;
pub mod context_pressure_tools;
pub mod emergency_outcome;
pub mod initialization_terminal;
pub mod pi_turn;
mod prompt_cache_window;
pub mod remote_start;
pub mod start;
pub mod turn_prep;

pub use aiden_agent_runtime::media::projection::project_messages_for_model;
pub use aiden_agent_runtime::media::{
    MediaLimitsResolver, OLDER_BROWSER_SCREENSHOT_NOTE, OLDER_COMPUTER_SCREENSHOT_NOTE, OLDER_TOOL_IMAGE_NOTE,
    OLDER_USER_IMAGE_NOTE, SCREENSHOT_TRIM_LIMITS, ScreenshotTrimLimits, omitted_image_note, resolve_media_limits,
    trim_request_media, trim_request_screenshots,
};
pub use context::{
    CONTEXT_CATEGORY_IDS, ChatContextPressure, CompactionListener, ContextBreakdown, ContextBreakdownCategory,
    ContextPromptSectionId, ContextTool, ContextToolDiscovery, DeferredContextCategory, DeferredContextServer,
    GenerationContextCompaction, GenerationContextOptions, GenerationContextTransform, GenerationEmergencyProjection,
    NextContextUsageProjection, PromptCacheConfig, PromptCacheModel, PromptCacheRefresh, PromptCacheRetentionRecord,
    PromptCacheWindow, assert_generation_context_capacity, chat_context_pressure_from_projection,
    compact_generation_context, create_generation_context_transform, create_initial_system_message,
    estimate_context_breakdown, estimate_static_context_tokens, get_current_system_prompt, get_current_tools,
    model_retains_system_updates, project_chat_context_pressure, project_next_context_usage, prompt_cache_ttl_ms,
    prompt_cache_window, render_mcp_servers_section, retained_tail_system_tokens, update_generation_context_options,
    without_agents_instructions, without_mcp_servers_section,
};
pub use context_pressure_tools::{
    MAX_AMBIENT_MCP_TOOLS, ambient_runtime_tool_estimate, ambient_runtime_tool_estimate_for,
};
pub use emergency_outcome::generation_emergency_user_error;
pub use turn_prep::{PiTurnContextPreparation, TurnPreparationOptions};

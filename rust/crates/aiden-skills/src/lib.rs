//! Skills: the one `skill` tool, collision resolution and opaque invocation leases, filesystem
//! discovery, and explicit invocation turns.
//!
//! Ports `main/services/skill-registry-core.ts`, `skill-registry.ts`, `skills-discovery.ts`,
//! `claude-plugin-skill-roots.ts`, `skill-tools.ts`, `skill-invocation-turn.ts` and the renderer's
//! `skill-catalog-workspace.ts`. Skills config lives in `~/.aiden/config.json`; the configured list
//! is read through [`registry::SkillRegistryDependencies::list_configured`], which the desktop and
//! server hosts wire to `aiden_settings_service::ConfigStore::list_skills`.
#![forbid(unsafe_code)]

pub mod core;
pub mod discovery;
pub mod host;
pub mod invocation;
pub mod registry;
pub mod tool;
pub mod workspace;
pub mod workspace_files_touched;
pub mod workspace_gate;

pub use crate::core::{
    CATALOG_ENTRIES, ConfiguredSkill, FORMATTED_INVOCATION_BYTES, INSTRUCTION_BYTES, INVOCATION_ID_CHARACTERS,
    ResolvedSkillCandidate, SAFE_DESCRIPTION_CHARACTERS, SAFE_NAME_CHARACTERS, SKILL_TOOL_NAME, SkillCatalogEntry,
    SkillCatalogProjectionContext, SkillCollision, SkillRegistryCandidate, SkillSource, UNAVAILABLE_REASON_CHARACTERS,
    WorkspacePermission, canonical_skill_identity, configured_skill_candidate, discovered_skill_candidate,
    is_opaque_skill_invocation_id, mint_skill_invocation_id, normalize_safe_skill_text, parse_skill_catalog,
    project_skill_catalog, project_skill_catalog_entry, resolve_skill_candidates, skill_collision_keys, skill_tool_key,
};
pub use crate::discovery::{
    NoSkillDiscoveryHooks, ParsedSkillMd, PluginSearch, PluginSkillRoot, SKILL_DISCOVERY_LIMITS, SkillDiscoveryLimits,
    SkillDiscoveryTestHooks, SkillFrontmatter, claude_plugin_skill_roots, discover_skill_candidates,
    discover_skill_candidates_in, discover_skill_candidates_with_cached_globals,
    discover_skill_candidates_with_cached_globals_in, discover_skills, invalidate_skill_discovery_cache,
    parse_skill_md,
};
pub use crate::host::{
    HostSkills, LiveSkillsGate, SkillHostSources, configured_skill_from_value, discover_candidates,
    registry_workspace_from_value, skills_enabled_from_settings, workspace_ids_from_local,
};
pub use crate::invocation::{
    CONFIGURED_SKILL_LOCATION, CurrentUserMessage, NoSkillAnalytics, PrepareSkillInvocationForAppendInput,
    ResolveFreshSkill, SkillAnalytics, SkillAppendCommit, SkillCommitError, SkillUsedEvent,
    commit_skill_invocation_for_append, format_prepared_skill_invocation, format_skill_invocation,
    prepare_skill_invocation_for_append, prepared_skill_prompt_for_current_turn, require_skill_invocation_workspace,
    skill_used_event,
};
pub use crate::registry::{
    DEFAULT_CACHE_LIMIT, DEFAULT_CACHE_TTL_MS, RegisteredSkill, RegistryWorkspace, SkillRegistry,
    SkillRegistryDependencies, SkillRegistryOptions, SkillRegistrySnapshot, WorkspaceSkillChoice, find_skill_by_name,
    format_available_skills, model_invocable_skills, skill_tool_key_for_name, without_skills, workspace_skill_choices,
    workspace_skill_off,
};
pub use crate::tool::{
    AlwaysEnabled, SkillTool, SkillsEnabledGate, ToggleGate, build_skill_tools, dirname_env_path, make_skill_tool,
    pi_resources_for_skill_snapshot, skill_content,
};
pub use crate::workspace::resolve_skill_catalog_workspace_id;
pub use crate::workspace_gate::{
    WorkspaceAdmission, WorkspaceGateRefusal, WorkspaceMutation, WorkspaceMutationGate, workspace_mutation_gate,
};

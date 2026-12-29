//! Aiden hooks: owner-approved shell commands at agent lifecycle points.
#![forbid(unsafe_code)]

pub mod aliases;
pub mod blocked_prompt;
pub mod config;
pub mod dispatcher;
pub mod handlers;
pub mod hook_signal;
pub mod json_file;
pub mod matcher;
pub mod merge;
pub mod proposal_approval;
pub mod runner;
pub mod script_files;
pub mod service;
pub mod settings;
pub mod skill;
pub mod store;
pub mod surface;
pub mod tool;
pub mod trust_store;
pub mod types;
pub mod workspace_chat;

pub use aliases::{
    aiden_tool_input, aiden_tool_name, claude_tool_input, claude_tool_name, tool_input_file, tool_name_spellings,
};
pub use blocked_prompt::{
    HookBlockedPromptV1, PromptHookBlockStore, bounded_hook_blocked_reason, clear_prompt_hook_block,
    hold_hook_blocked_prompt, hook_blocked_field, is_hook_blocked_prompt, mark_prompt_hook_blocked,
    parse_hook_blocked_prompt, reset_hook_blocked_prompts_for_tests, unhold_hook_blocked_prompt,
};
pub use config::{
    DEFAULT_HOOK_TIMEOUT_SECONDS, HandlerValidation, MAX_AGENT_HOOK_TIMEOUT_SECONDS, MAX_ASYNC_HOOK_TIMEOUT_SECONDS,
    MAX_HOOK_COMMAND_LENGTH, MAX_HOOK_ENV_ALLOW, MAX_HOOK_TIMEOUT_SECONDS, MAX_HOOKS_PER_FILE, ParseHooksOptions,
    ParsedHooksFile, RESERVED_HOOK_ENV_NAMES, ValidateHandlerOptions, clamp_hook_timeout, default_hook_name,
    hook_definition_for, hook_digest, hook_event_scope_problem, hook_scope_id_part, hook_scope_key, hook_scopes_equal,
    hook_scopes_for, is_hook_event, max_hook_timeout_seconds, normalize_hook_scope, normalize_workspace_root,
    parse_hooks_config, parse_hooks_config_text, tool_call_idempotency_key, validate_hook_handler,
};
pub use dispatcher::{
    ActiveHook, AidenHookDispatcher, ClosedFolder, HOOK_ASYNC_CONCURRENCY, HOOK_ASYNC_QUEUE_LIMIT,
    HOOK_RUN_CONCURRENCY, HOOK_RUN_LOG_SIZE, HookDispatcherOptions, HookDispatcherSource, HookHealth, HookRunFn,
    dedupe_hooks, is_inside_hook_run, normalize_hook_payload, with_hook_run_scope,
};
pub use handlers::{HookHandlerDeps, HookHandlers};
pub use hook_signal::HookSignal;
pub use matcher::{
    CompiledHookMatcher, HookMatcherCompileResult, compile_hook_matcher, hook_matcher_matches, matcher_matches_tool,
    matcher_matches_value,
};
pub use merge::{
    HookMergeEntry, MAX_EVENT_CONTEXT_CHARS, MAX_HOOK_CONTEXT_CHARS, hook_may_rewrite_input, merge_hook_results,
    stricter_decision,
};
pub use proposal_approval::{
    HOOK_PROPOSAL_APPROVAL_KIND, HOOK_PROPOSAL_COMMAND_LIMIT, HOOK_PROPOSAL_LABEL_LIMIT, HOOK_PROPOSAL_MATCHER_LIMIT,
    HOOK_PROPOSAL_MAX_ENV_ALLOW, HOOK_PROPOSAL_MAX_SCRIPT_FILES, HOOK_PROPOSAL_MAX_WARNINGS,
    HOOK_PROPOSAL_SCRIPT_FILE_LIMIT, HOOK_PROPOSAL_WARNING_LIMIT, HookProposalAction, HookProposalApprovalDetails,
    HookProposalApprovalHook, is_hook_proposal_approval_details, parse_hook_proposal_approval_details,
    safe_approval_text,
};
pub use runner::{
    HOOK_OUTPUT_LIMIT_BYTES, HookEnvInput, HookHandlerResult, HookRawRun, HookRunInput, ShellRunner, build_hook_env,
    interpret_hook_run, run_hook_command,
};
pub use script_files::{
    HookCommandScan, HookCommandWord, HookScriptFile, HookScriptFileState, HookScriptScan, MAX_HOOK_COMMAND_WORDS,
    MAX_HOOK_SCRIPT_BYTES, MAX_HOOK_SCRIPT_FILES, digest_with_script_files, hook_command_words, hook_script_files,
    hook_script_files_sync, scan_hook_command, unfollowed_commands,
};
pub use service::{
    HOOK_PROPOSAL_TTL_MS, HOOK_SCRIPTS_CHANGED_ERROR, HookChange, HookChangeReason, HookDraft, HookList, HookOrigin,
    HookProposal, HookProposalInput, HookResult, HookService, HookServiceDeps, HookTestResult, HookTestTarget,
    HookWorkspaceFileStatus, MAX_PENDING_HOOK_PROPOSALS, ReadWorkspaceFileFn, hook_fixture_payload,
    recheck_scripts_before_run, summarize_hook,
};
pub use settings::{
    HOOK_DEFAULT_TIMEOUT_SECONDS, HOOK_MAX_COMMAND_LENGTH, HOOK_MAX_MATCHER_LENGTH, HOOK_MAX_NAME_LENGTH,
    HOOK_MAX_TIMEOUT_SECONDS, HOOK_MESSAGES_NOTICE_LINES, HOOKS_CHANGED_CHANNEL, HookMessagesNotice, HookScopeGroup,
    HookStatusColor, HookStatusPresentation, HooksOverview, HooksWorkspaceLabel, group_hooks_by_scope,
    hook_event_description, hook_event_uses_matcher, hook_events_for_scope, hook_matcher_label, hook_messages_notice,
    hook_needs_approval, hook_scope_label, hook_short_digest, hook_status_presentation, hook_switch_available,
    hook_switch_on, is_hooks_overview, parse_hook_timeout_field,
};
pub use store::{
    HookEntryStore, MAX_WORKSPACE_HOOKS_FILE_BYTES, StoredHookEntry, WORKSPACE_HOOKS_FILE, WorkspaceHooksFile,
    listing_definition, read_workspace_hooks_file, read_workspace_hooks_file_sync, stored_entry_listing,
    workspace_file_id_prefix,
};
pub use surface::{
    HookLinesReporter, SubagentStop, SurfaceHookTarget, SurfaceHooks, WorktreeSetupHookInput, WorktreeSetupHookResult,
    bot_hooks_without_folder, bot_surface_hooks, chat_surface_hooks, has_worktree_setup_hooks, hook_ask_text,
    hook_block_text, hook_context_text, hook_lines_for_log, hook_post_tool_additions, hook_stop_continuation,
    hook_tool_payload, hooks_label, observe_bot_routine_hooks, observe_subagent_stop, run_worktree_setup_hooks,
    run_worktree_setup_hooks_with_result,
};
pub use tool::{
    HOOKS_TOOL_LOG_EXCERPT_CHARS, HOOKS_TOOL_MAX_LOG_RECORDS, HOOKS_TOOL_NAME, HooksTool, HooksToolApprovalCard,
    HooksToolApprovalFn, HooksToolApprovalOutcome, HooksToolDeps, HooksToolSurface, hooks_tool_unavailable_reason,
    offers_hooks_tool, runs_workspace_chat_hooks,
};
pub use trust_store::{
    HOOK_FAILURE_LIMIT, HookApprovalRecord, HookFailureEntry, HookTrustState, HookTrustStore, HookTrustVerdict,
    hook_blocks_when_failing, hook_state_key,
};
pub use types::{
    AsyncLinesReporter, HOOK_EVENTS, HookCommandHandler, HookDefinition, HookDispatchContext, HookDispatcher,
    HookEvent, HookListing, HookMatchTarget, HookOutcome, HookPayload, HookPermissionDecision, HookRunRecord,
    HookRunResultKind, HookScope, HookScopeKind, HookScriptCoverage, HookSource, HookStatus, ListingEvent,
    fence_as_data,
};
pub use workspace_chat::{
    HOOK_CONTEXT_CUSTOM_TYPE, MAX_STOP_HOOK_CONTINUATIONS, MAX_TRACKED_HOOK_SESSIONS, PreToolUseHookResult,
    PromptIntakeMessage, RunInputContexts, ScreenedPrompt, WorkspaceChatHookOptions, WorkspaceChatHookTarget,
    WorkspaceChatHooks, end_workspace_chat_session, hook_check_failed, hook_context_message, hook_dispatch_failure,
    hook_notice_lines, hook_stop_message, hook_turn_context_text, mark_workspace_chat_compacted,
    mark_workspace_chat_session_started, pre_compact_summary_instructions, prompt_blocked_message,
    reset_workspace_chat_sessions_for_tests, run_prompt_intake_hooks, screen_run_input_with_hooks,
    workspace_chat_hook_cwd, workspace_chat_hook_scopes, workspace_chat_session_start_source,
};

//! Bot plans domain: `main/services/bot-plans/*`.

pub mod authority;
pub mod coverage;
pub mod domain;
pub mod lifecycle;
pub mod model;
#[allow(clippy::module_inception, reason = "the TS file is plans.ts and the module path is already bot-plans")]
pub mod plans;
pub mod ports;
pub mod runtime;
pub mod store;
pub mod support;
pub mod validate;

pub use authority::{BotPlanAuthority, BotPlanAuthorityDeps, bot_plan_binding_revision, create_bot_plan_authority};
pub use coverage::{BotPlanCoverCheck, bot_plan_covered_items};
pub use domain::{
    AccessMode, ActionSurface, ApprovedRoot, BotAccessAlways, BotAccessResolution, BotAccessTargetDeps, BotAdmission,
    BotAuthoritySnapshot, BotClassifiableAction, BotFileToolLocation, BotRunAccessPort, BotToolCall, BotToolFacts,
    COMPUTER_USE_TOOL_NAME, ChatPolicy, ConnectionAuthority, FileAuthority, FileScopeAuthority, FilesMode,
    ManagedHomeAuthority, McpAnnotations, McpDescriptorFn, McpToolDescriptor, McpToolGrant, McpToolsFn,
    OtherCapabilityAuthority, PlanRunAccess, PolicyRevision, ProviderAuthority, RefusedAlwaysReason, RefusedReason,
    RunAccessGrant, RunAccessLocation, RunAccessOwner, RunAccessOwnerKind, ShellAuthority, SkillAuthority,
    SkillToolNamesFn, ToolEffect, WorkspaceIncarnation, bot_run_unattended, covered_by_bot_locations,
    describe_mcp_action, is_path_inside, resolve_bot_access_target,
};
pub use lifecycle::{
    BotPlanEndReason, BotPlanLifecycle, BotPlanLifecycleDeps, BotPlanRunEndPort, BotSessionKind, BotSessionState,
    create_bot_plan_lifecycle,
};
pub use model::{
    AccessIdentity, BOT_PLAN_ENDED_SHOWN_MS, BOT_PLAN_LIMITS, BOT_PLAN_MAX_MS, BOT_PLAN_STEP_TOOL_NAME,
    BOT_PROPOSE_PLAN_TOOL_NAME, BOT_REQUEST_ACCESS_TOOL_NAME, BOT_RUN_ACCESS_LOCATION_ID,
    BOT_RUN_ACCESS_LOCATION_LABEL, BOT_RUN_SAVED_LOCATION_ID, BOT_RUN_SAVED_LOCATION_LABEL, BOT_WHOLE_MAC_REQUEST,
    BotAccessAuthorization, BotAccessChoice, BotAccessTarget, BotPlanAuthorization, BotPlanDecision,
    BotPlanEndedStatus, BotPlanFileScopeView, BotPlanItem, BotPlanItemView, BotPlanLimits, BotPlanProposal,
    BotPlanRecordStatus, BotPlanRuleRef, BotPlanStatus, BotPlanStepStatus, BotPlanStepView, BotPlanTool,
    BotPlanValidation, BotPlanView, PlanFileAccess, bot_access_authorization_of, bot_plan_item_view, bot_plan_progress,
    bot_session_directory, is_path_safe_bot_id, parse_bot_plan_response,
};
pub use plans::{
    BOT_PLANS_FILE, BotAdmitOutcome, BotPlanPermit, BotPlanRequest, BotPlanRequestResult, BotPlanRespondOutcome,
    BotPlanStepMark, BotPlanStepOutcome, BotPlans, BotPlansOptions, ChangeSubscription, StartedEffect,
    create_bot_plans,
};
pub use ports::{
    BotPlanAccessPort, BotPlanAuthorization as BotPlanAuthorizationPort, BotPlanBotTurnPort, PlanAccessGrant,
    PlanScope, WaitingAnnouncement,
};
pub use runtime::{PlanError, PlanSignal, Task};
pub use store::{
    BOT_PLAN_FILE_VERSION, BOT_PLAN_HISTORY_MAX, BotPlanFile, BotPlanReceipt, BotPlanRecord, PlanReservation,
    is_bot_plan_proposal, parse_bot_plan_file,
};
pub use support::{is_payment_host, parse_site_host, sha256_hex};
pub use validate::{
    BotPlanValidationContext, bot_plan_proposal_fingerprint, bot_plan_rule_fingerprint, validate_bot_plan_proposal,
};

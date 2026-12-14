//! Foreground V2 authority admission, synchronous snapshot preparation, and rollback-safe
//! persistence bridge (1:1 port of `main/services/subagents/subagent-foreground-persistence-v2.ts`).

use std::collections::HashMap;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2, SubagentMcpScopeV2,
    create_subagent_authority_v2,
};
use crate::contracts::{SubagentRequestedCapabilities, SubagentTaskRequest};
use crate::control_v2::{SubagentControlHooks, SubagentControlMainV2, SubagentControlRegistration};
use crate::network_budget_v2::SubagentNetworkBudgetV2;
use crate::run_store_v2::{SubagentPrivateRunManifestV2, SubagentRunStoreSelection};
use crate::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV1,
    SubagentRunSnapshotV2, SubagentRunStateV2, project_subagent_run_snapshot_to_v1,
};

pub const DEFAULT_CUMULATIVE_SUBAGENT_TOKEN_BUDGET: u64 = 4_000_000;
pub const MAX_CUMULATIVE_SUBAGENT_TOKEN_BUDGET: u64 = 10_000_000;
pub const DEFAULT_FOREGROUND_MAX_TURNS: u32 = 24;
pub const MAX_TREE_TURNS_BUDGET: u32 = 256;

/// `cumulativeSubagentTokenBudget`: 4x one-request context window capped at 10,000,000,
/// or 4,000,000 when unknown.
pub fn cumulative_subagent_token_budget(context_window: Option<u64>) -> u64 {
    match context_window {
        None | Some(0) => DEFAULT_CUMULATIVE_SUBAGENT_TOKEN_BUDGET,
        Some(w) => w.saturating_mul(4).min(MAX_CUMULATIVE_SUBAGENT_TOKEN_BUDGET),
    }
}

fn sha256_hex(input: &str) -> String {
    Sha256::digest(input.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone)]
pub struct ForegroundWorkspaceMeta {
    pub id: String,
    pub folder_path: String,
    pub permission: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct ForegroundModelMeta {
    pub provider_id: String,
    pub model_id: String,
    pub context_window: Option<u64>,
    pub thinking_level: String,
}

#[derive(Debug, Clone)]
pub struct PrepareForegroundRunInput {
    pub run_id: String,
    pub group_id: String,
    pub child_id: String,
    pub task: SubagentTaskRequest,
    pub requested_capabilities: Option<SubagentRequestedCapabilities>,
    pub context_mode: SubagentContextModeV2,
    pub context_revision: String,
    pub deadline_ms: u64,
    pub child_model_override: Option<ForegroundModelMeta>,
}

/// TS `prepareRun({ implicitImplementerWrite, implicitImplementerShell })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ForegroundImplicitImplementer {
    pub write: bool,
    pub shell: bool,
}

/// The provider half of TS `ResolvedModelRuntime` (the fields `scheduledProviderFingerprint`
/// binds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForegroundProviderIdentity {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: String,
    pub needs_key: bool,
    pub deployment: Option<String>,
    pub is_builtin: bool,
}

/// The model half of TS `ResolvedModelRuntime` (the fields `modelFingerprint` binds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForegroundModelIdentity {
    /// `runtime.model.provider`.
    pub provider: String,
    pub id: String,
    pub api: String,
    pub base_url: Option<String>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
}

/// TS `ResolvedModelRuntime` identity: what a V2 grant's provider and model fingerprints bind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForegroundRuntimeIdentity {
    pub provider: ForegroundProviderIdentity,
    pub model: ForegroundModelIdentity,
}

impl ForegroundRuntimeIdentity {
    /// The identity of a runtime known only by its provider and model ids (no live provider
    /// record): every bound field still comes from the ids, so two different pairs never share
    /// a fingerprint.
    pub fn from_ids(provider_id: &str, model_id: &str, context_window: Option<u64>) -> Self {
        Self {
            provider: ForegroundProviderIdentity {
                id: provider_id.to_owned(),
                kind: provider_id.to_owned(),
                label: provider_id.to_owned(),
                base_url: String::new(),
                needs_key: false,
                deployment: None,
                is_builtin: false,
            },
            model: ForegroundModelIdentity {
                provider: provider_id.to_owned(),
                id: model_id.to_owned(),
                api: String::new(),
                base_url: None,
                context_window,
                max_tokens: None,
            },
        }
    }

    /// TS `scheduledProviderFingerprint(runtime.provider)`.
    pub fn provider_fingerprint(&self) -> String {
        let p = &self.provider;
        sha256_hex(
            &serde_json::json!({
                "id": p.id,
                "kind": p.kind,
                "label": p.label,
                "baseUrl": p.base_url,
                "needsKey": p.needs_key,
                "deployment": p.deployment,
                "isBuiltin": p.is_builtin,
            })
            .to_string(),
        )
    }

    /// TS `modelFingerprint(runtime)` (subagent-foreground-persistence-v2.ts).
    pub fn model_fingerprint(&self) -> String {
        let m = &self.model;
        sha256_hex(
            &serde_json::json!({
                "provider": self.provider_fingerprint(),
                "id": m.id,
                "api": m.api,
                "providerId": m.provider,
                "baseUrl": m.base_url,
                "contextWindow": m.context_window,
                "maxTokens": m.max_tokens,
            })
            .to_string(),
        )
    }

    /// TS `provider.deployment === "local"`.
    pub fn is_local(&self) -> bool {
        self.provider.deployment.as_deref() == Some("local")
    }
}

/// TS `prepareRun` inputs beyond [`PrepareForegroundRunInput`].
#[derive(Clone, Default)]
pub struct ForegroundPrepareOptions {
    /// TS `implicitImplementerWrite` / `implicitImplementerShell`.
    pub implicit: ForegroundImplicitImplementer,
    /// TS `parentAuthority`: the exact live depth-1 grant a depth-2 child is minted from.
    pub parent_authority: Option<SubagentAuthorityV2>,
    /// TS `childModel.runtime`: the per-child model's provider and model identity. The child's
    /// effort comes from `child_model_override.thinking_level`; with an override and no runtime
    /// the identity is derived from the override's ids.
    pub child_runtime: Option<ForegroundRuntimeIdentity>,
    /// TS `authorityWorkspaceOverride`: the revision of the run's effective (worktree or lane)
    /// workspace.
    pub workspace_revision_override: Option<String>,
    /// TS `workflowMeta !== undefined`: a pipeline stage (non-implementer stages are read-only).
    pub workflow_stage: bool,
    /// TS `value.stop`: the control plane's stop for this run.
    pub stop: Option<Arc<dyn Fn() + Send + Sync>>,
    /// TS control registration `onSnapshot` for a `stopped` transition (the host applies it to its
    /// projector and settles the durable write).
    pub on_stopped_snapshot: Option<Arc<dyn Fn(SubagentRunSnapshotV2) + Send + Sync>>,
}

/// TS `prepared.complete()`'s answer: whether the control plane stopped the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundRunCompletion {
    Stopped,
    Accepted,
}

/// TS `currentWorkspace(parent.workspaceId)` + `subagentWorkspaceRevisionV2`: the live revision of
/// a nested child's parent workspace (its effective worktree when it has one), `None` when the
/// workspace is gone. An `Err` is a failed `validateWorkspace`.
pub type ForegroundParentWorkspaceRevisionFn = Arc<
    dyn Fn(
            SubagentAuthorityV2,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<String>, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct PreparedForegroundRun {
    pub run_id: String,
    pub authority: Option<SubagentAuthorityV2>,
    pub manifest: Option<SubagentPrivateRunManifestV2>,
    pub has_workspace_write_approval: bool,
    pub has_shell_approval: bool,
    pub has_mcp_mutation_approval: bool,
    pub network_budget: Arc<SubagentNetworkBudgetV2>,
}

impl std::fmt::Debug for PreparedForegroundRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedForegroundRun")
            .field("run_id", &self.run_id)
            .field("authority", &self.authority)
            .field("has_workspace_write_approval", &self.has_workspace_write_approval)
            .field("has_shell_approval", &self.has_shell_approval)
            .field("has_mcp_mutation_approval", &self.has_mcp_mutation_approval)
            .finish_non_exhaustive()
    }
}

/// TS `authorities` / `revokedRuns` / `networkBudgets` / `implementerShellGrants`: the live,
/// synchronously readable grant state brokers consult on every call.
#[derive(Default)]
struct LiveGrantState {
    authorities: HashMap<String, SubagentAuthorityV2>,
    revoked: std::collections::HashSet<String>,
    network: SubagentNetworkBudgetV2,
    implementer_shell_grants: HashMap<String, Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>>,
}

const FOREGROUND_MAX_TOOL_CALLS: u32 = 64;
/// TS `Math.max(MAX_SUBAGENT_SUMMARY_CHARS, MAX_SUBAGENT_CHILD_OUTPUT_CHARS)`.
const FOREGROUND_MAX_OUTPUT_CHARS: u32 = 120_000;
/// TS `MAX_SUBAGENT_LAUNCHES_PER_GENERATION`.
const FOREGROUND_MAX_LAUNCHES: u32 = 8;
/// TS `MAX_QUEUED_SUBAGENT_CHILDREN`.
const FOREGROUND_MAX_QUEUED: u32 = 32;

fn safe_prefixed_id(
    prefix: &str,
    random_uuid: &(dyn Fn() -> String + Send + Sync),
    what: &str,
) -> Result<String, String> {
    for _ in 0..128 {
        let candidate = format!("{prefix}-{}", random_uuid());
        if crate::safe_text::is_safe_subagent_identifier(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("Could not allocate a safe subagent {what} identity."))
}

/// TS `revokeAuthority(runId)` + `approvals.cancelRun(runId)`.
fn revoke_live_run(
    live: &std::sync::Mutex<LiveGrantState>,
    approvals: &std::sync::Mutex<crate::approval_v2::SubagentApprovalLedgerV2>,
    run_id: &str,
) {
    {
        let mut live = live.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        live.revoked.insert(run_id.to_owned());
        if let Some(authority) = live.authorities.get(run_id).cloned() {
            live.network.release(&authority);
        }
    }
    approvals.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cancel_run(run_id);
}

/// TS `safeTreeId()`: `tree-` + the first 32 hex of `sha256(JSON.stringify(generationId))`,
/// retried with `[generationId, attempt]` when the digest happens to look like private text.
pub fn foreground_subagent_tree_id(generation_id: &str) -> Result<String, String> {
    for attempt in 0..128u32 {
        let value = if attempt == 0 {
            serde_json::Value::String(generation_id.to_owned())
        } else {
            serde_json::json!([generation_id, attempt])
        };
        let candidate = format!("tree-{}", &sha256_hex(&value.to_string())[..32]);
        if crate::safe_text::is_safe_subagent_identifier(&candidate) {
            return Ok(candidate);
        }
    }
    Err("Could not allocate a safe subagent tree identity.".to_owned())
}

pub type ForegroundUpsertObserver =
    Arc<dyn Fn(SubagentRunSnapshot, Option<SubagentPrivateRunManifestV2>) + Send + Sync>;

pub struct ForegroundPersistenceConfig {
    pub selection: SubagentRunStoreSelection,
    pub generation_id: String,
    pub chat_id: String,
    pub workspace: ForegroundWorkspaceMeta,
    pub parent_model: ForegroundModelMeta,
    pub owner_document_id: String,
    pub permission: String,
    pub generation_permission: Option<String>,
    pub write_enabled: bool,
    pub shell_enabled: bool,
    pub shell_binary_available: bool,
    pub web_enabled: bool,
    pub mcp_mutations_enabled: bool,
    pub mcp_mutation_host_available: bool,
    pub has_approval_callback: bool,
    pub mcp_inventory: Vec<SubagentMcpScopeV2>,
    pub control: Option<Arc<SubagentControlMainV2>>,
    pub clock: Option<Arc<dyn Clock>>,
    pub on_upsert: Option<ForegroundUpsertObserver>,
}

struct PreparedEntry {
    authority: SubagentAuthorityV2,
    manifest: SubagentPrivateRunManifestV2,
    turns_reserved: u32,
}

/// TS `structuredOutputStatuses` + `acceptanceStatuses` for one run. Kept behind a synchronous
/// lock so the supervisor's synchronous `complete` hook records them before the terminal write.
#[derive(Default, Clone, Copy)]
struct RunStatuses {
    /// Written onto the manifest only once the run is terminal, beside a digest.
    structured_output: Option<crate::run_store_v2::SubagentStructuredOutputStatus>,
    acceptance: Option<crate::wire::SubagentAcceptanceStatus>,
    /// TS `watchdogStatuses`.
    watchdog: Option<crate::wire::SubagentWatchdogStatus>,
    /// TS `verifyingMilestoneRuns`.
    verifying: bool,
}

/// TS `recordAcceptanceProgress(update)`: the acceptance gate's progress for one foreground run.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubagentAcceptanceProgressUpdate {
    pub milestone: Option<crate::wire::SubagentMilestoneKind>,
    pub acceptance_status: Option<crate::wire::SubagentAcceptanceStatus>,
    pub watchdog_status: Option<crate::wire::SubagentWatchdogStatus>,
}

/// `ForegroundSubagentPersistenceV2`: synchronously admits V2 authority, enforces rollout
/// ceilings and V1 rollback fail-closed rules, prepares V2 snapshots/manifests, and bridges
/// control snapshots.
pub struct ForegroundSubagentPersistenceV2 {
    config: ForegroundPersistenceConfig,
    clock: Arc<dyn Clock>,
    escalations_eligible: bool,
    /// TS `acceptanceGatesEnabled ?? true`.
    acceptance_gates_enabled: bool,
    /// TS `acceptanceReviewerAvailable === true`.
    acceptance_reviewer_available: bool,
    statuses: std::sync::Mutex<HashMap<String, RunStatuses>>,
    prepared: Mutex<HashMap<String, PreparedEntry>>,
    tree_turns_used: Mutex<u32>,
    pending_control_writes: Mutex<Vec<(SubagentRunSnapshot, Option<SubagentPrivateRunManifestV2>)>>,
    /// TS `input.runtime`: the parent turn's model identity (fingerprints, deployment).
    runtime_identity: ForegroundRuntimeIdentity,
    /// TS `input.delegationEnabled`.
    delegation_enabled: bool,
    /// TS `input.randomUUID`.
    random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    /// TS `approvals = new SubagentApprovalLedgerV2(now)` (or the host's shared ledger).
    approvals: Arc<std::sync::Mutex<crate::approval_v2::SubagentApprovalLedgerV2>>,
    /// TS `currentWorkspace` + `validateWorkspace` for nested preparation and dispatch.
    parent_workspace_revision: Option<ForegroundParentWorkspaceRevisionFn>,
    live: Arc<std::sync::Mutex<LiveGrantState>>,
}

impl ForegroundSubagentPersistenceV2 {
    pub fn new(config: ForegroundPersistenceConfig) -> Self {
        let clock = config.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        let runtime_identity = ForegroundRuntimeIdentity::from_ids(
            &config.parent_model.provider_id,
            &config.parent_model.model_id,
            config.parent_model.context_window,
        );
        let ledger_clock = Arc::clone(&clock);
        Self {
            config,
            clock,
            escalations_eligible: false,
            acceptance_gates_enabled: true,
            acceptance_reviewer_available: false,
            statuses: std::sync::Mutex::new(HashMap::new()),
            prepared: Mutex::new(HashMap::new()),
            tree_turns_used: Mutex::new(0),
            pending_control_writes: Mutex::new(Vec::new()),
            runtime_identity,
            delegation_enabled: false,
            random_uuid: Arc::new(|| aiden_core::IdSource::uuid(&aiden_core::RandomIds)),
            approvals: Arc::new(std::sync::Mutex::new(crate::approval_v2::SubagentApprovalLedgerV2::with_clock(
                Arc::new(move || ledger_clock.now_ms()),
            ))),
            parent_workspace_revision: None,
            live: Arc::new(std::sync::Mutex::new(LiveGrantState::default())),
        }
    }

    pub fn with_escalations_eligible(mut self, eligible: bool) -> Self {
        self.escalations_eligible = eligible;
        self
    }

    /// TS `input.runtime`: the parent turn's resolved provider and model, which every inherited
    /// grant's provider and model fingerprints bind.
    pub fn with_runtime_identity(mut self, identity: ForegroundRuntimeIdentity) -> Self {
        self.runtime_identity = identity;
        self
    }

    /// TS `input.delegationEnabled`.
    pub fn with_delegation_enabled(mut self, enabled: bool) -> Self {
        self.delegation_enabled = enabled;
        self
    }

    /// TS `input.randomUUID`.
    pub fn with_random_uuid(mut self, random_uuid: Arc<dyn Fn() -> String + Send + Sync>) -> Self {
        self.random_uuid = random_uuid;
        self
    }

    /// The host's approval ledger, shared with the child brokers this run's grants feed.
    pub fn with_approval_ledger(
        mut self,
        ledger: Arc<std::sync::Mutex<crate::approval_v2::SubagentApprovalLedgerV2>>,
    ) -> Self {
        self.approvals = ledger;
        self
    }

    /// TS `currentWorkspace` + `validateWorkspace`: required to prepare or dispatch a nested child.
    pub fn with_parent_workspace_revision(mut self, revision: ForegroundParentWorkspaceRevisionFn) -> Self {
        self.parent_workspace_revision = Some(revision);
        self
    }

    /// TS `persistence.approvals`: the host-only broker ledger.
    pub fn approvals(&self) -> Arc<std::sync::Mutex<crate::approval_v2::SubagentApprovalLedgerV2>> {
        Arc::clone(&self.approvals)
    }

    /// TS `input.delegationEnabled === true`.
    pub fn delegation_enabled(&self) -> bool {
        self.delegation_enabled
    }

    fn live(&self) -> std::sync::MutexGuard<'_, LiveGrantState> {
        self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// TS `currentAuthority(runId)`: the run's grant, or `None` once it was revoked (stop,
    /// completion, aborted preparation).
    pub fn current_authority(&self, run_id: &str) -> Option<SubagentAuthorityV2> {
        let live = self.live();
        if live.revoked.contains(run_id) {
            return None;
        }
        live.authorities.get(run_id).cloned()
    }

    /// A tool's live grant check for `launched` (the grant its child started with): this
    /// persistence's grant for the run while it is live, `None` once revoked (stop, completion,
    /// aborted preparation); a grant minted elsewhere stays as launched.
    pub fn live_authority_for(&self, launched: &SubagentAuthorityV2) -> Option<SubagentAuthorityV2> {
        let live = self.live();
        if live.revoked.contains(&launched.run_id) {
            return None;
        }
        Some(live.authorities.get(&launched.run_id).cloned().unwrap_or_else(|| launched.clone()))
    }

    /// TS `consumeNetworkOperation(authority)`: one atomic budget shared by every outbound proxy.
    pub fn consume_network_operation(&self, authority: &SubagentAuthorityV2) -> Result<bool, String> {
        self.live().network.consume(authority)
    }

    /// TS broker `parentPermission`: Full only for a Full turn, the stored permission when the turn
    /// has no ceiling of its own, else Ask.
    pub fn broker_parent_permission(&self) -> &str {
        match self.config.generation_permission.as_deref() {
            Some("full") => "full",
            None => self.config.permission.as_str(),
            Some(_) => "ask",
        }
    }

    /// TS `prepareShellApproval` `sharedShellGrant`: an implementer's one run-scoped shell grant,
    /// shared by its shell broker and its acceptance host verifier. Full only when the effective
    /// workspace and the turn are both Full.
    pub fn implementer_shell_grant(
        &self,
        run_id: &str,
        effective_workspace_permission: &str,
    ) -> Option<Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>> {
        let mut live = self.live();
        if live.revoked.contains(run_id) {
            return None;
        }
        if let Some(existing) = live.implementer_shell_grants.get(run_id) {
            return Some(Arc::clone(existing));
        }
        let authority = live.authorities.get(run_id)?.clone();
        let full = effective_workspace_permission == "full"
            && match self.config.generation_permission.as_deref() {
                Some(p) => p == "full",
                None => self.config.permission == "full",
            };
        let permission =
            if full { aiden_approvals::gate::GateAccess::Full } else { aiden_approvals::gate::GateAccess::Ask };
        let clock = Arc::clone(&self.clock);
        let grant = Arc::new(aiden_approvals::subagent_run_grant::SubagentRunGrantV2::with_clock(
            &authority,
            permission,
            None,
            Arc::new(move || clock.now_ms()),
        ));
        live.implementer_shell_grants.insert(run_id.to_owned(), Arc::clone(&grant));
        Some(grant)
    }

    /// TS acceptance host shell `preGrantedShellRunGrant`.
    pub fn shell_grant_for(
        &self,
        run_id: &str,
    ) -> Option<Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>> {
        self.live().implementer_shell_grants.get(run_id).cloned()
    }

    /// TS `revokeAuthority(runId)` + `approvals.cancelRun(runId)`: a stopped run's grant stops
    /// authorizing at once.
    pub fn revoke_run(&self, run_id: &str) {
        revoke_live_run(&self.live, &self.approvals, run_id);
    }

    /// TS `prepared.complete(result)`: revokes the run's grant and reports whether the control
    /// plane stopped it.
    pub async fn complete_run(
        &self,
        run_id: &str,
        result: Option<&crate::contracts::SubagentTaskResult>,
    ) -> ForegroundRunCompletion {
        self.complete(run_id, result);
        match self.config.control.as_ref() {
            Some(control)
                if control.state_for_run(run_id, &self.config.owner_document_id).await
                    == Some(SubagentRunStateV2::Stopped) =>
            {
                ForegroundRunCompletion::Stopped
            }
            _ => ForegroundRunCompletion::Accepted,
        }
    }

    /// TS `acceptanceGatesEnabled` / `acceptanceReviewerAvailable`.
    pub fn with_acceptance(mut self, gates_enabled: bool, reviewer_available: bool) -> Self {
        self.acceptance_gates_enabled = gates_enabled;
        self.acceptance_reviewer_available = reviewer_available;
        self
    }

    pub async fn revalidate_authority(&self, run_id: &str) -> Result<(), String> {
        self.revalidate_run_authority(run_id).await.map(drop)
    }

    /// TS `prepared.revalidateAuthority()`: the run's grant before provider dispatch. A nested
    /// child also needs its exact parent grant still live and the parent workspace unchanged.
    pub async fn revalidate_run_authority(&self, run_id: &str) -> Result<SubagentAuthorityV2, String> {
        let now = self.clock.now_ms();
        let (authority, parent) = {
            let live = self.live();
            let authority = live
                .authorities
                .get(run_id)
                .filter(|a| !live.revoked.contains(run_id) && a.expires_at > now)
                .cloned()
                .ok_or_else(|| "Subagent authority was revoked before provider dispatch.".to_owned())?;
            let parent = match authority.parent_run_id.as_deref() {
                None => None,
                Some(parent_id) => Some(
                    live.authorities
                        .get(parent_id)
                        .filter(|p| !live.revoked.contains(parent_id) && p.expires_at > now)
                        .cloned()
                        .ok_or_else(|| "Nested subagent parent authority was revoked before dispatch.".to_owned())?,
                ),
            };
            (authority, parent)
        };
        if let Some(parent) = parent {
            let Some(revision) = self.parent_workspace_revision.as_ref() else {
                return Err("Nested subagent parent authority was revoked before dispatch.".to_owned());
            };
            let expected = parent.workspace_revision.clone();
            if revision(parent).await?.as_deref() != Some(expected.as_str()) {
                return Err("Nested subagent workspace authority changed before dispatch.".to_owned());
            }
        }
        Ok(authority)
    }

    pub fn selection(&self) -> SubagentRunStoreSelection {
        self.config.selection
    }

    pub async fn prepare_run(&self, input: PrepareForegroundRunInput) -> Result<PreparedForegroundRun, String> {
        self.prepare_run_with_implicit(input, ForegroundImplicitImplementer::default()).await
    }

    /// [`Self::prepare_run`] with TS `implicitImplementerWrite` / `implicitImplementerShell`: a
    /// caller (a custom-agent implementer whose capabilities were filled in by narrowing) marks
    /// write / shell as implicit so they degrade instead of failing closed.
    pub async fn prepare_run_with_implicit(
        &self,
        input: PrepareForegroundRunInput,
        implicit: ForegroundImplicitImplementer,
    ) -> Result<PreparedForegroundRun, String> {
        self.prepare_run_with_options(
            input,
            ForegroundPrepareOptions { implicit, ..ForegroundPrepareOptions::default() },
        )
        .await
    }

    /// TS `prepareRun(value)`: the main-owned authority preflight called before projector or
    /// child construction. Requests the turn cannot grant fail closed; a role's implicit defaults
    /// degrade instead. A `parent_authority` mints one depth-2 grant from that exact live parent.
    pub async fn prepare_run_with_options(
        &self,
        input: PrepareForegroundRunInput,
        options: ForegroundPrepareOptions,
    ) -> Result<PreparedForegroundRun, String> {
        let v2 = self.config.selection == SubagentRunStoreSelection::V2;
        let requested = input.requested_capabilities.clone().unwrap_or(SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: false,
            shell: Some(false),
            delegate: Some(false),
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        });
        let wants_shell = requested.shell == Some(true);
        let wants_delegate = requested.delegate == Some(true);
        let wants_mcp_mutations = requested.mcp_mutations.as_ref().is_some_and(|m| !m.is_empty());
        let is_implementer = input.task.role == SubagentRole::Implementer;
        let parent = options.parent_authority.as_ref();
        if options.workflow_stage && !is_implementer && (requested.workspace_write || wants_shell) {
            return Err(format!(
                "Pipeline stage role \"{}\" cannot request workspaceWrite or shell capabilities.",
                input.task.role.as_str()
            ));
        }
        if is_implementer && wants_delegate {
            return Err("An implementer cannot request delegation.".to_owned());
        }
        if parent.is_some() && wants_delegate {
            return Err("A depth-2 subagent cannot request delegation.".to_owned());
        }
        if wants_delegate && (!self.delegation_enabled || !v2 || parent.is_some()) {
            return Err("Requested subagent delegation capability is unavailable.".to_owned());
        }
        // V1 rollback never mints V2 authority, so the child could only receive read tools.
        if !v2 && is_implementer {
            return Err("The implementer role is unavailable during V1 rollback.".to_owned());
        }
        let implicit_implementer = is_implementer
            && input.task.capabilities.is_none()
            && requested.workspace_read
            && !requested.web
            && requested.mcp.is_empty()
            && !wants_mcp_mutations
            && !wants_delegate;
        let implicit_write = implicit_implementer || options.implicit.write;
        let implicit_shell = implicit_implementer || options.implicit.shell;
        if !v2
            && (!requested.workspace_read
                || requested.workspace_write
                || wants_shell
                || wants_delegate
                || requested.web
                || !requested.mcp.is_empty()
                || wants_mcp_mutations)
        {
            return Err("Requested subagent capabilities are unavailable during V1 rollback.".to_owned());
        }
        let generation_ceiling_ok = |g: Option<&str>| g.is_none_or(|g| g == "ask" || g == "full");
        let permission = self.config.permission.as_str();
        let approval = self.config.has_approval_callback;
        if requested.workspace_write
            && !implicit_write
            && (!self.config.write_enabled
                || !generation_ceiling_ok(self.config.generation_permission.as_deref())
                || (permission != "ask" && permission != "full")
                || !approval)
        {
            return Err("Requested subagent workspace-write capability is unavailable.".to_owned());
        }
        if wants_shell
            && !implicit_shell
            && (!self.config.shell_enabled
                || !generation_ceiling_ok(self.config.generation_permission.as_deref())
                || !self.config.shell_binary_available
                || permission == "none"
                || !approval)
        {
            return Err("Requested subagent shell capability is unavailable.".to_owned());
        }
        if wants_mcp_mutations
            && (!self.config.mcp_mutations_enabled || !self.config.mcp_mutation_host_available || !approval)
        {
            return Err("Requested subagent MCP mutation capability is unavailable.".to_owned());
        }

        if !v2 {
            return Ok(PreparedForegroundRun {
                run_id: input.run_id,
                authority: None,
                manifest: None,
                has_workspace_write_approval: false,
                has_shell_approval: false,
                has_mcp_mutation_approval: false,
                network_budget: Arc::new(SubagentNetworkBudgetV2::new()),
            });
        }

        if let Some(parent) = parent {
            let Some(revision) = self.parent_workspace_revision.as_ref() else {
                return Err("Nested subagent workspace revalidation is unavailable.".to_owned());
            };
            if revision(parent.clone()).await?.as_deref() != Some(parent.workspace_revision.as_str()) {
                return Err("Nested subagent workspace authority changed before preparation.".to_owned());
            }
        }

        let max_turns = input.task.max_turns.unwrap_or(DEFAULT_FOREGROUND_MAX_TURNS);
        {
            let mut used = self.tree_turns_used.lock().await;
            if used.saturating_add(max_turns) > MAX_TREE_TURNS_BUDGET {
                return Err("Subagent generation tree budget exhausted; start a new parent turn with narrower tasks."
                    .to_owned());
            }
            *used += max_turns;
        }
        let authority = match self.prepare_authority(&input, &requested, max_turns, &options) {
            Ok(authority) => authority,
            Err(error) => {
                let mut used = self.tree_turns_used.lock().await;
                *used = used.saturating_sub(max_turns);
                return Err(error);
            }
        };
        let active_model = input.child_model_override.as_ref().unwrap_or(&self.config.parent_model);
        let now = self.clock.now_ms();

        let mut manifest = SubagentPrivateRunManifestV2::v2_native(
            input.run_id.clone(),
            self.config.generation_id.clone(),
            input.child_id.clone(),
            self.config.chat_id.clone(),
            self.config.workspace.id.clone(),
            input.task.task.clone(),
            authority.clone(),
        );
        // TS `outputSchemaDigests.set(runId, subagentOutputSchemaDigest(task.outputSchema))`: the
        // manifest keeps only the digest, never the schema.
        manifest.output_schema_digest =
            input.task.output_schema.as_ref().map(crate::structured_output::subagent_output_schema_digest);
        manifest.acceptance_policy_digest = self.acceptance_policy_digest_for(&input.task, &authority);

        self.prepared.lock().await.insert(
            input.run_id.clone(),
            PreparedEntry { authority: authority.clone(), manifest: manifest.clone(), turns_reserved: max_turns },
        );

        if let Some(control) = self.config.control.as_ref() {
            let initial = SubagentRunSnapshotV2 {
                version: 2,
                run_id: input.run_id.clone(),
                group_id: input.group_id,
                generation_id: self.config.generation_id.clone(),
                child_id: input.child_id,
                chat_id: self.config.chat_id.clone(),
                workspace_id: self.config.workspace.id.clone(),
                revision: 1,
                role: input.task.role,
                label: input.task.label,
                task_preview: input.task.task.chars().take(240).collect(),
                state: SubagentRunStateV2::Queued,
                activity: Some("Waiting for an execution slot".to_owned()),
                started_at: now,
                updated_at: now,
                finished_at: None,
                provider_id: Some(active_model.provider_id.clone()),
                model_id: active_model.model_id.clone(),
                thinking_level: Some(active_model.thinking_level.clone()),
                model_selection: None,
                turns: 0,
                tools: 0,
                tokens: 0,
                milestones: None,
                projection_notices: None,
                latest_text: None,
                terminal_markdown: None,
                error: None,
                warnings: Vec::new(),
                parent_run_id: authority.parent_run_id.clone(),
                retry_of_run_id: None,
                depth: authority.depth,
                execution: authority.execution,
                context: input.context_mode,
                authority_revision: 1,
                worktree_summary: None,
                acceptance_status: None,
                watchdog_status: None,
                agent_name: input.task.agent.clone(),
                usage: None,
                workflow: None,
                can_resume_workflow: None,
            };
            drop(
                control
                    .register(SubagentControlRegistration {
                        snapshot: initial,
                        owner_document_id: self.config.owner_document_id.clone(),
                        hooks: self.control_hooks(&authority.run_id, &options),
                    })
                    .await,
            );
        }

        let caps = &authority.capabilities;
        let has_mcp_mutation = caps.mcp.iter().any(|s| s.tools.iter().any(|t| !t.is_read()));
        Ok(PreparedForegroundRun {
            run_id: input.run_id,
            has_workspace_write_approval: caps.workspace_write && approval,
            has_shell_approval: caps.shell
                && approval
                && self.config.shell_enabled
                && self.config.shell_binary_available,
            has_mcp_mutation_approval: has_mcp_mutation
                && approval
                && self.config.mcp_mutations_enabled
                && self.config.mcp_mutation_host_available,
            authority: Some(authority),
            manifest: Some(manifest),
            network_budget: Arc::new(SubagentNetworkBudgetV2::new()),
        })
    }

    /// TS control registration hooks: revoking approvals revokes the grant; stop reaches the run;
    /// a `stopped` transition reaches the host's projector.
    fn control_hooks(&self, run_id: &str, options: &ForegroundPrepareOptions) -> SubagentControlHooks {
        let live = Arc::clone(&self.live);
        let approvals = Arc::clone(&self.approvals);
        let revoke_id = run_id.to_owned();
        let stop = options.stop.clone();
        let sink = options.on_stopped_snapshot.clone();
        SubagentControlHooks {
            revoke_approvals: Arc::new(move || revoke_live_run(&live, &approvals, &revoke_id)),
            stop: Arc::new(move || {
                if let Some(stop) = stop.as_ref() {
                    stop();
                }
                Ok(())
            }),
            on_snapshot: sink.map(|sink| {
                Arc::new(move |snapshot: SubagentRunSnapshotV2| {
                    if snapshot.state == SubagentRunStateV2::Stopped {
                        sink(snapshot);
                    }
                }) as Arc<dyn Fn(SubagentRunSnapshotV2) + Send + Sync>
            }),
            ..SubagentControlHooks::default()
        }
    }

    /// TS `prepareAuthority(...)`: resolves the run's exact capability set through
    /// `resolveSubagentCapabilitiesV2` and mints its immutable grant (depth 2 from an exact live
    /// parent). Returns the existing grant for an already prepared run.
    fn prepare_authority(
        &self,
        input: &PrepareForegroundRunInput,
        requested: &SubagentRequestedCapabilities,
        max_turns: u32,
        options: &ForegroundPrepareOptions,
    ) -> Result<SubagentAuthorityV2, String> {
        if let Some(existing) = self.live().authorities.get(&input.run_id) {
            return Ok(existing.clone());
        }
        let issued_at = self.clock.now_ms();
        if issued_at < 0 {
            return Err("Invalid subagent authority clock.".to_owned());
        }
        let parent = options.parent_authority.as_ref();
        if let Some(parent) = parent {
            let live = self.live();
            let current = live.authorities.get(&parent.run_id);
            if current.is_none_or(|c| c != parent)
                || live.revoked.contains(&parent.run_id)
                || parent.depth != 1
                || parent.execution != SubagentExecutionModeV2::Foreground
                || !parent.capabilities.delegation
                || parent.expires_at <= issued_at
            {
                return Err("Nested subagent parent authority is stale, revoked, or ineligible.".to_owned());
            }
        }
        let cfg = &self.config;
        let available_mcp: Vec<SubagentMcpScopeV2> = cfg
            .mcp_inventory
            .iter()
            .filter_map(|scope| {
                let tools: Vec<_> =
                    scope.tools.iter().filter(|t| t.is_read() || cfg.mcp_mutations_enabled).cloned().collect();
                (!tools.is_empty()).then(|| SubagentMcpScopeV2 { tools, ..scope.clone() })
            })
            .collect();
        let exact_requested =
            crate::request_capabilities_v2::resolve_requested_subagent_capabilities_v2(requested, &available_mcp)?;
        if let Some(parent) = parent
            && !crate::authority_v2::subagent_capabilities_are_subset_v2(&exact_requested, &parent.capabilities)
        {
            return Err("A nested subagent request cannot widen its parent capability ceiling.".to_owned());
        }
        let generation_permission = cfg.generation_permission.as_deref().unwrap_or(&cfg.permission);
        let generation_writable = generation_permission == "ask" || generation_permission == "full";
        let approval = cfg.has_approval_callback;
        let write_available = cfg.write_enabled
            && generation_writable
            && (cfg.permission == "ask" || cfg.permission == "full")
            && approval;
        let shell_available = cfg.shell_enabled
            && generation_writable
            && cfg.shell_binary_available
            && cfg.permission != "none"
            && approval;
        let available = SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: write_available,
            shell: shell_available,
            web: cfg.web_enabled,
            delegation: self.delegation_enabled,
            mcp: available_mcp.clone(),
        };
        let force_read_only_role = options.workflow_stage && input.task.role != SubagentRole::Implementer;
        let role = if force_read_only_role {
            SubagentCapabilitySetV2 { workspace_write: false, shell: false, ..available.clone() }
        } else {
            available.clone()
        };
        let ceiling = parent.map_or(&available, |p| &p.capabilities);
        let capabilities = crate::authority_v2::resolve_subagent_capabilities_v2(
            &crate::authority_v2::ResolveSubagentCapabilitiesV2Input {
                requested: &exact_requested,
                root: ceiling,
                parent: ceiling,
                role: &role,
                rollout: crate::authority_v2::SubagentRolloutPolicyV2 {
                    background: false,
                    fork: input.context_mode == SubagentContextModeV2::Fork,
                    workspace_write: write_available,
                    shell: shell_available,
                    web: cfg.web_enabled,
                    mcp: !available_mcp.is_empty(),
                    delegation: parent.is_none() && self.delegation_enabled,
                },
                user_grant: &available,
                workspace_permission: &cfg.permission,
                workspace_egress_approval: if approval {
                    crate::authority_v2::WorkspaceEgressApproval::PerCall
                } else {
                    crate::authority_v2::WorkspaceEgressApproval::Unavailable
                },
            },
        )?;
        // Model selection binds only runtime identity and effort. Capabilities above were
        // resolved from the parent grant and are never model-dependent.
        let child_runtime = options.child_runtime.clone().or_else(|| {
            input
                .child_model_override
                .as_ref()
                .map(|m| ForegroundRuntimeIdentity::from_ids(&m.provider_id, &m.model_id, m.context_window))
        });
        let child_thinking = input.child_model_override.as_ref().map(|m| m.thinking_level.clone());
        let (provider_fingerprint, model_fingerprint) = match (&child_runtime, parent) {
            (Some(child), _) => (child.provider_fingerprint(), child.model_fingerprint()),
            (None, Some(p)) => (p.provider_fingerprint.clone(), p.model_fingerprint.clone()),
            (None, None) => (self.runtime_identity.provider_fingerprint(), self.runtime_identity.model_fingerprint()),
        };
        let local = child_runtime.as_ref().unwrap_or(&self.runtime_identity).is_local();
        let deadline_ms = input.deadline_ms;
        let pause_headroom = if parent.is_none() && self.escalations_eligible {
            crate::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS
        } else {
            0
        };
        let own_expiry =
            issued_at.saturating_add(i64::try_from(deadline_ms).unwrap_or(i64::MAX)).saturating_add(pause_headroom);
        let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
            grant_id: safe_prefixed_id("grant", self.random_uuid.as_ref(), "grant")?,
            tree_root_id: match parent {
                Some(p) => p.tree_root_id.clone(),
                None => foreground_subagent_tree_id(&cfg.generation_id)?,
            },
            run_id: input.run_id.clone(),
            parent_run_id: parent.map(|p| p.run_id.clone()),
            depth: if parent.is_some() { 2 } else { 1 },
            authority_revision: 1,
            generation_id: parent.map_or_else(|| cfg.generation_id.clone(), |p| p.generation_id.clone()),
            chat_id: parent.map_or_else(|| cfg.chat_id.clone(), |p| p.chat_id.clone()),
            workspace_id: parent.map_or_else(|| cfg.workspace.id.clone(), |p| p.workspace_id.clone()),
            workspace_revision: match parent {
                Some(p) => p.workspace_revision.clone(),
                None => options
                    .workspace_revision_override
                    .clone()
                    .unwrap_or_else(|| foreground_workspace_revision(&cfg.workspace)),
            },
            owner_document_id: parent.map_or_else(|| cfg.owner_document_id.clone(), |p| p.owner_document_id.clone()),
            provider_fingerprint,
            model_fingerprint,
            context_revision: input.context_revision.clone(),
            execution: parent.map_or(SubagentExecutionModeV2::Foreground, |p| p.execution),
            context: input.context_mode,
            thinking_level: child_thinking
                .or_else(|| parent.map(|p| p.thinking_level.clone()))
                .unwrap_or_else(|| cfg.parent_model.thinking_level.clone()),
            capabilities,
            budgets: SubagentBudgetV2 {
                deadline_ms,
                max_turns: parent.map_or(max_turns, |p| max_turns.min(p.budgets.max_turns)),
                max_tool_calls: FOREGROUND_MAX_TOOL_CALLS,
                max_output_chars: FOREGROUND_MAX_OUTPUT_CHARS,
                // Generation-wide tree allowance stays on the parent runtime: a smaller child must
                // not shrink the shared remaining budget or clamp larger siblings.
                max_tokens: cumulative_subagent_token_budget(cfg.parent_model.context_window),
                max_launches: parent.map_or(FOREGROUND_MAX_LAUNCHES, |p| p.budgets.max_launches),
                max_depth: 2,
                max_active: if local { 1 } else { 2 },
                max_queued: FOREGROUND_MAX_QUEUED,
                max_network_operations: 1,
            },
            expires_at: parent.map_or(own_expiry, |p| p.expires_at.min(own_expiry)),
        })?;
        self.live().authorities.insert(input.run_id.clone(), authority.clone());
        Ok(authority)
    }

    /// TS `prepared.complete(result)`: records the child's structured-output status for the
    /// terminal manifest when the run declared an output schema (or acceptance policy).
    /// (The status lands on the manifest only beside an output-schema or acceptance digest.)
    pub fn complete(&self, run_id: &str, result: Option<&crate::contracts::SubagentTaskResult>) {
        // TS `revokeAuthority(runId); approvals.cancelRun(runId); implementerShellGrants.delete(runId)`.
        self.revoke_run(run_id);
        self.live().implementer_shell_grants.remove(run_id);
        let status = result
            .and_then(|r| r.structured_output_status.as_deref())
            .and_then(|status| serde_json::from_value(serde_json::Value::String(status.to_owned())).ok());
        let mut statuses = self.statuses.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = statuses.entry(run_id.to_owned()).or_default();
        if status.is_some() {
            entry.structured_output = status;
        }
        if let Some(acceptance) = result.and_then(|r| r.acceptance_status) {
            entry.acceptance = Some(acceptance);
        }
    }

    /// TS `recordAcceptance` / `recordAcceptanceProgress({ acceptanceStatus })`.
    pub fn record_acceptance_status(&self, run_id: &str, status: crate::wire::SubagentAcceptanceStatus) {
        self.statuses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(run_id.to_owned())
            .or_default()
            .acceptance = Some(status);
    }

    /// TS `recordAcceptanceProgress`: records the `verifying` milestone and the monotonic
    /// acceptance / watchdog status onto the run's V2 snapshot and manifest (never the
    /// immutable `acceptancePolicyDigest`).
    pub fn record_acceptance_progress(&self, run_id: &str, update: SubagentAcceptanceProgressUpdate) {
        let mut statuses = self.statuses.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = statuses.entry(run_id.to_owned()).or_default();
        if update.milestone == Some(crate::wire::SubagentMilestoneKind::Verifying) {
            entry.verifying = true;
        }
        if let Some(status) = update.acceptance_status {
            entry.acceptance = Some(status);
        }
        if let Some(status) = update.watchdog_status {
            entry.watchdog = Some(status);
        }
    }

    fn run_statuses(&self, run_id: &str) -> RunStatuses {
        self.statuses.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(run_id).copied().unwrap_or_default()
    }

    /// TS `prepareRun`: a depth-1 run whose resolved acceptance policy is active pins its policy
    /// digest on the immutable manifest when the policy is explicit, the host verify shell will be
    /// wired, or an acceptance reviewer is available.
    fn acceptance_policy_digest_for(
        &self,
        task: &crate::contracts::SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> Option<String> {
        let will_wire_host_shell = self.config.shell_enabled
            && self.config.shell_binary_available
            && self.config.has_approval_callback
            && self.config.selection == SubagentRunStoreSelection::V2;
        foreground_acceptance_policy_digest(
            task,
            authority,
            self.acceptance_gates_enabled,
            will_wire_host_shell,
            self.acceptance_reviewer_available,
        )
    }

    pub async fn abort_preparation(&self, run_id: &str) {
        // TS `revokeAuthority(runId); approvals.cancelRun(runId); ... authorities.delete(runId)`.
        self.revoke_run(run_id);
        {
            let mut live = self.live();
            live.authorities.remove(run_id);
            live.implementer_shell_grants.remove(run_id);
        }
        self.statuses.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(run_id);
        if let Some(removed) = self.prepared.lock().await.remove(run_id) {
            let mut used = self.tree_turns_used.lock().await;
            *used = used.saturating_sub(removed.turns_reserved);
        }
        if let Some(control) = self.config.control.as_ref() {
            control.unregister_prepared(run_id, &self.config.owner_document_id).await;
        }
    }

    /// Synchronous projection guard: rejects V2 projection if launch preflight did not resolve
    /// authority.
    pub async fn prepare_snapshot(&self, snapshot: &SubagentRunSnapshotV1) -> Result<(), String> {
        if self.config.selection == SubagentRunStoreSelection::V1 {
            return Ok(());
        }
        let guard = self.prepared.lock().await;
        if !guard.contains_key(&snapshot.run_id) {
            return Err(format!("Subagent V2 authority for '{}' was not resolved before projection.", snapshot.run_id));
        }
        Ok(())
    }

    /// Persists a snapshot (V1 verbatim on rollback, or upgraded V2 + immutable manifest).
    pub async fn upsert(&self, snapshot: &SubagentRunSnapshotV1) -> Result<SubagentRunSnapshot, String> {
        if self.config.selection == SubagentRunStoreSelection::V1 {
            let v1 = SubagentRunSnapshot::V1(Box::new(snapshot.clone()));
            if let Some(cb) = self.config.on_upsert.as_ref() {
                cb(v1.clone(), None);
            }
            return Ok(v1);
        }
        let entry = {
            let guard = self.prepared.lock().await;
            guard.get(&snapshot.run_id).map(|e| (e.authority.clone(), e.manifest.clone()))
        }
        .ok_or_else(|| format!("Subagent V2 authority for '{}' was not resolved before launch.", snapshot.run_id))?;
        let (auth, mut manifest) = entry;
        let statuses = self.run_statuses(&snapshot.run_id);
        let mut v2 = upgrade_v1_to_v2(snapshot, &auth);
        // TS `canonicalSnapshot`: the gate's `verifying` milestone and acceptance / watchdog status.
        if statuses.verifying {
            let milestones = v2.milestones.get_or_insert_with(Vec::new);
            if milestones.last() != Some(&crate::wire::SubagentMilestoneKind::Verifying)
                && milestones.len() < crate::wire::MAX_SUBAGENT_MILESTONES
            {
                milestones.push(crate::wire::SubagentMilestoneKind::Verifying);
            }
        }
        v2.acceptance_status = statuses.acceptance;
        v2.watchdog_status = statuses.watchdog;
        manifest.acceptance_status = statuses.acceptance;
        if (manifest.output_schema_digest.is_some() || manifest.acceptance_policy_digest.is_some())
            && !v2.state.is_active()
        {
            manifest.structured_output_status = statuses.structured_output;
        }
        // TS `if (prepared?.controlRegistered && snapshot.revision > 1) control.update(runId, canonical)`.
        if snapshot.revision > 1
            && let Some(control) = self.config.control.as_ref()
        {
            drop(control.update(&snapshot.run_id, v2.clone()).await);
        }
        let wrapped = SubagentRunSnapshot::V2(Box::new(v2));
        if let Some(cb) = self.config.on_upsert.as_ref() {
            cb(wrapped.clone(), Some(manifest));
        }
        Ok(wrapped)
    }

    /// Upgrades a V1 snapshot into a renderer-safe V2 snapshot (or returns V1 during rollback).
    pub async fn renderer_snapshot(&self, snapshot: &SubagentRunSnapshotV1) -> SubagentRunSnapshot {
        if self.config.selection == SubagentRunStoreSelection::V1 {
            return SubagentRunSnapshot::V1(Box::new(snapshot.clone()));
        }
        let guard = self.prepared.lock().await;
        if let Some(entry) = guard.get(&snapshot.run_id) {
            SubagentRunSnapshot::V2(Box::new(upgrade_v1_to_v2(snapshot, &entry.authority)))
        } else {
            SubagentRunSnapshot::V1(Box::new(snapshot.clone()))
        }
    }

    /// Projects a control V2 snapshot to V1 for legacy renderer consumers while queuing canonical
    /// persistence with the immutable launch manifest.
    pub async fn project_control_snapshot(
        &self,
        snapshot: &SubagentRunSnapshotV2,
    ) -> Result<SubagentRunSnapshotV1, String> {
        let manifest = {
            let guard = self.prepared.lock().await;
            guard.get(&snapshot.run_id).map(|e| e.manifest.clone())
        };
        self.pending_control_writes.lock().await.push((SubagentRunSnapshot::V2(Box::new(snapshot.clone())), manifest));
        Ok(project_subagent_run_snapshot_to_v1(snapshot))
    }

    pub async fn flush_control_persistence(&self) {
        let items: Vec<_> = {
            let mut guard = self.pending_control_writes.lock().await;
            std::mem::take(&mut *guard)
        };
        if let Some(cb) = self.config.on_upsert.as_ref() {
            for (snap, manifest) in items {
                cb(snap, manifest);
            }
        }
    }
}

/// TS `workspaceBinding = subagentWorkspaceRevisionV2(input.workspace)`: the same digest the
/// live workspace checks (`subagent_workspace_revision_v2`) recompute, over the workspace's id,
/// folder, permission, managed worktree (none for this meta) and update time.
pub fn foreground_workspace_revision(workspace: &ForegroundWorkspaceMeta) -> String {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct WorkspaceRevisionPayload<'a> {
        id: &'a str,
        folder_path: Option<&'a str>,
        permission: &'a str,
        managed_worktree: Option<()>,
        updated_at: i64,
    }
    let payload = WorkspaceRevisionPayload {
        id: &workspace.id,
        folder_path: Some(workspace.folder_path.as_str()).filter(|p| !p.is_empty()),
        permission: &workspace.permission,
        managed_worktree: None,
        updated_at: workspace.updated_at,
    };
    sha256_hex(&serde_json::to_string(&payload).unwrap_or_default())
}

/// TS `prepareRun` `acceptancePolicyDigests`: a depth-1 run whose resolved foreground acceptance
/// policy is active pins its policy digest on the immutable manifest when the policy is explicit,
/// the host verify shell will be wired, or an acceptance reviewer is available.
pub fn foreground_acceptance_policy_digest(
    task: &crate::contracts::SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
    gates_enabled: bool,
    will_wire_host_shell: bool,
    reviewer_available: bool,
) -> Option<String> {
    if !gates_enabled || authority.parent_run_id.is_some() {
        return None;
    }
    let spec = task.acceptance.as_ref().and_then(|raw| {
        crate::acceptance::parse_subagent_acceptance_input(
            Some(raw),
            None,
            Some(crate::acceptance::ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
        )
        .ok()
        .flatten()
    });
    let policy =
        crate::acceptance::resolve_subagent_acceptance_policy(crate::acceptance::ResolveAcceptancePolicyInput {
            role: task.role,
            execution: SubagentExecutionModeV2::Foreground,
            workspace_write: authority.capabilities.workspace_write,
            shell: authority.capabilities.shell,
            spec: spec.as_ref(),
            enabled: true,
        });
    ((policy.mode != crate::acceptance::SubagentAcceptanceMode::None || policy.review_required)
        && (policy.explicit || will_wire_host_shell || reviewer_available))
        .then_some(policy.policy_digest)
}

/// Upgrades a projector V1 snapshot into the V2 snapshot its run authority describes (TS
/// `prepareSubagentRunSnapshotV2`/`rendererSnapshot`: depth, execution, context and authority
/// revision come from the immutable launch grant).
pub fn upgrade_subagent_run_snapshot_v1_to_v2(
    s: &SubagentRunSnapshotV1,
    auth: &SubagentAuthorityV2,
) -> SubagentRunSnapshotV2 {
    upgrade_v1_to_v2(s, auth)
}

fn upgrade_v1_to_v2(s: &SubagentRunSnapshotV1, auth: &SubagentAuthorityV2) -> SubagentRunSnapshotV2 {
    let state = match s.state {
        crate::wire::SubagentRunState::Queued => SubagentRunStateV2::Queued,
        crate::wire::SubagentRunState::Starting => SubagentRunStateV2::Starting,
        crate::wire::SubagentRunState::Running => SubagentRunStateV2::Running,
        crate::wire::SubagentRunState::Completed => SubagentRunStateV2::Completed,
        crate::wire::SubagentRunState::Failed => SubagentRunStateV2::Failed,
        crate::wire::SubagentRunState::TimedOut => SubagentRunStateV2::TimedOut,
        crate::wire::SubagentRunState::Interrupted => SubagentRunStateV2::Interrupted,
    };
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: s.run_id.clone(),
        group_id: s.group_id.clone(),
        generation_id: s.generation_id.clone(),
        child_id: s.child_id.clone(),
        chat_id: s.chat_id.clone(),
        workspace_id: s.workspace_id.clone(),
        revision: s.revision,
        role: s.role,
        label: s.label.clone(),
        task_preview: s.task_preview.clone(),
        state,
        activity: s.activity.clone(),
        started_at: s.started_at,
        updated_at: s.updated_at,
        finished_at: s.finished_at,
        model_id: s.model_id.clone(),
        provider_id: s.provider_id.clone(),
        thinking_level: s.thinking_level.clone(),
        model_selection: s.model_selection,
        turns: s.turns,
        tools: s.tools,
        tokens: s.tokens,
        milestones: s.milestones.clone(),
        projection_notices: s.projection_notices.clone(),
        latest_text: s.latest_text.clone(),
        terminal_markdown: s.terminal_markdown.clone(),
        error: s.error.clone(),
        warnings: s.warnings.clone(),
        parent_run_id: auth.parent_run_id.clone(),
        retry_of_run_id: None,
        depth: auth.depth,
        execution: auth.execution,
        context: auth.context,
        authority_revision: auth.authority_revision,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

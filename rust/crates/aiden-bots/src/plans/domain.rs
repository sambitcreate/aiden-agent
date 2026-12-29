//! The Bot runtime authority and access ports the plans authority depends on.
//!
//! `main/services/bot-plans/authority.ts` consumes `BotRuntimeEffectiveAuthority`,
//! `BotAdmission`, `BotToolFacts`, `BotToolCall`, `BotFileToolLocation`, `BotRunAccess`,
//! `resolveBotAccessTarget` and `coveredByBotLocations`. The full runtime hosts those in
//! `main/services/bot-runtime*`; the plans package owns faithful models of the slices its
//! authority logic reads, so Wave H2 can adapt its runtime admission to them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::model::{
    AccessIdentity, BOT_ACCESS_PATH_MAX_BYTES, BOT_RUN_ACCESS_LOCATION_ID, BOT_RUN_ACCESS_LOCATION_LABEL,
    BOT_WHOLE_MAC_REQUEST, BotAccessTarget, PlanFileAccess, without_bot_handoff_controls,
};
use super::runtime::{PlanError, PlanSignal, lock_or_recover};
use super::support::sha256_hex;

/// `COMPUTER_USE_TOOL_NAME` (`main/services/computer-use/tool.ts`).
pub const COMPUTER_USE_TOOL_NAME: &str = "computer_use";
/// `BOT_RUN_ACCESS_MAX_AGE_MS`.
pub const BOT_RUN_ACCESS_MAX_AGE_MS: i64 = 3_600_000;

/// `BotRuntimeEffectiveAuthority.accessMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    /// Full access.
    Full,
    /// Custom access.
    Custom,
}

/// `BotRuntimeFileAuthority.mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesMode {
    /// Full Mac access.
    FullMac,
    /// Scoped access.
    Scoped,
    /// Off.
    Off,
}

/// `BotRuntimeEffectiveAuthority.botPolicy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRevision {
    /// Durable revision.
    pub revision: String,
    /// Policy epoch (`epoch:<n>`).
    pub epoch: String,
}

/// `BotRuntimeEffectiveAuthority.chatPolicy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPolicy {
    /// `inherit` or `custom`.
    pub mode: String,
    /// Revision.
    pub revision: String,
    /// Policy epoch.
    pub epoch: String,
}

/// `BotRuntimeProviderAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthority {
    /// Provider source id.
    pub source_provider_id: String,
    /// Model source id.
    pub source_model_id: String,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Provider exact fingerprint.
    pub provider_exact_fingerprint: String,
    /// Model fingerprint.
    pub model_fingerprint: String,
    /// Model exact fingerprint.
    pub model_exact_fingerprint: String,
}

/// `BotRuntimeFileScopeAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileScopeAuthority {
    /// Scope source id.
    pub source_id: String,
    /// Scope fingerprint.
    pub scope_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BotRuntimeFileAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAuthority {
    /// Mode.
    pub mode: FilesMode,
    /// Managed Bot home granted.
    pub bot_home: bool,
    /// Full Mac scope, when granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_mac: Option<FileScopeAuthority>,
    /// Approved locations.
    pub approved_locations: Vec<FileScopeAuthority>,
}

/// `BotRuntimeEffectiveAuthority.shell`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellAuthority {
    /// Whether the shell is enabled.
    pub enabled: bool,
    /// Shell fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_fingerprint: Option<String>,
    /// Exact fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_fingerprint: Option<String>,
}

/// Whether a granted MCP tool is read-only or mutating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolEffect {
    /// Read-only.
    Read,
    /// Changes things.
    Mutating,
}

/// `BotRuntimeMcpToolAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolGrant {
    /// Main-owned exact tool identity.
    pub tool_id: String,
    /// Server-side tool name.
    pub name: String,
    /// Effect.
    pub effect: ToolEffect,
    /// Input schema fingerprint.
    pub input_schema_fingerprint: String,
    /// Output schema fingerprint.
    pub output_schema_fingerprint: String,
    /// Effect fingerprint.
    pub effect_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BotRuntimeConnectionAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionAuthority {
    /// Connection source id.
    pub source_id: String,
    /// Connection fingerprint.
    pub connection_fingerprint: String,
    /// Toolset fingerprint.
    pub toolset_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
    /// Granted tools.
    pub tools: Vec<McpToolGrant>,
}

/// `BotRuntimeSkillAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillAuthority {
    /// Skill source id.
    pub source_id: String,
    /// Identity fingerprint.
    pub identity_fingerprint: String,
    /// Content fingerprint.
    pub content_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BotRuntimeOtherAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherCapabilityAuthority {
    /// Capability kind (`browser`, `web`, …).
    pub kind: String,
    /// Capability fingerprint.
    pub capability_fingerprint: String,
    /// Exact fingerprint.
    pub exact_fingerprint: String,
}

/// `BotManagedWorkspaceIncarnation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceIncarnation {
    /// Device number as a decimal string.
    pub device: String,
    /// Inode number as a decimal string.
    pub inode: String,
}

/// `BotRuntimeManagedHomeAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedHomeAuthority {
    /// Bot id.
    pub bot_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Creation time.
    pub created_at: i64,
    /// Pinned directory identity.
    pub incarnation: WorkspaceIncarnation,
}

/// `BotRuntimeEffectiveAuthority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAuthoritySnapshot {
    /// Audience id.
    pub audience_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Chat id.
    pub chat_id: String,
    /// Access mode.
    pub access_mode: AccessMode,
    /// Bot policy.
    pub bot_policy: PolicyRevision,
    /// Chat policy.
    pub chat_policy: ChatPolicy,
    /// Catalog revision.
    pub catalog_revision: String,
    /// Provider/model authority.
    pub provider: ProviderAuthority,
    /// Optional vision provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_provider: Option<ProviderAuthority>,
    /// Files authority.
    pub files: FileAuthority,
    /// Shell authority.
    pub shell: ShellAuthority,
    /// Connections.
    pub connections: Vec<ConnectionAuthority>,
    /// Skills.
    pub skills: Vec<SkillAuthority>,
    /// Other capabilities.
    pub other_capabilities: Vec<OtherCapabilityAuthority>,
    /// Managed home.
    pub managed_home: ManagedHomeAuthority,
    /// Working directory.
    pub working_directory: String,
}

impl BotAuthoritySnapshot {
    /// The JSON shape used by authority snapshots (`JSON.stringify(snapshot)`).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// The live MCP `tools/list` entry a granted tool's descriptor holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAnnotations {
    /// Display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Read-only hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    /// Destructive hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    /// Open-world hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// `SubagentMcpRemoteTool` as the rules classifier reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDescriptor {
    /// Server-side tool name.
    pub name: String,
    /// Input schema.
    #[serde(default)]
    pub input_schema: serde_json::Value,
    /// Live annotations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<McpAnnotations>,
    /// Live description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `mcpTools(): Promise<ReadonlyMap<...>>`.
pub type McpToolsFn = Arc<dyn Fn() -> Result<BTreeMap<String, McpToolGrant>, PlanError> + Send + Sync>;
/// `mcpToolDescriptor(name)`.
pub type McpDescriptorFn = Arc<dyn Fn(&str) -> Result<Option<McpToolDescriptor>, PlanError> + Send + Sync>;
/// The connection a granted MCP tool runs on.
pub type McpServerFn = Arc<dyn Fn(&str) -> Result<Option<String>, PlanError> + Send + Sync>;
/// `skillToolNames()`.
pub type SkillToolNamesFn = Arc<dyn Fn() -> Result<BTreeSet<String>, PlanError> + Send + Sync>;

/// `BotToolFacts` (`main/services/bot-runtime/bot-tool-policy.ts`).
#[derive(Clone)]
pub struct BotToolFacts {
    /// Current authority.
    pub authority: BotAuthoritySnapshot,
    /// Whether the Bot's own model takes images.
    pub supports_images: bool,
    /// Number of fixed file locations.
    pub file_locations: i64,
    /// Whether the Bot has its own computer.
    pub has_computer: bool,
    /// Model-facing MCP tool name to its exact grant.
    pub mcp_tools: McpToolsFn,
    /// Live tools/list descriptor of a granted MCP tool.
    pub mcp_tool_descriptor: Option<McpDescriptorFn>,
    /// The connection a granted MCP tool runs on: two accounts of one app have the same tools.
    pub mcp_tool_server: Option<McpServerFn>,
    /// Model-facing skill tool names.
    pub skill_tool_names: SkillToolNamesFn,
}

impl BotToolFacts {
    /// Facts with no MCP tools or skills; add ports with the builder methods.
    pub fn new(
        authority: BotAuthoritySnapshot,
        supports_images: bool,
        file_locations: i64,
        has_computer: bool,
    ) -> Self {
        Self {
            authority,
            supports_images,
            file_locations,
            has_computer,
            mcp_tools: Arc::new(|| Ok(BTreeMap::new())),
            mcp_tool_descriptor: None,
            mcp_tool_server: None,
            skill_tool_names: Arc::new(|| Ok(BTreeSet::new())),
        }
    }

    /// Set the MCP tool grants.
    pub fn with_mcp_tools(mut self, tools: BTreeMap<String, McpToolGrant>) -> Self {
        self.mcp_tools = Arc::new(move || Ok(tools.clone()));
        self
    }

    /// Set the MCP tool grants closure.
    pub fn with_mcp_tools_fn(mut self, tools: McpToolsFn) -> Self {
        self.mcp_tools = tools;
        self
    }

    /// Set the live descriptor closure.
    pub fn with_mcp_tool_descriptor(mut self, descriptor: Option<McpDescriptorFn>) -> Self {
        self.mcp_tool_descriptor = descriptor;
        self
    }

    /// Set the closure that names a tool's connection.
    pub fn with_mcp_tool_server(mut self, server: Option<McpServerFn>) -> Self {
        self.mcp_tool_server = server;
        self
    }

    /// Set the skill tool names closure.
    pub fn with_skill_tool_names(mut self, names: SkillToolNamesFn) -> Self {
        self.skill_tool_names = names;
        self
    }
}

/// `BotRuntimeAuthorityAdmission`.
#[derive(Clone)]
pub struct BotAdmission {
    /// Captured authority.
    pub authority: BotAuthoritySnapshot,
    /// Admission signal.
    pub signal: PlanSignal,
    on_release: Arc<dyn Fn() + Send + Sync>,
    revalidate: Arc<dyn Fn() -> Result<(), PlanError> + Send + Sync>,
}

impl BotAdmission {
    /// Build an admission from its authority, signal and fences.
    pub fn new(
        authority: BotAuthoritySnapshot,
        signal: PlanSignal,
        on_release: impl Fn() + Send + Sync + 'static,
        revalidate: impl Fn() -> Result<(), PlanError> + Send + Sync + 'static,
    ) -> Self {
        Self { authority, signal, on_release: Arc::new(on_release), revalidate: Arc::new(revalidate) }
    }

    /// Release the admission lease. Call exactly once when the operation settles.
    pub fn release(&self) {
        (self.on_release)();
    }

    /// Synchronous fence the runtime must pass immediately before every effect.
    pub fn revalidate_before_effect(&self) -> Result<(), PlanError> {
        (self.revalidate)()
    }
}

/// `runInputIds`: stable host identities for plan/grant binding.
pub type RunInputIdsFn = Arc<dyn Fn() -> Result<Vec<String>, PlanError> + Send + Sync>;
/// `runRequestIds`.
pub type RunRequestIdsFn = Arc<dyn Fn() -> Result<Vec<Option<String>>, PlanError> + Send + Sync>;
/// `assertRunActive`.
pub type AssertRunActiveFn = Arc<dyn Fn() -> Result<(), PlanError> + Send + Sync>;

/// `BotToolCall` (`main/services/bot-runtime/tool-adapter.ts`), the slice plans read.
#[derive(Clone)]
pub struct BotToolCall {
    /// Host-owned call id.
    pub call_id: String,
    /// Host-owned task id.
    pub task_id: Option<String>,
    /// Call abort signal.
    pub signal: PlanSignal,
    /// Host input identities.
    pub run_input_ids: Option<RunInputIdsFn>,
    /// Request ids the calling run serves.
    pub run_request_ids: Option<RunRequestIdsFn>,
    /// Run-active fence.
    pub assert_run_active: Option<AssertRunActiveFn>,
}

impl BotToolCall {
    /// A call with just its id and signal.
    pub fn new(call_id: impl Into<String>, signal: PlanSignal) -> Self {
        Self {
            call_id: call_id.into(),
            task_id: None,
            signal,
            run_input_ids: None,
            run_request_ids: None,
            assert_run_active: None,
        }
    }

    /// Call `assertRunActive` when present.
    pub fn assert_active(&self) -> Result<(), PlanError> {
        match &self.assert_run_active {
            Some(assert) => assert(),
            None => Ok(()),
        }
    }
}

/// `BotFileToolLocation` (`main/services/bot-file-tool-router.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFileToolLocation {
    /// Opaque main-owned identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Absolute canonical root.
    pub root: PathBuf,
    /// Explicit access (`None` matches the TS fixture where `access` was left undefined).
    pub access: Option<PlanFileAccess>,
    /// Pinned directory identity.
    pub expected_identity: Option<AccessIdentity>,
}

impl BotFileToolLocation {
    /// A location with no explicit access or pinned identity.
    pub fn new(id: impl Into<String>, label: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self { id: id.into(), label: label.into(), root: root.into(), access: None, expected_identity: None }
    }

    /// Pin explicit access.
    pub fn with_access(mut self, access: PlanFileAccess) -> Self {
        self.access = Some(access);
        self
    }

    /// Pin the expected directory identity.
    pub fn with_expected_identity(mut self, identity: AccessIdentity) -> Self {
        self.expected_identity = Some(identity);
        self
    }
}

/// `BotRunAccessOwner`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAccessOwner {
    /// `access` or `plan`.
    pub kind: RunAccessOwnerKind,
    /// Owner id.
    pub id: String,
}

/// `BotRunAccessOwner.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunAccessOwnerKind {
    /// An access-card grant.
    Access,
    /// A plan-owned grant.
    Plan,
}

/// `BotRunAccessGrant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAccessGrant {
    /// Request ids the grant belongs to.
    pub request_ids: Vec<String>,
    /// Target kind.
    pub target: BotAccessTarget,
    /// Deduplication key.
    pub key: String,
    /// Canonical root.
    pub root: String,
    /// Display label.
    pub label: String,
    /// Pinned directory identity.
    pub identity: Option<AccessIdentity>,
    /// Policy revision.
    pub policy_revision: String,
    /// Access.
    pub access: PlanFileAccess,
    /// Owner.
    pub owner: RunAccessOwner,
    /// Granted at.
    pub granted_at: i64,
    /// Expires at.
    pub expires_at: i64,
}

/// `BotFileToolLocation` produced by a run grant (`location`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAccessLocation {
    /// Location id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Root.
    pub root: String,
    /// Access.
    pub access: PlanFileAccess,
    /// Pinned identity.
    pub expected_identity: Option<AccessIdentity>,
}

/// `BotRunAccess` (`main/services/bot-runtime/bot-run-access.ts`).
pub trait BotRunAccessPort: Send + Sync {
    /// Install a grant, replacing grants that share a request id.
    fn grant(&self, bot_id: &str, grant: RunAccessGrant) -> Result<(), PlanError>;
    /// The usable location for a run's request ids.
    fn location(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        policy_revision: &str,
    ) -> Option<RunAccessLocation>;
    /// Revoke grants owned by `owner`.
    fn revoke_owner(&self, bot_id: &str, owner: RunAccessOwner);
    /// Forget a Bot's grants and declines.
    fn clear_bot(&self, bot_id: &str);
    /// Forget every Bot's grants and declines (app shutdown).
    fn clear_all(&self);
}

#[derive(Debug, Clone)]
struct DeclineRecord {
    request_ids: Vec<String>,
    key: String,
}

#[derive(Default)]
struct RunAccessState {
    grants: HashMap<String, Vec<RunAccessGrant>>,
    declines: HashMap<String, Vec<DeclineRecord>>,
}

/// In-memory `createBotRunAccess({ now })`.
pub struct PlanRunAccess {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    state: Mutex<RunAccessState>,
}

fn decimal_identity(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some('0') => chars.next().is_none(),
        Some(c) if c.is_ascii_digit() && c != '0' => chars.all(|c| c.is_ascii_digit()),
        _ => false,
    }
}

fn joined(left: &[String], right: &[Option<String>]) -> bool {
    left.iter().any(|id| right.iter().any(|candidate| candidate.as_deref() == Some(id.as_str())))
}

pub use crate::ingress::bot_run_unattended;

fn checked_grant(grant: RunAccessGrant) -> Result<RunAccessGrant, PlanError> {
    let bad_lifetime = || PlanError::new("A run grant needs an owner and a bounded lifetime.");
    let bad_target = || PlanError::new("A run grant needs its exact target, pinned identity, policy and owner.");
    if grant.request_ids.is_empty() || grant.granted_at < 0 || grant.expires_at < 0 {
        return Err(bad_lifetime());
    }
    if grant.request_ids.iter().any(|id| id.trim().is_empty())
        || grant.owner.id.is_empty()
        || grant.policy_revision.is_empty()
        || !Path::new(&grant.root).is_absolute()
    {
        return Err(bad_target());
    }
    match grant.target {
        BotAccessTarget::WholeMac => {
            if grant.root != "/" || grant.key != BOT_WHOLE_MAC_REQUEST {
                return Err(bad_target());
            }
        }
        BotAccessTarget::Folder => {
            let Some(identity) = &grant.identity else {
                return Err(bad_target());
            };
            if grant.root == "/"
                || grant.key != grant.root
                || !decimal_identity(&identity.device)
                || !decimal_identity(&identity.inode)
            {
                return Err(bad_target());
            }
        }
    }
    let mut grant = grant;
    grant.expires_at = grant.expires_at.min(grant.granted_at + BOT_RUN_ACCESS_MAX_AGE_MS);
    Ok(grant)
}

impl PlanRunAccess {
    /// `createBotRunAccess`.
    pub fn new(now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self { now: Arc::new(now), state: Mutex::new(RunAccessState::default()) }
    }

    /// `now` as milliseconds.
    fn now_ms(&self) -> i64 {
        (self.now)()
    }

    /// `decline`.
    pub fn decline(&self, bot_id: &str, request_ids: &[String], key: &str) {
        let mut state = lock_or_recover(&self.state);
        let records = state.declines.entry(bot_id.to_owned()).or_default();
        let already =
            records.iter().any(|entry| entry.key == key && entry.request_ids.iter().any(|id| request_ids.contains(id)));
        if !already {
            records.push(DeclineRecord { request_ids: request_ids.to_vec(), key: key.to_owned() });
        }
    }

    /// `declined`.
    pub fn declined(&self, bot_id: &str, request_ids: &[Option<String>], key: &str) -> bool {
        let state = lock_or_recover(&self.state);
        state.declines.get(bot_id).is_some_and(|records| {
            records.iter().any(|entry| {
                entry.key == key
                    && entry.request_ids.iter().any(|id| request_ids.iter().any(|c| c.as_deref() == Some(id.as_str())))
            })
        })
    }
}

impl BotRunAccessPort for PlanRunAccess {
    fn grant(&self, bot_id: &str, grant: RunAccessGrant) -> Result<(), PlanError> {
        let copy = checked_grant(grant)?;
        let request_ids = copy.request_ids.clone();
        let mut state = lock_or_recover(&self.state);
        let existing = state.grants.remove(bot_id).unwrap_or_default();
        let mut kept: Vec<RunAccessGrant> =
            existing.into_iter().filter(|old| !old.request_ids.iter().any(|id| request_ids.contains(id))).collect();
        kept.push(copy);
        state.grants.insert(bot_id.to_owned(), kept);
        Ok(())
    }

    fn location(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        policy_revision: &str,
    ) -> Option<RunAccessLocation> {
        let now = self.now_ms();
        let mut state = lock_or_recover(&self.state);
        let grants = state.grants.remove(bot_id).unwrap_or_default();
        let valid: Vec<RunAccessGrant> = grants
            .into_iter()
            .filter(|grant| {
                grant.policy_revision == policy_revision
                    && now >= grant.granted_at
                    && now < grant.expires_at
                    && now - grant.granted_at < BOT_RUN_ACCESS_MAX_AGE_MS
            })
            .collect();
        let unattended = bot_run_unattended(request_ids);
        let found = valid
            .iter()
            .find(|candidate| {
                joined(&candidate.request_ids, request_ids)
                    && (candidate.owner.kind == RunAccessOwnerKind::Plan || !unattended)
            })
            .map(|grant| RunAccessLocation {
                id: BOT_RUN_ACCESS_LOCATION_ID.to_owned(),
                label: BOT_RUN_ACCESS_LOCATION_LABEL.to_owned(),
                root: grant.root.clone(),
                access: grant.access,
                expected_identity: grant.identity.clone(),
            });
        if !valid.is_empty() {
            state.grants.insert(bot_id.to_owned(), valid);
        }
        found
    }

    fn revoke_owner(&self, bot_id: &str, owner: RunAccessOwner) {
        let mut state = lock_or_recover(&self.state);
        if let Some(grants) = state.grants.get_mut(bot_id) {
            grants.retain(|grant| grant.owner.kind != owner.kind || grant.owner.id != owner.id);
        }
    }

    fn clear_bot(&self, bot_id: &str) {
        let mut state = lock_or_recover(&self.state);
        state.grants.remove(bot_id);
        state.declines.remove(bot_id);
    }

    fn clear_all(&self) {
        let mut state = lock_or_recover(&self.state);
        state.grants.clear();
        state.declines.clear();
    }
}

/// `BotAccessAlways`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAccessAlways {
    /// An existing approved root.
    Existing {
        /// Approved root id.
        root_id: String,
    },
    /// A new approved root.
    New,
    /// Not offerable.
    None {
        /// Why not.
        reason: RefusedAlwaysReason,
    },
}

/// Why Always is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedAlwaysReason {
    /// Covered by an approved root.
    Covered,
    /// Overlaps an approved root.
    Overlaps,
    /// The home folder.
    Home,
}

/// `BotAccessResolution.`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotAccessResolution {
    /// One folder.
    Folder {
        /// Canonical root.
        root: PathBuf,
        /// Display label.
        label: String,
        /// Display place.
        place: String,
        /// Device number.
        device: String,
        /// Inode number.
        inode: String,
        /// Always behavior.
        always: BotAccessAlways,
        /// Inventory revision.
        inventory_revision: Option<String>,
    },
    /// The whole computer.
    WholeMac,
    /// Refused.
    Refused {
        /// Reason.
        reason: RefusedReason,
    },
}

/// Why a requested target was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedReason {
    /// Not absolute.
    NotAbsolute,
    /// Too long.
    TooLong,
    /// Missing or not a directory.
    NotFound,
    /// Inside a private root.
    Private,
    /// The filesystem root.
    FilesystemRoot,
}

/// An approved root row (`AidenRemoteApprovedRoot` subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRoot {
    /// Root id.
    pub id: String,
    /// Folder path.
    pub folder_path: String,
    /// Optional pinned device.
    pub device: Option<String>,
    /// Optional pinned inode.
    pub inode: Option<String>,
}

/// `BotAccessTargetDeps`.
#[derive(Clone)]
pub struct BotAccessTargetDeps {
    /// Home directory (`~`).
    pub home_directory: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Private roots.
    pub private_roots: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    /// Approved roots.
    pub approved_roots: Arc<dyn Fn() -> Result<Vec<ApprovedRoot>, PlanError> + Send + Sync>,
}

impl BotAccessTargetDeps {
    /// Build deps from closures.
    pub fn new(
        home_directory: impl Fn() -> PathBuf + Send + Sync + 'static,
        private_roots: impl Fn() -> Vec<PathBuf> + Send + Sync + 'static,
        approved_roots: impl Fn() -> Result<Vec<ApprovedRoot>, PlanError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            home_directory: Arc::new(home_directory),
            private_roots: Arc::new(private_roots),
            approved_roots: Arc::new(approved_roots),
        }
    }
}

pub use aiden_fs::path_containment::is_path_inside;

fn lexical_absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|dir| dir.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}

fn real_path(path: &Path) -> Result<PathBuf, std::io::Error> {
    std::fs::canonicalize(path)
}

fn metadata_dev_ino(metadata: &std::fs::Metadata) -> (String, String) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev().to_string(), metadata.ino().to_string())
}

fn is_missing(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(20)
}

/// `botAccessRootInventoryRevision`.
pub fn bot_access_root_inventory_revision(roots: &[ApprovedRoot], target_root: &str) -> String {
    let target = Path::new(target_root);
    let mut related: Vec<[serde_json::Value; 4]> = roots
        .iter()
        .filter(|root| {
            let folder = Path::new(&root.folder_path);
            is_path_inside(folder, target) || is_path_inside(target, folder)
        })
        .map(|root| {
            [
                serde_json::Value::String(root.id.clone()),
                serde_json::Value::String(root.folder_path.clone()),
                root.device.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
                root.inode.clone().map_or(serde_json::Value::Null, serde_json::Value::String),
            ]
        })
        .collect();
    related.sort_by(|a, b| {
        let left = a[0].as_str().unwrap_or("");
        let right = b[0].as_str().unwrap_or("");
        left.cmp(right)
    });
    let payload = serde_json::Value::Array(vec![
        serde_json::Value::String(target_root.to_owned()),
        serde_json::Value::Array(related.into_iter().map(|row| serde_json::Value::Array(row.to_vec())).collect()),
    ]);
    sha256_hex(&serde_json::to_string(&payload).unwrap_or_default())
}

/// `resolveBotAccessTarget`.
pub fn resolve_bot_access_target(
    requested: &str,
    deps: &BotAccessTargetDeps,
) -> Result<BotAccessResolution, PlanError> {
    if requested == BOT_WHOLE_MAC_REQUEST {
        return Ok(BotAccessResolution::WholeMac);
    }
    if requested.len() > BOT_ACCESS_PATH_MAX_BYTES {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::TooLong });
    }
    let home = (deps.home_directory)();
    let expanded = if requested == "~" {
        home.clone()
    } else if let Some(rest) = requested.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(requested)
    };
    if !expanded.is_absolute() {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotAbsolute });
    }
    let (root, metadata) = match real_path(&expanded).and_then(|root| {
        let metadata = std::fs::metadata(&root)?;
        if metadata.is_dir() {
            Ok((root, metadata))
        } else {
            let parent = root
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "missing parent"))?;
            let parent_metadata = std::fs::metadata(&parent)?;
            Ok((parent, parent_metadata))
        }
    }) {
        Ok(found) => found,
        Err(error) if is_missing(&error) => {
            return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotFound });
        }
        Err(error) => return Err(PlanError::new(error.to_string())),
    };
    if !metadata.is_dir() {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::NotFound });
    }
    if root == Path::new("/") {
        return Ok(BotAccessResolution::Refused { reason: RefusedReason::FilesystemRoot });
    }
    let real_home = real_path(&home).unwrap_or_else(|_| lexical_absolute(&home));
    for private_root in (deps.private_roots)() {
        let canonical = real_path(&private_root).unwrap_or_else(|_| lexical_absolute(&private_root));
        if is_path_inside(&canonical, &root) || (root != real_home && is_path_inside(&root, &canonical)) {
            return Ok(BotAccessResolution::Refused { reason: RefusedReason::Private });
        }
    }
    let roots = (deps.approved_roots)()?;
    let mut always = BotAccessAlways::New;
    if root == real_home {
        always = BotAccessAlways::None { reason: RefusedAlwaysReason::Home };
    } else {
        for approved in &roots {
            let folder = Path::new(&approved.folder_path);
            let canonical = real_path(folder).unwrap_or_else(|_| lexical_absolute(folder));
            if canonical == root {
                always = BotAccessAlways::Existing { root_id: approved.id.clone() };
                break;
            }
            if is_path_inside(&canonical, &root) {
                always = BotAccessAlways::None { reason: RefusedAlwaysReason::Covered };
            } else if is_path_inside(&root, &canonical) {
                always = BotAccessAlways::None { reason: RefusedAlwaysReason::Overlaps };
            }
        }
    }
    let root_string = root.to_string_lossy().into_owned();
    let display_path = if is_path_inside(&real_home, &root) {
        if root == real_home {
            "~".to_owned()
        } else {
            let relative = root.strip_prefix(&real_home).unwrap_or(&root).to_string_lossy();
            format!("~/{relative}")
        }
    } else {
        root_string.clone()
    };
    let basename = root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let label_clean = without_bot_handoff_controls(&basename);
    let label_source = if label_clean.trim().is_empty() { "folder".to_owned() } else { label_clean.trim().to_owned() };
    let label: String = label_source.chars().take(120).collect();
    let place: String = without_bot_handoff_controls(&display_path).chars().take(512).collect();
    let (device, inode) = metadata_dev_ino(&metadata);
    let inventory_revision = bot_access_root_inventory_revision(&roots, &root_string);
    Ok(BotAccessResolution::Folder {
        root,
        label,
        place,
        device,
        inode,
        always,
        inventory_revision: Some(inventory_revision),
    })
}

/// `coveredByBotLocations`.
pub fn covered_by_bot_locations(
    root: &Path,
    locations: &[BotFileToolLocation],
    required_access: PlanFileAccess,
) -> bool {
    locations.iter().any(|location| {
        (required_access == PlanFileAccess::Read || location.access != Some(PlanFileAccess::Read))
            && is_path_inside(&location.root, root)
    })
}

/// `BotClassifiableAction.surface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionSurface {
    /// MCP connection tool.
    Mcp,
    /// Bot browser.
    Browser,
    /// Computer Use on the person's Mac.
    ComputerUse,
    /// Anything else.
    Other,
}

/// `BotClassifiableAction` (the slice plans read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotClassifiableAction {
    /// Surface.
    pub surface: ActionSurface,
    /// Model-facing MCP tool name.
    pub model_name: Option<String>,
    /// Connection source id.
    pub server_id: Option<String>,
    /// Server-side tool name.
    pub remote_name: Option<String>,
    /// Summary.
    pub summary: Option<String>,
    /// Live annotations.
    pub annotations: Option<McpAnnotations>,
    /// Browser tool name.
    pub tool: Option<String>,
    /// Browser URL.
    pub url: Option<String>,
}

impl BotClassifiableAction {
    /// A mutating MCP action.
    pub fn mcp(model_name: &str, server_id: &str, remote_name: &str, summary: &str) -> Self {
        Self {
            surface: ActionSurface::Mcp,
            model_name: Some(model_name.to_owned()),
            server_id: Some(server_id.to_owned()),
            remote_name: Some(remote_name.to_owned()),
            summary: Some(summary.to_owned()),
            annotations: None,
            tool: None,
            url: None,
        }
    }

    /// A browser action.
    pub fn browser(tool: &str, url: &str) -> Self {
        Self {
            surface: ActionSurface::Browser,
            model_name: None,
            server_id: None,
            remote_name: None,
            summary: None,
            annotations: None,
            tool: Some(tool.to_owned()),
            url: Some(url.to_owned()),
        }
    }
}

/// `describeMcpAction`: the `mcp` classifier input for a granted mutating tool.
pub fn describe_mcp_action(name: &str, facts: &BotToolFacts) -> Result<Option<BotClassifiableAction>, PlanError> {
    let tools = (facts.mcp_tools)()?;
    let Some(grant) = tools.get(name) else { return Ok(None) };
    if grant.effect != ToolEffect::Mutating {
        return Ok(None);
    }
    let descriptor = match &facts.mcp_tool_descriptor {
        Some(read) => read(name)?,
        None => None,
    };
    let connections = &facts.authority.connections;
    let connection = match &facts.mcp_tool_server {
        Some(server_of) => {
            let server = server_of(name)?;
            connections.iter().find(|connection| Some(&connection.source_id) == server.as_ref())
        }
        None => connections.iter().find(|it| it.tools.iter().any(|tool| tool.tool_id == grant.tool_id)),
    };
    let annotations = descriptor.as_ref().and_then(|descriptor| {
        let source = descriptor.annotations.as_ref()?;
        let mut annotations =
            McpAnnotations { title: None, read_only_hint: None, destructive_hint: None, open_world_hint: None };
        if let Some(title) = &source.title
            && !title.is_empty()
        {
            annotations.title = Some(title.chars().take(200).collect());
        }
        annotations.read_only_hint = source.read_only_hint;
        annotations.destructive_hint = source.destructive_hint;
        annotations.open_world_hint = source.open_world_hint;
        let any = annotations.title.is_some()
            || annotations.read_only_hint.is_some()
            || annotations.destructive_hint.is_some()
            || annotations.open_world_hint.is_some();
        any.then_some(annotations)
    });
    let remote_name =
        descriptor.as_ref().map(|descriptor| descriptor.name.clone()).unwrap_or_else(|| grant.name.clone());
    Ok(Some(BotClassifiableAction {
        surface: ActionSurface::Mcp,
        model_name: Some(name.to_owned()),
        server_id: Some(connection.map(|connection| connection.source_id.clone()).unwrap_or_default()),
        remote_name: Some(remote_name),
        summary: Some(name.to_owned()),
        annotations,
        tool: None,
        url: None,
    }))
}

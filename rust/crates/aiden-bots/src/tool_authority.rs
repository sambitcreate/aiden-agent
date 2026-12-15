//! Bot tool authority filtering & exact joins (`main/services/bot-tool-authority.ts`).
//!
//! Filters model-facing tools, skill snapshots, main-agent MCP tool names, and
//! subagent MCP inventories against exact `BotRuntimeEffectiveAuthority` grants,
//! wrapping admitted tools with resource + live admission revalidation immediately
//! before effect execution.

#![allow(clippy::type_complexity)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use aiden_mcp::identity::McpAgentTool;
use aiden_subagent_tools::mcp::read::normalize_subagent_mcp_inventory_v2;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::capability::abort::BotAbortSignal;
use crate::capability::catalog_core::{BotCatalogConnectionResource, BotCatalogSkillResource};
use crate::capability::shared::bot_capability_facts_fingerprint;
use crate::mcp_inventory::{BotMcpConnectionIdentity, BotMcpRemoteTool, BotMcpScope, BotMcpScopeTool};
use crate::runtime_authority::{
    BotRuntimeEffectiveAuthority, BotRuntimeFileScopeAuthority, BotRuntimeMcpToolAuthority, BotRuntimeSkillAuthority,
};
use crate::skill_inventory::BotRuntimeResolvedSkill;

/// Both tools require the existing Computer Use grant; neither includes submission authority.
pub fn is_computer_use_capability_tool(name: &str) -> bool {
    name == "computer_use" || name == "form_fill"
}

/// File operation kind (`BotFileOperation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotFileOperation {
    /// Read file.
    Read,
    /// Write or edit file.
    Write,
}

/// File scope capability (`BotToolCapability` file variant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotToolFileScope {
    /// Bot's managed home workspace.
    BotHome {
        /// Managed workspace ID.
        workspace_id: String,
    },
    /// Full Mac scope grant.
    FullMac(BotRuntimeFileScopeAuthority),
    /// Approved external folder grant.
    ApprovedLocation(BotRuntimeFileScopeAuthority),
}

/// Capability classification for a candidate tool (`BotToolCapability`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotToolCapability {
    /// File tool capability.
    File {
        /// Read or write operation.
        operation: BotFileOperation,
        /// Exact target scope.
        scope: BotToolFileScope,
    },
    /// Shell execution capability.
    Shell {
        /// Working directory.
        working_directory: String,
        /// Shell fingerprint.
        shell_fingerprint: String,
        /// Shell exact fingerprint.
        shell_exact_fingerprint: String,
    },
    /// MCP tool capability.
    Mcp {
        /// Connection source ID.
        connection_source_id: String,
        /// Connection fingerprint.
        connection_fingerprint: String,
        /// Connection exact fingerprint.
        connection_exact_fingerprint: String,
        /// Exact tool grant.
        tool: BotRuntimeMcpToolAuthority,
    },
    /// Skill capability.
    Skill(BotRuntimeSkillAuthority),
    /// Ordinary capability (`web`, `browser`, `computer_use`, `schedules`, `subagents`, etc.).
    Other {
        /// Ordinary capability kind.
        ordinary_kind: String,
        /// Capability fingerprint.
        capability_fingerprint: String,
        /// Exact fingerprint.
        exact_fingerprint: String,
    },
}

/// Abstract executable agent tool for authority wrapping.
#[derive(Clone)]
pub struct BotAgentTool {
    /// Model-facing tool name.
    pub name: String,
    /// Human-readable label.
    pub label: String,
    /// Tool description.
    pub description: String,
    /// Execute handler receiving `(tool_call_id, params, signal)`.
    pub execute: Arc<dyn Fn(&str, Value, &BotAbortSignal) -> Result<String, String> + Send + Sync>,
}

impl BotAgentTool {
    /// Execute this tool.
    pub fn execute(&self, tool_call_id: &str, params: Value, signal: &BotAbortSignal) -> Result<String, String> {
        (self.execute)(tool_call_id, params, signal)
    }
}

/// A candidate tool offered to `filter_bot_agent_tools`.
#[derive(Clone)]
pub struct BotToolCandidate {
    /// Underlying tool.
    pub tool: BotAgentTool,
    /// Whether ordinary Aiden would expose this tool right now.
    pub available: bool,
    /// Positive capability classification.
    pub capability: BotToolCapability,
    /// Optional local resource incarnation check run immediately before admission revalidation.
    pub revalidate_resource: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
}

/// Admission port passed to tool/skill filtering (`BotToolAdmissionPort`).
#[derive(Clone)]
pub struct BotToolAdmissionPort {
    /// Effective authority.
    pub authority: BotRuntimeEffectiveAuthority,
    /// Abort signal for this admission.
    pub signal: BotAbortSignal,
    /// Live revalidation fence.
    pub revalidate_before_effect: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    /// Release callback.
    pub release: Arc<dyn Fn() + Send + Sync>,
}

fn exact_file_grant(authority: &BotRuntimeEffectiveAuthority, scope: &BotToolFileScope) -> bool {
    match scope {
        BotToolFileScope::BotHome { workspace_id } => {
            authority.files.bot_home && workspace_id == &authority.managed_home.workspace_id
        }
        BotToolFileScope::FullMac(s) => authority.files.full_mac.as_ref().is_some_and(|g| {
            g.source_id == s.source_id
                && g.scope_fingerprint == s.scope_fingerprint
                && g.exact_fingerprint == s.exact_fingerprint
        }),
        BotToolFileScope::ApprovedLocation(s) => authority.files.approved_locations.iter().any(|g| {
            g.source_id == s.source_id
                && g.scope_fingerprint == s.scope_fingerprint
                && g.exact_fingerprint == s.exact_fingerprint
        }),
    }
}

/// Exact positive match (`botToolCapabilityAllowed`). Unknown or changed resources fail closed.
pub fn bot_tool_capability_allowed(authority: &BotRuntimeEffectiveAuthority, capability: &BotToolCapability) -> bool {
    if authority.access_mode == "full" {
        let is_web = matches!(
            capability,
            BotToolCapability::Other { ordinary_kind, .. } if ordinary_kind == "web"
        );
        if !is_web {
            return true;
        }
    }
    match capability {
        BotToolCapability::File { scope, .. } => exact_file_grant(authority, scope),
        BotToolCapability::Shell { working_directory, shell_fingerprint, shell_exact_fingerprint } => {
            authority.shell.enabled
                && &authority.working_directory == working_directory
                && authority.shell.shell_fingerprint.as_deref() == Some(shell_fingerprint.as_str())
                && authority.shell.exact_fingerprint.as_deref() == Some(shell_exact_fingerprint.as_str())
        }
        BotToolCapability::Mcp { connection_source_id, connection_fingerprint, connection_exact_fingerprint, tool } => {
            authority.connections.iter().any(|conn| {
                conn.source_id == *connection_source_id
                    && conn.connection_fingerprint == *connection_fingerprint
                    && conn.exact_fingerprint == *connection_exact_fingerprint
                    && conn.tools.iter().any(|t| {
                        t.tool_id == tool.tool_id
                            && t.name == tool.name
                            && t.input_schema_fingerprint == tool.input_schema_fingerprint
                            && t.output_schema_fingerprint == tool.output_schema_fingerprint
                            && t.effect == tool.effect
                            && t.effect_fingerprint == tool.effect_fingerprint
                            && t.exact_fingerprint == tool.exact_fingerprint
                    })
            })
        }
        BotToolCapability::Skill(skill) => authority.skills.iter().any(|s| {
            s.source_id == skill.source_id
                && s.identity_fingerprint == skill.identity_fingerprint
                && s.content_fingerprint == skill.content_fingerprint
                && s.exact_fingerprint == skill.exact_fingerprint
        }),
        BotToolCapability::Other { ordinary_kind, capability_fingerprint, exact_fingerprint } => {
            authority.other_capabilities.iter().any(|o| {
                o.kind == *ordinary_kind
                    && o.capability_fingerprint == *capability_fingerprint
                    && o.exact_fingerprint == *exact_fingerprint
            })
        }
    }
}

fn abort_reason(signal: &BotAbortSignal) -> String {
    let r = signal.reason();
    if r.is_empty() { "Bot access changed while this tool was active.".to_owned() } else { r }
}

fn wrap_bot_tool(candidate: &BotToolCandidate, admission: &BotToolAdmissionPort) -> BotAgentTool {
    let inner_exec = candidate.tool.execute.clone();
    let revalidate_res = candidate.revalidate_resource.clone();
    let adm_sig = admission.signal.clone();
    let revalidate_adm = admission.revalidate_before_effect.clone();

    BotAgentTool {
        name: candidate.tool.name.clone(),
        label: candidate.tool.label.clone(),
        description: candidate.tool.description.clone(),
        execute: Arc::new(move |call_id, params, caller_sig| {
            if adm_sig.aborted() {
                return Err(abort_reason(&adm_sig));
            }
            if let Some(ref check_res) = revalidate_res {
                check_res()?;
            }
            revalidate_adm()?;
            if adm_sig.aborted() {
                return Err(abort_reason(&adm_sig));
            }
            let combined = BotAbortSignal::any(&[caller_sig.clone(), adm_sig.clone()]);
            inner_exec(call_id, params, &combined)
        }),
    }
}

/// Protect an already-admitted Bot tool (`protectAdmittedBotTool`).
pub fn protect_admitted_bot_tool(
    tool: BotAgentTool,
    admission: &BotToolAdmissionPort,
    revalidate_resource: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
) -> BotAgentTool {
    let candidate = BotToolCandidate {
        tool,
        available: true,
        capability: BotToolCapability::File {
            operation: BotFileOperation::Read,
            scope: BotToolFileScope::BotHome { workspace_id: admission.authority.managed_home.workspace_id.clone() },
        },
        revalidate_resource,
    };
    wrap_bot_tool(&candidate, admission)
}

/// Filter candidate tools against `admission` (`filterBotAgentTools`).
/// Ordinary (non-Bot) generations pass `None` and retain all candidates unchanged.
pub fn filter_bot_agent_tools(
    candidates: &[BotToolCandidate],
    admission: Option<&BotToolAdmissionPort>,
) -> Vec<BotAgentTool> {
    let Some(adm) = admission else {
        return candidates.iter().map(|c| c.tool.clone()).collect();
    };
    candidates
        .iter()
        .filter(|c| c.available && bot_tool_capability_allowed(&adm.authority, &c.capability))
        .map(|c| wrap_bot_tool(c, adm))
        .collect()
}

/// Registered skill in a skill registry snapshot (`RegisteredSkill`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredSkillRecord {
    /// Stable ID.
    pub stable_id: String,
    /// Invocation ID.
    pub invocation_id: String,
    /// Model-facing tool key.
    pub tool_key: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Instructions body.
    pub instructions: String,
    /// Source.
    pub source: String,
    /// Enabled flag.
    pub enabled: bool,
    /// Available flag.
    pub available: bool,
}

/// Catalog entry in a skill registry snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCatalogEntryRecord {
    /// Invocation ID.
    pub invocation_id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Source.
    pub source: String,
    /// Available flag.
    pub available: bool,
}

/// Skill registry snapshot (`SkillRegistrySnapshot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRegistrySnapshotRecord {
    /// Workspace ID.
    pub workspace_id: String,
    /// Workspace permission.
    pub workspace_permission: String,
    /// Revision.
    pub revision: String,
    /// Fingerprint.
    pub fingerprint: String,
    /// Catalog entries.
    pub catalog: Vec<SkillCatalogEntryRecord>,
    /// All skills.
    pub skills: Vec<RegisteredSkillRecord>,
    /// Available skills.
    pub available: Vec<RegisteredSkillRecord>,
}

/// Keep prompt disclosure, resources, and explicit slash-command resolution on the exact
/// same selected skill set as the published skill tool schemas (`filterBotSkillSnapshot`).
pub fn filter_bot_skill_snapshot(
    snapshot: &SkillRegistrySnapshotRecord,
    allowed_skill_tool_names: &HashSet<String>,
    admission: Option<&BotToolAdmissionPort>,
) -> SkillRegistrySnapshotRecord {
    if admission.is_none() {
        return snapshot.clone();
    }
    let skills: Vec<RegisteredSkillRecord> =
        snapshot.skills.iter().filter(|s| allowed_skill_tool_names.contains(&s.tool_key)).cloned().collect();
    let invocation_ids: HashSet<&str> = skills.iter().map(|s| s.invocation_id.as_str()).collect();
    let available: Vec<RegisteredSkillRecord> = snapshot
        .available
        .iter()
        .filter(|s| invocation_ids.contains(s.invocation_id.as_str()) && allowed_skill_tool_names.contains(&s.tool_key))
        .cloned()
        .collect();
    let catalog: Vec<SkillCatalogEntryRecord> =
        snapshot.catalog.iter().filter(|c| invocation_ids.contains(c.invocation_id.as_str())).cloned().collect();
    SkillRegistrySnapshotRecord {
        workspace_id: snapshot.workspace_id.clone(),
        workspace_permission: snapshot.workspace_permission.clone(),
        revision: snapshot.revision.clone(),
        fingerprint: snapshot.fingerprint.clone(),
        catalog,
        skills,
        available,
    }
}

/// Assert that an explicit skill invocation is allowed (`assertBotSkillInvocationAllowed`).
pub fn assert_bot_skill_invocation_allowed(
    skill_tool_name: &str,
    allowed_skill_tool_names: &HashSet<String>,
    admission: Option<&BotToolAdmissionPort>,
) -> Result<(), String> {
    if admission.is_some() && !allowed_skill_tool_names.contains(skill_tool_name) {
        return Err("This skill is not enabled for this Bot chat.".to_owned());
    }
    Ok(())
}

fn plain_digest(value: &Value) -> String {
    let mut h = Sha256::new();
    h.update(value.to_string().as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn same_exact_mcp_tool(
    grant: &BotRuntimeMcpToolAuthority,
    current: &crate::capability::catalog_core::BotCatalogMcpToolResource,
) -> bool {
    grant.tool_id == current.exact_fingerprint
        && grant.name == current.name
        && grant.input_schema_fingerprint == current.input_schema_fingerprint
        && grant.output_schema_fingerprint == current.output_schema_fingerprint
        && grant.effect == current.effect
        && grant.effect_fingerprint == current.effect_fingerprint
        && grant.exact_fingerprint == current.exact_fingerprint
}

/// Positive main-agent MCP join against a fresh exact catalog snapshot (`exactBotMcpToolNames`).
pub fn exact_bot_mcp_tool_names(
    authority: &BotRuntimeEffectiveAuthority,
    current_connections: &[BotCatalogConnectionResource],
    built_tools: &[McpAgentTool],
) -> Result<BTreeMap<String, BotRuntimeMcpToolAuthority>, String> {
    let mut by_identity: HashMap<(String, String), String> = HashMap::new();
    for tool in built_tools {
        if let Some(identity) = &tool.identity {
            by_identity.insert((identity.server_id.clone(), identity.tool_name.clone()), tool.name.clone());
        }
    }
    let mut result = BTreeMap::new();
    for conn in &authority.connections {
        let current = current_connections.iter().find(|c| {
            c.option.available
                && c.source_id == conn.source_id
                && c.connection_fingerprint == conn.connection_fingerprint
                && c.toolset_fingerprint == conn.toolset_fingerprint
                && c.exact_fingerprint == conn.exact_fingerprint
        });
        let Some(current) = current else {
            return Err("A selected Bot connection changed while this response was starting.".to_owned());
        };
        for grant in &conn.tools {
            let live_tool = current.tools.iter().find(|c| same_exact_mcp_tool(grant, c));
            let Some(live_tool) = live_tool else {
                return Err("A selected Bot connection tool changed while this response was starting.".to_owned());
            };
            let Some(name) = by_identity.get(&(conn.source_id.clone(), live_tool.name.clone())) else {
                continue;
            };
            if result.contains_key(name) {
                return Err("Selected Bot connection tool names overlap.".to_owned());
            }
            result.insert(name.clone(), grant.clone());
        }
    }
    Ok(result)
}

/// The exact grant facts one verified MCP tool's own schema and effect produce.
fn scope_tool_grant_facts(tool: &BotMcpScopeTool) -> BotRuntimeMcpToolAuthority {
    let output_schema_fingerprint = plain_digest(&json!({ "outputSchema": "not_declared" }));
    let (effect, effect_fingerprint) = match tool {
        BotMcpScopeTool::Read { .. } => ("read", plain_digest(&json!({ "effect": "read" }))),
        BotMcpScopeTool::Mutating { effect_profile, .. } => ("mutating", effect_profile.fingerprint.clone()),
    };
    let exact_fingerprint = bot_capability_facts_fingerprint(&json!({
        "name": tool.tool_name(),
        "inputSchemaFingerprint": tool.schema_hash(),
        "outputSchemaFingerprint": output_schema_fingerprint,
        "effect": effect,
        "effectFingerprint": effect_fingerprint,
    }));
    BotRuntimeMcpToolAuthority {
        tool_id: exact_fingerprint.clone(),
        name: tool.tool_name().to_owned(),
        effect: effect.to_owned(),
        input_schema_fingerprint: tool.schema_hash().to_owned(),
        output_schema_fingerprint,
        effect_fingerprint,
        exact_fingerprint,
    }
}

fn same_grant_facts(grant: &BotRuntimeMcpToolAuthority, facts: &BotRuntimeMcpToolAuthority) -> bool {
    grant.tool_id == facts.tool_id
        && grant.name == facts.name
        && grant.input_schema_fingerprint == facts.input_schema_fingerprint
        && grant.output_schema_fingerprint == facts.output_schema_fingerprint
        && grant.effect == facts.effect
        && grant.effect_fingerprint == facts.effect_fingerprint
        && grant.exact_fingerprint == facts.exact_fingerprint
}

/// The grant facts one live `tools/list` entry carries (`botMcpLiveToolGrantFacts`), or `None`
/// when the entry is unusable for a Bot (invalid name or schema, unsupported execution).
pub fn bot_mcp_live_tool_grant_facts(live: &BotMcpRemoteTool) -> Option<BotRuntimeMcpToolAuthority> {
    let normalized = normalize_subagent_mcp_inventory_v2(std::slice::from_ref(live), &str::to_owned).ok()?;
    let [tool] = normalized.as_slice() else { return None };
    Some(scope_tool_grant_facts(&tool.scope))
}

/// Whether one live MCP tool entry matches `grant` (`botMcpLiveToolMatchesGrant`).
pub fn bot_mcp_live_tool_matches_grant(grant: &BotRuntimeMcpToolAuthority, live: Option<&BotMcpRemoteTool>) -> bool {
    let Some(live) = live else {
        return false;
    };
    let Some(facts) = bot_mcp_live_tool_grant_facts(live) else {
        return false;
    };
    same_grant_facts(grant, &facts)
}

/// Narrow child subagent MCP inventory through fresh durable Bot identities and exact tool facts
/// (`filterExactBotSubagentMcpInventory`).
pub fn filter_exact_bot_subagent_mcp_inventory(
    authority: &BotRuntimeEffectiveAuthority,
    inventory: &[BotMcpScope],
    identities: &[BotMcpConnectionIdentity],
) -> Vec<BotMcpScope> {
    let mut out = Vec::new();
    for scope in inventory {
        let Some(identity) = identities.iter().find(|i| i.server_id == scope.server_id) else {
            continue;
        };
        let Some(conn) = authority
            .connections
            .iter()
            .find(|g| g.source_id == scope.server_id && g.connection_fingerprint == identity.connection_fingerprint)
        else {
            continue;
        };
        let tools: Vec<BotMcpScopeTool> = scope
            .tools
            .iter()
            .filter(|t| {
                let facts = scope_tool_grant_facts(t);
                conn.tools.iter().any(|g| same_grant_facts(g, &facts))
            })
            .cloned()
            .collect();
        if !tools.is_empty() {
            out.push(BotMcpScope {
                server_id: scope.server_id.clone(),
                connection_fingerprint: scope.connection_fingerprint.clone(),
                tools,
            });
        }
    }
    out
}

/// Exact fresh-catalog + runtime-registry join for model-facing skills (`exactBotSkillToolNames`).
pub fn exact_bot_skill_tool_names(
    authority: &BotRuntimeEffectiveAuthority,
    current_skills: &[BotCatalogSkillResource],
    runtime_skills: &[BotRuntimeResolvedSkill],
    snapshot: &SkillRegistrySnapshotRecord,
) -> Result<HashSet<String>, String> {
    let mut result = HashSet::new();
    for grant in &authority.skills {
        let current = current_skills.iter().find(|c| {
            c.option.available
                && c.source_id == grant.source_id
                && c.identity_fingerprint == grant.identity_fingerprint
                && c.content_fingerprint == grant.content_fingerprint
                && c.exact_fingerprint == grant.exact_fingerprint
        });
        let runtime = runtime_skills.iter().find(|r| r.skill.available && r.skill.source_id == grant.source_id);
        let (Some(_current), Some(runtime)) = (current, runtime) else {
            return Err("A selected Bot skill changed or is unavailable.".to_owned());
        };
        let registered = snapshot.available.iter().find(|r| r.stable_id == runtime.runtime_stable_id);
        let Some(registered) = registered else {
            return Err("A selected Bot skill changed while this response was starting.".to_owned());
        };
        if runtime.skill.label != registered.name
            || runtime.skill.description != registered.description
            || runtime.skill.instructions != registered.instructions
        {
            return Err("A selected Bot skill changed while this response was starting.".to_owned());
        }
        if !result.insert(registered.tool_key.clone()) {
            return Err("Selected Bot skill tool names overlap.".to_owned());
        }
    }
    Ok(result)
}

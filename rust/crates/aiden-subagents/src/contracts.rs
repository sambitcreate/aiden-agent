//! Model-facing subagent tool request/result contracts and strict independent validation
//! (1:1 port of `main/services/subagents/contracts.ts`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::safe_text::{is_safe_subagent_identifier, normalize_subagent_model_text};
use crate::wire::{
    SubagentAcceptanceStatus, SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunUsageSummaryV2,
    SubagentWatchdogStatus,
};

pub const MAX_SUBAGENT_TASKS_PER_CALL: usize = 4;
pub const MAX_SUBAGENT_LAUNCHES_PER_GENERATION: usize = 8;
pub const MAX_SUBAGENT_LABEL_CHARS: usize = 120;
pub const MAX_SUBAGENT_TASK_CHARS: usize = 8_000;
pub const MAX_SUBAGENT_SUMMARY_CHARS: usize = 8_000;
pub const MAX_SUBAGENT_TOOL_RESULT_CHARS: usize = 24_000;
pub const MAX_SUBAGENT_REQUESTED_TURNS: u32 = 128;
pub const MAX_SUBAGENT_REQUESTED_MCP_SERVERS: usize = 16;
pub const MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER: usize = 32;
pub const MAX_SUBAGENT_WAIT_TIMEOUT_MS: u64 = 30_000;
pub const MAX_SUBAGENT_STEER_INSTRUCTION_CHARS: usize = 8_000;

pub const SUBAGENT_SAFE_LABEL_PATTERN: &str =
    r"^(?!\s)(?![\s\S]*\s$)(?![\s\S]*[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069])[\s\S]+$";

pub const GENERATION_THINKING_LEVELS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentForkMode {
    Auto,
    Full,
    Pruned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRequestedMcpScope {
    pub server_id: String,
    pub tools: Vec<String>,
}

/// Model-facing positive capability request (`SubagentRequestedCapabilities`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRequestedCapabilities {
    pub workspace_read: bool,
    pub workspace_write: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate: Option<bool>,
    pub web: bool,
    pub mcp: Vec<SubagentRequestedMcpScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_mutations: Option<Vec<SubagentRequestedMcpScope>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentWorktreeModeRequest {
    Auto,
    Isolated,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentWorktreeRequest {
    pub mode: SubagentWorktreeModeRequest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentTaskRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_run_id: Option<String>,
    pub role: SubagentRole,
    pub label: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<SubagentRequestedCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<SubagentWorktreeRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentToolRequest {
    pub context: SubagentContextModeV2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_mode: Option<SubagentForkMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<SubagentExecutionModeV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<SubagentRequestedCapabilities>,
    pub tasks: Vec<SubagentTaskRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SubagentManagementToolAction {
    Status {
        #[serde(rename = "runId", default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        #[serde(rename = "groupId", default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
    },
    Wait {
        #[serde(rename = "runId", default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        #[serde(rename = "groupId", default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        #[serde(rename = "timeoutMs")]
        timeout_ms: u64,
    },
    Stop {
        #[serde(rename = "runId")]
        run_id: String,
    },
    Steer {
        #[serde(rename = "runId")]
        run_id: String,
        instruction: String,
    },
    Retry {
        #[serde(rename = "runId")]
        run_id: String,
    },
    Resume {
        #[serde(rename = "runId")]
        run_id: String,
        instruction: String,
    },
    Detach {
        #[serde(rename = "runId")]
        run_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTaskStatus {
    Completed,
    Failed,
    TimedOut,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentTaskResult {
    pub role: SubagentRole,
    pub label: String,
    pub status: SubagentTaskStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance_status: Option<SubagentAcceptanceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance_blockers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_blocker_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lsp_blockers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SubagentRunUsageSummaryV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watchdog_status: Option<SubagentWatchdogStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct ParseSubagentToolRequestOptions {
    pub allow_execution: bool,
    pub default_execution: Option<SubagentExecutionModeV2>,
    pub allow_structured_output: bool,
    pub allow_acceptance_gates: bool,
    pub allow_custom_agents: bool,
    pub allow_fork_mode: bool,
    /// The app's environment snapshot for the rollback flags (`process.env`); `None` means no
    /// overrides, so every flag keeps its default (on).
    pub env: Option<std::collections::HashMap<String, String>>,
}

impl Default for ParseSubagentToolRequestOptions {
    fn default() -> Self {
        Self {
            allow_execution: false,
            default_execution: None,
            allow_structured_output: true,
            allow_acceptance_gates: true,
            allow_custom_agents: true,
            allow_fork_mode: true,
            env: None,
        }
    }
}

/// `isSubagentModelKey` (one validator in TS, shared with model selection).
pub fn is_subagent_model_key(value: &str) -> bool {
    crate::model_selection::is_subagent_model_key(value)
}

pub fn is_valid_custom_agent_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_lowercase()
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

pub fn has_disallowed_label_char(value: &str) -> bool {
    value.chars().any(|ch| {
        let cp = ch as u32;
        cp <= 0x1f
            || (0x7f..=0x9f).contains(&cp)
            || cp == 0x061c
            || cp == 0x200e
            || cp == 0x200f
            || (0x2028..=0x202e).contains(&cp)
            || (0x2066..=0x2069).contains(&cp)
    })
}

fn bounded_text(value: Option<&Value>, field: &str, max_chars: usize) -> Result<String, String> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err(format!("Subagent {field} must contain between 1 and {max_chars} characters."));
    };
    let len = raw.chars().count();
    if len == 0 || len > max_chars {
        return Err(format!("Subagent {field} must contain between 1 and {max_chars} characters."));
    }
    if raw.trim().is_empty() || raw.contains('\0') || (field == "label" && raw.trim() != raw) {
        return Err(format!("Subagent {field} must contain visible text without NUL characters."));
    }
    if field == "label" && has_disallowed_label_char(raw) {
        return Err("Subagent label must be a single line without control characters.".to_owned());
    }
    let normalized = normalize_subagent_model_text(raw);
    if normalized.trim().is_empty() {
        return Err(format!("Subagent {field} must contain visible text."));
    }
    Ok(normalized)
}

fn bounded_identifier(value: Option<&Value>, field: &str) -> Result<String, String> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(format!("Invalid subagent {field}."));
    };
    let valid = !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if !valid {
        return Err(format!("Invalid subagent {field}."));
    }
    Ok(s.to_owned())
}

fn has_allowed_keys(obj: &serde_json::Map<String, Value>, req: &[&str], opt: &[&str]) -> bool {
    req.iter().all(|k| obj.contains_key(*k))
        && obj.keys().all(|k| req.contains(&k.as_str()) || opt.contains(&k.as_str()))
}

fn parse_mcp_lane(raw: &[Value], label: &str) -> Result<Vec<SubagentRequestedMcpScope>, String> {
    let mut server_ids = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some(obj) = entry.as_object() else {
            return Err(format!("Invalid subagent {label} request."));
        };
        if !has_allowed_keys(obj, &["serverId", "tools"], &[]) {
            return Err(format!("Invalid subagent {label} request."));
        }
        let Some(raw_tools) = obj.get("tools").and_then(Value::as_array) else {
            return Err(format!("Invalid subagent {label} request."));
        };
        if raw_tools.is_empty() || raw_tools.len() > MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER {
            return Err(format!("Invalid subagent {label} request."));
        }
        let server_id = bounded_identifier(obj.get("serverId"), &format!("{label} server request"))?;
        if !server_ids.insert(server_id.clone()) {
            return Err(format!("Duplicate subagent {label} server request."));
        }
        let mut tools = Vec::with_capacity(raw_tools.len());
        let mut seen_tools = HashSet::new();
        for t in raw_tools {
            let name = bounded_identifier(Some(t), &format!("{label} tool request"))?;
            if !seen_tools.insert(name.clone()) {
                return Err(format!("Duplicate subagent {label} tool request."));
            }
            tools.push(name);
        }
        out.push(SubagentRequestedMcpScope { server_id, tools });
    }
    Ok(out)
}

pub fn parse_subagent_requested_capabilities(value: &Value) -> Result<SubagentRequestedCapabilities, String> {
    let Some(obj) = value.as_object() else {
        return Err("Invalid subagent capability request.".to_owned());
    };
    if !has_allowed_keys(
        obj,
        &["workspaceRead"],
        &["web", "mcp", "workspaceWrite", "shell", "delegate", "mcpMutations"],
    ) {
        return Err("Invalid subagent capability request.".to_owned());
    }
    let Some(workspace_read) = obj.get("workspaceRead").and_then(Value::as_bool) else {
        return Err("Invalid subagent capability request.".to_owned());
    };
    let workspace_write = match obj.get("workspaceWrite") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| "Invalid subagent capability request.".to_owned())?,
    };
    let shell = match obj.get("shell") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| "Invalid subagent capability request.".to_owned())?),
    };
    let delegate = match obj.get("delegate") {
        None => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| "Invalid subagent capability request.".to_owned())?),
    };
    let web = match obj.get("web") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| "Invalid subagent capability request.".to_owned())?,
    };
    let mcp = match obj.get("mcp") {
        None => Vec::new(),
        Some(v) => {
            let arr = v
                .as_array()
                .filter(|a| a.len() <= MAX_SUBAGENT_REQUESTED_MCP_SERVERS)
                .ok_or_else(|| "Invalid subagent capability request.".to_owned())?;
            parse_mcp_lane(arr, "MCP read")?
        }
    };
    let mcp_mutations = match obj.get("mcpMutations") {
        None => None,
        Some(v) => {
            let arr = v
                .as_array()
                .filter(|a| a.len() <= MAX_SUBAGENT_REQUESTED_MCP_SERVERS)
                .ok_or_else(|| "Invalid subagent capability request.".to_owned())?;
            Some(parse_mcp_lane(arr, "MCP mutation")?)
        }
    };
    let read_pairs: HashSet<String> =
        mcp.iter().flat_map(|s| s.tools.iter().map(move |t| format!("{}\0{t}", s.server_id))).collect();
    if let Some(ref muts) = mcp_mutations
        && muts.iter().any(|s| s.tools.iter().any(|t| read_pairs.contains(&format!("{}\0{t}", s.server_id))))
    {
        return Err("Subagent MCP read and mutation requests must be disjoint.".to_owned());
    }
    Ok(SubagentRequestedCapabilities { workspace_read, workspace_write, shell, delegate, web, mcp, mcp_mutations })
}

fn lane_pairs(scopes: &[SubagentRequestedMcpScope]) -> HashSet<String> {
    scopes.iter().flat_map(|s| s.tools.iter().map(move |t| format!("{}\0{t}", s.server_id))).collect()
}

pub fn assert_subagent_capabilities_narrow_root(
    root: &SubagentRequestedCapabilities,
    task: &SubagentRequestedCapabilities,
) -> Result<(), String> {
    if (task.workspace_read && !root.workspace_read)
        || (task.workspace_write && !root.workspace_write)
        || (task.shell == Some(true) && root.shell != Some(true))
        || (task.delegate == Some(true) && root.delegate != Some(true))
        || (task.web && !root.web)
    {
        return Err("A subagent task capability request cannot widen its root request.".to_owned());
    }
    let root_reads = lane_pairs(&root.mcp);
    if lane_pairs(&task.mcp).iter().any(|p| !root_reads.contains(p)) {
        return Err("A subagent task MCP request cannot widen its root lane.".to_owned());
    }
    let root_muts = lane_pairs(root.mcp_mutations.as_deref().unwrap_or(&[]));
    if lane_pairs(task.mcp_mutations.as_deref().unwrap_or(&[])).iter().any(|p| !root_muts.contains(p)) {
        return Err("A subagent task MCP request cannot widen its root lane.".to_owned());
    }
    Ok(())
}

fn legacy_capabilities() -> SubagentRequestedCapabilities {
    SubagentRequestedCapabilities {
        workspace_read: true,
        workspace_write: false,
        shell: Some(false),
        delegate: Some(false),
        web: false,
        mcp: Vec::new(),
        mcp_mutations: None,
    }
}

fn role_default_capabilities(role: SubagentRole) -> SubagentRequestedCapabilities {
    let is_impl = role == SubagentRole::Implementer;
    SubagentRequestedCapabilities {
        workspace_read: true,
        workspace_write: is_impl,
        shell: Some(is_impl),
        delegate: Some(false),
        web: false,
        mcp: Vec::new(),
        mcp_mutations: None,
    }
}

fn narrow_to_root(
    task: &SubagentRequestedCapabilities,
    root: &SubagentRequestedCapabilities,
) -> SubagentRequestedCapabilities {
    let narrow_lane = |src: &[SubagentRequestedMcpScope], allowed_src: &[SubagentRequestedMcpScope]| {
        let allowed = lane_pairs(allowed_src);
        src.iter()
            .filter_map(|scope| {
                let tools: Vec<String> = scope
                    .tools
                    .iter()
                    .filter(|t| allowed.contains(&format!("{}\0{t}", scope.server_id)))
                    .cloned()
                    .collect();
                if tools.is_empty() {
                    None
                } else {
                    Some(SubagentRequestedMcpScope { server_id: scope.server_id.clone(), tools })
                }
            })
            .collect()
    };
    SubagentRequestedCapabilities {
        workspace_read: task.workspace_read && root.workspace_read,
        workspace_write: task.workspace_write && root.workspace_write,
        shell: Some(task.shell == Some(true) && root.shell == Some(true)),
        delegate: Some(task.delegate == Some(true) && root.delegate == Some(true)),
        web: task.web && root.web,
        mcp: narrow_lane(&task.mcp, &root.mcp),
        mcp_mutations: task
            .mcp_mutations
            .as_ref()
            .map(|m| narrow_lane(m, root.mcp_mutations.as_deref().unwrap_or(&[]))),
    }
}

fn merge_requested_mcp(values: &[SubagentRequestedCapabilities], mutations: bool) -> Vec<SubagentRequestedMcpScope> {
    let mut order: Vec<String> = Vec::new();
    let mut by_server: HashMap<String, Vec<String>> = HashMap::new();
    for val in values {
        let lane = if mutations { val.mcp_mutations.as_deref().unwrap_or(&[]) } else { &val.mcp };
        for scope in lane {
            let entry = by_server.entry(scope.server_id.clone()).or_insert_with(|| {
                order.push(scope.server_id.clone());
                Vec::new()
            });
            for t in &scope.tools {
                if !entry.contains(t) {
                    entry.push(t.clone());
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|sid| by_server.remove(&sid).map(|tools| SubagentRequestedMcpScope { server_id: sid, tools }))
        .collect()
}

fn infer_root_capabilities(tasks: &[SubagentTaskRequest]) -> Result<Option<SubagentRequestedCapabilities>, String> {
    if tasks.iter().all(|t| t.capabilities.is_none() && t.role != SubagentRole::Implementer) {
        return Ok(None);
    }
    let requested: Vec<SubagentRequestedCapabilities> =
        tasks.iter().map(|t| t.capabilities.clone().unwrap_or_else(|| role_default_capabilities(t.role))).collect();
    let mcp = merge_requested_mcp(&requested, false);
    let mcp_mutations = merge_requested_mcp(&requested, true);
    let read_pairs = lane_pairs(&mcp);
    if mcp_mutations.iter().any(|s| s.tools.iter().any(|t| read_pairs.contains(&format!("{}\0{t}", s.server_id)))) {
        return Err("Subagent MCP read and mutation requests must be disjoint across the batch.".to_owned());
    }
    Ok(Some(SubagentRequestedCapabilities {
        workspace_read: requested.iter().any(|v| v.workspace_read),
        workspace_write: requested.iter().any(|v| v.workspace_write),
        shell: Some(requested.iter().any(|v| v.shell == Some(true))),
        delegate: Some(requested.iter().any(|v| v.delegate == Some(true))),
        web: requested.iter().any(|v| v.web),
        mcp,
        mcp_mutations: if mcp_mutations.is_empty() { None } else { Some(mcp_mutations) },
    }))
}

/// Validates a model-facing `subagent` tool call (`parseSubagentToolRequest`).
pub fn parse_subagent_tool_request(
    input: &Value,
    options: &ParseSubagentToolRequestOptions,
) -> Result<SubagentToolRequest, String> {
    let Some(obj) = input.as_object() else {
        return Err("Invalid subagent request.".to_owned());
    };
    let mut opt_keys = vec!["action", "context", "capabilities"];
    if options.allow_execution {
        opt_keys.push("execution");
    }
    if options.allow_fork_mode {
        opt_keys.push("forkMode");
    }
    if !has_allowed_keys(obj, &["tasks"], &opt_keys) {
        return Err("Invalid subagent request.".to_owned());
    }
    if let Some(action) = obj.get("action")
        && action.as_str() != Some("run")
    {
        return Err("Invalid subagent request.".to_owned());
    }
    let resolved_context = match obj.get("context") {
        None => SubagentContextModeV2::Fresh,
        Some(v) => match v.as_str() {
            Some("fresh") => SubagentContextModeV2::Fresh,
            Some("fork") => SubagentContextModeV2::Fork,
            _ => return Err("Invalid subagent request.".to_owned()),
        },
    };
    let resolved_fork_mode = if options.allow_fork_mode {
        match obj.get("forkMode") {
            Some(v) => {
                let mode = match v.as_str() {
                    Some("auto") => SubagentForkMode::Auto,
                    Some("full") => SubagentForkMode::Full,
                    Some("pruned") => SubagentForkMode::Pruned,
                    _ => return Err("Invalid subagent forkMode. Use \"auto\", \"full\", or \"pruned\".".to_owned()),
                };
                if resolved_context != SubagentContextModeV2::Fork {
                    return Err("Subagent forkMode is only valid when context is \"fork\".".to_owned());
                }
                Some(mode)
            }
            None if resolved_context == SubagentContextModeV2::Fork => Some(SubagentForkMode::Auto),
            None => None,
        }
    } else {
        None
    };

    let explicit_execution = if options.allow_execution {
        match obj.get("execution") {
            None => None,
            Some(v) => match v.as_str() {
                Some("foreground") => Some(SubagentExecutionModeV2::Foreground),
                Some("background") => Some(SubagentExecutionModeV2::Background),
                _ => return Err("Invalid subagent request.".to_owned()),
            },
        }
    } else {
        None
    };
    let mut resolved_execution = explicit_execution.or(options.default_execution);

    let Some(raw_tasks) = obj.get("tasks").and_then(Value::as_array) else {
        return Err("Invalid subagent request.".to_owned());
    };
    if raw_tasks.is_empty() || raw_tasks.len() > MAX_SUBAGENT_TASKS_PER_CALL {
        return Err(format!("A subagent request must contain 1 to {MAX_SUBAGENT_TASKS_PER_CALL} tasks."));
    }

    let supplied_capabilities = match obj.get("capabilities") {
        None => None,
        Some(v) => Some(parse_subagent_requested_capabilities(v)?),
    };

    const TASK_OPT: &[&str] = &[
        "capabilities",
        "maxTurns",
        "model",
        "effort",
        "worktree",
        "outputSchema",
        "acceptance",
        "gate",
        "agent",
        "previousRunId",
    ];
    let mut parsed_tasks = Vec::with_capacity(raw_tasks.len());
    for entry in raw_tasks {
        let Some(tobj) = entry.as_object() else {
            return Err("Invalid subagent task fields.".to_owned());
        };
        if !has_allowed_keys(tobj, &["role", "label", "task"], TASK_OPT) {
            return Err("Invalid subagent task fields.".to_owned());
        }
        let role_str = tobj.get("role").and_then(Value::as_str).unwrap_or("");
        let role = SubagentRole::parse(role_str).ok_or_else(|| "Unknown subagent role.".to_owned())?;
        let agent = match tobj.get("agent") {
            None => None,
            Some(v) => {
                if !options.allow_custom_agents {
                    return Err("Custom subagents are unavailable for this run.".to_owned());
                }
                let s = v.as_str().filter(|n| is_valid_custom_agent_name(n)).ok_or_else(|| {
                    "Invalid subagent agent name. Use an approved agent name from action \"list\".".to_owned()
                })?;
                Some(s.to_owned())
            }
        };
        let model = match tobj.get("model") {
            None => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .filter(|m| is_subagent_model_key(m))
                    .ok_or_else(|| "Invalid subagent model. Use a model value from action \"list\".".to_owned())?;
                Some(s.to_owned())
            }
        };
        let effort = match tobj.get("effort") {
            None => None,
            Some(v) => {
                let s = v.as_str().filter(|e| GENERATION_THINKING_LEVELS.contains(e)).ok_or_else(|| {
                    format!("Invalid subagent effort. Use one of: {}.", GENERATION_THINKING_LEVELS.join(", "))
                })?;
                Some(s.to_owned())
            }
        };
        let max_turns = match tobj.get("maxTurns") {
            None => None,
            Some(v) => {
                let n = v
                    .as_u64()
                    .filter(|&n| n >= 1 && n <= u64::from(MAX_SUBAGENT_REQUESTED_TURNS))
                    .ok_or_else(|| "Invalid subagent turn budget.".to_owned())?;
                Some(n as u32)
            }
        };
        let output_schema = match tobj.get("outputSchema") {
            None => None,
            Some(v) => {
                // `(options.allowStructuredOutput ?? true) && subagentStructuredOutputEnabled()`.
                let enabled = options.env.as_ref().is_none_or(crate::feature_flag::subagent_structured_output_enabled);
                if !options.allow_structured_output || !enabled {
                    return Err("Subagent structured output (outputSchema) is unavailable.".to_owned());
                }
                Some(crate::structured_output::validate_and_freeze_subagent_output_schema(v)?.schema)
            }
        };
        let acceptance = if tobj.contains_key("acceptance") || tobj.contains_key("gate") {
            if !options.allow_acceptance_gates {
                return Err("Subagent acceptance gates are unavailable.".to_owned());
            }
            if tobj.contains_key("acceptance") && tobj.contains_key("gate") {
                return Err("Provide either acceptance or gate, not both.".to_owned());
            }
            // TS `parseSubagentAcceptanceInput(acceptance, gate, { allowAcceptanceGates })`: the
            // request carries the parsed spec, so a `gate` becomes its verified acceptance.
            crate::acceptance::parse_subagent_acceptance_input(
                tobj.get("acceptance"),
                tobj.get("gate"),
                Some(crate::acceptance::ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
            )?;
            match tobj.get("gate") {
                Some(gate) => Some(serde_json::json!({ "mode": "verified", "verify": gate })),
                None => tobj.get("acceptance").cloned(),
            }
        } else {
            None
        };
        let worktree = match tobj.get("worktree") {
            None => None,
            Some(v) => {
                let wobj = v.as_object().filter(|o| has_allowed_keys(o, &["mode"], &[])).ok_or_else(|| {
                    "Invalid subagent worktree request. Use mode \"auto\", \"isolated\", or \"none\".".to_owned()
                })?;
                let mode = match wobj.get("mode").and_then(Value::as_str) {
                    Some("auto") => SubagentWorktreeModeRequest::Auto,
                    Some("isolated") => SubagentWorktreeModeRequest::Isolated,
                    Some("none") => SubagentWorktreeModeRequest::None,
                    _ => {
                        return Err("Invalid subagent worktree request. Use mode \"auto\", \"isolated\", or \"none\"."
                            .to_owned());
                    }
                };
                Some(SubagentWorktreeRequest { mode })
            }
        };
        let previous_run_id = match tobj.get("previousRunId") {
            None => None,
            Some(v) => Some(bounded_identifier(Some(v), "previous run ID")?),
        };
        let capabilities = match tobj.get("capabilities") {
            None => None,
            Some(v) => Some(parse_subagent_requested_capabilities(v)?),
        };
        parsed_tasks.push(SubagentTaskRequest {
            previous_run_id,
            role,
            label: bounded_text(tobj.get("label"), "label", MAX_SUBAGENT_LABEL_CHARS)?,
            task: bounded_text(tobj.get("task"), "task", MAX_SUBAGENT_TASK_CHARS)?,
            max_turns,
            capabilities,
            model,
            effort,
            worktree,
            output_schema,
            acceptance,
            agent,
        });
    }

    if parsed_tasks.iter().any(|t| t.previous_run_id.is_some())
        && resolved_execution == Some(SubagentExecutionModeV2::Background)
    {
        if explicit_execution == Some(SubagentExecutionModeV2::Background) {
            return Err(
                "A helper follow-up (previousRunId) runs in the foreground. Omit execution or use \"foreground\"."
                    .to_owned(),
            );
        }
        resolved_execution = Some(SubagentExecutionModeV2::Foreground);
    }

    let inferred = if supplied_capabilities.is_some() { None } else { infer_root_capabilities(&parsed_tasks)? };
    let root_caps = supplied_capabilities.clone().or_else(|| inferred.clone()).unwrap_or_else(legacy_capabilities);

    let mut final_tasks = Vec::with_capacity(parsed_tasks.len());
    for mut task in parsed_tasks {
        let task_caps = match task.capabilities.take() {
            Some(explicit) => {
                assert_subagent_capabilities_narrow_root(&root_caps, &explicit)?;
                Some(explicit)
            }
            None if task.role != SubagentRole::Implementer && inferred.is_some() => {
                Some(narrow_to_root(&role_default_capabilities(task.role), &root_caps))
            }
            None => None,
        };
        let effective = task_caps.clone().unwrap_or_else(|| {
            if task.role == SubagentRole::Implementer {
                narrow_to_root(&role_default_capabilities(task.role), &root_caps)
            } else {
                root_caps.clone()
            }
        });
        if task.max_turns.is_some()
            && (effective.workspace_write
                || effective.shell == Some(true)
                || effective.delegate == Some(true)
                || effective.mcp_mutations.as_ref().is_some_and(|m| !m.is_empty()))
        {
            return Err("An explicit subagent turn budget requires read-only capabilities.".to_owned());
        }
        task.capabilities = task_caps;
        final_tasks.push(task);
    }

    Ok(SubagentToolRequest {
        context: resolved_context,
        fork_mode: resolved_fork_mode,
        execution: resolved_execution,
        capabilities: supplied_capabilities.or(inferred),
        tasks: final_tasks,
    })
}

/// Effective task capabilities (`effectiveSubagentTaskCapabilities`).
pub fn effective_subagent_task_capabilities(
    request: &SubagentToolRequest,
    task: &SubagentTaskRequest,
) -> SubagentRequestedCapabilities {
    let root = request.capabilities.clone().unwrap_or_else(|| role_default_capabilities(task.role));
    let mut effective = task.capabilities.clone().unwrap_or_else(|| {
        if task.role == SubagentRole::Implementer {
            narrow_to_root(&role_default_capabilities(task.role), &root)
        } else {
            root
        }
    });
    effective.delegate = Some(effective.delegate == Some(true));
    effective
}

/// Validates a model-facing management action (`parseSubagentManagementToolAction`).
pub fn parse_subagent_management_tool_action(input: &Value) -> Result<SubagentManagementToolAction, String> {
    let Some(obj) = input.as_object() else {
        return Err("Invalid subagent management action.".to_owned());
    };
    if !has_allowed_keys(obj, &["action"], &["runId", "groupId", "timeoutMs", "instruction"]) {
        return Err("Invalid subagent management action.".to_owned());
    }
    let action =
        obj.get("action").and_then(Value::as_str).ok_or_else(|| "Invalid subagent management action.".to_owned())?;
    let opt_id = |field: &str| -> Result<Option<String>, String> {
        match obj.get(field) {
            None => Ok(None),
            Some(v) => v
                .as_str()
                .filter(|id| is_safe_subagent_identifier(id))
                .map(|id| Some(id.to_owned()))
                .ok_or_else(|| format!("Invalid subagent {field}.")),
        }
    };
    let req_id = || -> Result<String, String> {
        obj.get("runId")
            .and_then(Value::as_str)
            .filter(|id| is_safe_subagent_identifier(id))
            .map(str::to_owned)
            .ok_or_else(|| "A valid subagent runId is required.".to_owned())
    };
    match action {
        "status" => {
            if obj.contains_key("timeoutMs") || obj.contains_key("instruction") {
                return Err("Action \"status\" accepts only optional runId or groupId.".to_owned());
            }
            let run_id = opt_id("runId")?;
            let group_id = opt_id("groupId")?;
            if run_id.is_some() && group_id.is_some() {
                return Err("Action \"status\" accepts either runId or groupId, not both.".to_owned());
            }
            Ok(SubagentManagementToolAction::Status { run_id, group_id })
        }
        "wait" => {
            if obj.contains_key("instruction") {
                return Err("Action \"wait\" does not accept instruction.".to_owned());
            }
            let run_id = opt_id("runId")?;
            let group_id = opt_id("groupId")?;
            if run_id.is_some() == group_id.is_some() {
                return Err("Action \"wait\" requires exactly one of runId or groupId.".to_owned());
            }
            let timeout_ms = match obj.get("timeoutMs") {
                None => MAX_SUBAGENT_WAIT_TIMEOUT_MS,
                Some(v) => {
                    v.as_u64().filter(|&ms| (1..=MAX_SUBAGENT_WAIT_TIMEOUT_MS).contains(&ms)).ok_or_else(|| {
                        format!(
                            "Subagent wait timeoutMs must be an integer between 1 and {MAX_SUBAGENT_WAIT_TIMEOUT_MS}."
                        )
                    })?
                }
            };
            Ok(SubagentManagementToolAction::Wait { run_id, group_id, timeout_ms })
        }
        "stop" | "retry" | "detach" => {
            if obj.contains_key("groupId") || obj.contains_key("timeoutMs") || obj.contains_key("instruction") {
                return Err(format!("Action \"{action}\" accepts only runId."));
            }
            let run_id = req_id()?;
            Ok(match action {
                "stop" => SubagentManagementToolAction::Stop { run_id },
                "retry" => SubagentManagementToolAction::Retry { run_id },
                _ => SubagentManagementToolAction::Detach { run_id },
            })
        }
        "steer" | "resume" => {
            if obj.contains_key("groupId") || obj.contains_key("timeoutMs") {
                return Err(format!("Action \"{action}\" accepts only runId and instruction."));
            }
            let run_id = req_id()?;
            let raw = obj
                .get("instruction")
                .and_then(Value::as_str)
                .filter(|s| {
                    !s.trim().is_empty()
                        && s.chars().count() <= MAX_SUBAGENT_STEER_INSTRUCTION_CHARS
                        && !s.contains('\0')
                        && normalize_subagent_model_text(s).len() == s.len()
                })
                .ok_or_else(|| "Invalid subagent instruction.".to_owned())?;
            let instruction = raw.trim().to_owned();
            Ok(if action == "steer" {
                SubagentManagementToolAction::Steer { run_id, instruction }
            } else {
                SubagentManagementToolAction::Resume { run_id, instruction }
            })
        }
        _ => Err("Invalid subagent management action.".to_owned()),
    }
}

//! Cache-stable `subagent` tool declaration, schema builder, and `action: "list"` inventory
//! (1:1 port of `main/services/subagents/subagent-tool.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::contracts::{
    GENERATION_THINKING_LEVELS, MAX_SUBAGENT_LABEL_CHARS, MAX_SUBAGENT_REQUESTED_MCP_SERVERS,
    MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER, MAX_SUBAGENT_REQUESTED_TURNS, MAX_SUBAGENT_STEER_INSTRUCTION_CHARS,
    MAX_SUBAGENT_TASK_CHARS, MAX_SUBAGENT_TASKS_PER_CALL, MAX_SUBAGENT_WAIT_TIMEOUT_MS, SUBAGENT_SAFE_LABEL_PATTERN,
};
use crate::custom_agents::MAX_CUSTOM_AGENT_NAME_CHARS;
use crate::request_capabilities_v2::SubagentRequestableMcpInventoryV2;
use crate::role_catalog::SUBAGENT_PARENT_SECURITY_GUIDANCE;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentModelChoice {
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub model_label: String,
}

impl SubagentModelChoice {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.model_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentModelToolOptions {
    pub models: Vec<SubagentModelChoice>,
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedCustomAgentInventoryItem {
    pub name: String,
    pub base_role: String,
    pub description: String,
    pub source: String,
}

/// One finished helper entry returned by `action: "list"` (`listHelpers`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHelperInventoryItem {
    pub run_id: String,
    pub label: String,
    pub role: String,
}

#[derive(Debug, Clone, Default)]
pub struct SubagentToolDeclarationOptions {
    pub list_helpers: bool,
    pub mcp_mutations_declared: Option<bool>,
    pub model_choice_declared: Option<bool>,
    pub worktree_declared: bool,
    pub background_declared: bool,
    /// `execution: "foreground"` alone, for a goal's round: its turn rules refuse a call without it
    /// (`subagentCallLaunchesBackground`), and main's schema there has no such field to pass.
    pub foreground_declared: bool,
    pub structured_output_declared: bool,
    pub acceptance_gates_declared: bool,
    pub custom_agents_declared: bool,
    pub fork_mode_declared: bool,
    pub pipelines_declared: bool,
    pub workflow_scripts_declared: bool,
    pub workflow_resume_declared: bool,
}

pub type SubagentToolExecuteFn =
    Arc<dyn Fn(Value) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;

/// Built `subagent` tool declaration + executor.
pub struct SubagentToolDeclaration {
    pub name: &'static str,
    pub label: &'static str,
    pub description: String,
    pub parameters: Value,
    mcp_inventory: Vec<SubagentRequestableMcpInventoryV2>,
    mcp_mutation_inventory: Vec<SubagentRequestableMcpInventoryV2>,
    model_options: Option<SubagentModelToolOptions>,
    custom_agents: Option<Vec<ApprovedCustomAgentInventoryItem>>,
    custom_agent_lister: Option<CustomAgentListerFn>,
    list_helpers_declared: bool,
    helper_lister: Option<HelperListerFn>,
    execute_fn: SubagentToolExecuteFn,
}

/// `listCustomAgents` executor hook: approved custom agents for the live workspace, read on each
/// `action: "list"` so the tool schema and description stay cache-stable.
pub type CustomAgentListerFn =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Vec<ApprovedCustomAgentInventoryItem>> + Send>> + Send + Sync>;

/// `listHelpers` declaration hook: finished helpers for this chat, read live on each
/// `action: "list"` so the tool schema and description stay cache-stable.
pub type HelperListerFn = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Vec<SubagentHelperInventoryItem>, String>> + Send>> + Send + Sync,
>;

impl SubagentToolDeclaration {
    /// Model-facing subagent tool is always sequential (`executionMode: "sequential"`).
    pub fn execution_mode(&self) -> &'static str {
        "sequential"
    }

    /// Attaches the `listCustomAgents` hook used by `action: "list"`.
    #[must_use]
    pub fn with_custom_agent_lister(mut self, lister: CustomAgentListerFn) -> Self {
        self.custom_agent_lister = Some(lister);
        self
    }

    /// Attaches the `listHelpers` hook used by `action: "list"` when `list_helpers` is declared.
    #[must_use]
    pub fn with_helper_lister(mut self, lister: HelperListerFn) -> Self {
        self.helper_lister = Some(lister);
        self
    }

    /// Executes the tool: `"list"` returns live JSON inventory without launching; anything else
    /// forwards to the supervisor executor.
    pub async fn execute(&self, _tool_call_id: &str, params: Value) -> Result<String, String> {
        if params.as_object().and_then(|o| o.get("action")).and_then(Value::as_str) == Some("list") {
            let listed = match self.custom_agent_lister.as_ref() {
                Some(lister) => Some(lister().await),
                None => self.custom_agents.clone(),
            };
            let mut inv = subagent_tool_inventory(
                &self.mcp_inventory,
                &self.mcp_mutation_inventory,
                self.model_options.as_ref(),
                listed.as_deref(),
            );
            if self.list_helpers_declared
                && let Some(lister) = self.helper_lister.as_ref()
            {
                let helpers = lister().await?;
                if let Some(obj) = inv.as_object_mut() {
                    obj.insert("helpers".into(), serde_json::to_value(&helpers).unwrap_or(json!([])));
                }
            }
            return serde_json::to_string(&inv).map_err(|e| e.to_string());
        }
        (self.execute_fn)(params).await
    }
}

/// Builds the live JSON payload returned by `action: "list"` (`subagentToolInventory`).
pub fn subagent_tool_inventory(
    mcp_inventory: &[SubagentRequestableMcpInventoryV2],
    mcp_mutation_inventory: &[SubagentRequestableMcpInventoryV2],
    model_options: Option<&SubagentModelToolOptions>,
    custom_agents: Option<&[ApprovedCustomAgentInventoryItem]>,
) -> Value {
    let models = model_options.map(|o| o.models.as_slice()).unwrap_or(&[]);
    let mut obj = Map::new();
    obj.insert("status".into(), json!("listed"));
    obj.insert("mcp".into(), serde_json::to_value(mcp_inventory).unwrap_or(json!([])));
    obj.insert("mcpMutations".into(), serde_json::to_value(mcp_mutation_inventory).unwrap_or(json!([])));
    if let Some(first) = models.first() {
        obj.insert("currentModel".into(), json!(first.key()));
    }
    let model_entries: Vec<Value> = models
        .iter()
        .map(|m| {
            json!({
                "model": m.key(),
                "label": m.model_label,
                "provider": m.provider_label,
            })
        })
        .collect();
    obj.insert("models".into(), Value::Array(model_entries));
    let efforts = model_options.map(|o| o.efforts.clone()).unwrap_or_default();
    obj.insert("efforts".into(), serde_json::to_value(efforts).unwrap_or(json!([])));
    if let Some(agents) = custom_agents {
        obj.insert("agents".into(), serde_json::to_value(agents).unwrap_or(json!([])));
    }
    Value::Object(obj)
}

fn mcp_scope_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["serverId", "tools"],
        "properties": {
            "serverId": {
                "type": "string",
                "minLength": 1,
                "description": "Exact server ID from action \"list\"."
            },
            "tools": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER,
                "items": {
                    "type": "string",
                    "minLength": 1,
                    "description": description
                }
            }
        }
    })
}

fn capability_schema(
    write_enabled: bool,
    mutations_declared: bool,
    shell_enabled: bool,
    delegation_enabled: bool,
) -> Value {
    let mut props = Map::new();
    props.insert(
        "workspaceRead".into(),
        json!({
            "type": "boolean",
            "description": "Request bounded read-only access to the selected workspace."
        }),
    );
    if write_enabled {
        props.insert(
            "workspaceWrite".into(),
            json!({
                "type": "boolean",
                "description": "Request foreground workspace-write authority. Implementer uses one run-scoped grant in Ask or implicit Full access; other roles require exact one-shot approval. Changed targets are refused."
            }),
        );
    }
    if shell_enabled {
        props.insert(
            "shell".into(),
            json!({
                "type": "boolean",
                "description": "Request full-host command execution. Implementer uses one run-scoped grant in Ask or implicit Full access; other roles require exact Allow once. Commands are not OS-sandboxed or rolled back."
            }),
        );
    }
    if delegation_enabled {
        props.insert(
            "delegate".into(),
            json!({
                "type": "boolean",
                "description": "Request one bounded foreground nesting level. Only a depth-1 child may receive a child-safe delegation tool; depth-2 children cannot delegate."
            }),
        );
    }
    props.insert(
        "web".into(),
        json!({
            "type": "boolean",
            "description": "Request host-proxied web search. Every exact call still needs approval."
        }),
    );
    props.insert(
        "mcp".into(),
        json!({
            "type": "array",
            "maxItems": MAX_SUBAGENT_REQUESTED_MCP_SERVERS,
            "items": mcp_scope_schema("Exact server-declared read-only tool name listed for this server by action \"list\".")
        }),
    );
    if mutations_declared {
        props.insert(
            "mcpMutations".into(),
            json!({
                "type": "array",
                "maxItems": MAX_SUBAGENT_REQUESTED_MCP_SERVERS,
                "description": "Request exact foreground mutating MCP tools. Calls are never retried automatically and have no rollback.",
                "items": mcp_scope_schema("Exact mutating tool name listed for this server by action \"list\". Every call requires attended one-shot approval.")
            }),
        );
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["workspaceRead"],
        "properties": Value::Object(props)
    })
}

/// Request limits of `workflow-lanes-core.ts`, `workflow-script-ast.ts` and `subagent-runs.ts`. The
/// parser that enforces them is in `aiden-subagent-tools`, which depends on this crate; the
/// declaration golden holds both to main's numbers.
const MAX_SUBAGENT_WORKFLOW_ID_CHARS: usize = 64;
const MAX_WORKFLOW_LANES: usize = 8;
const MAX_STAGES_PER_LANE: usize = 8;
const MIN_WORKFLOW_STAGE0_CONCURRENCY: usize = 1;
const MAX_WORKFLOW_STAGE0_CONCURRENCY: usize = 4;
const MAX_WORKFLOW_BLOCK_ON_VERDICTS: usize = 16;
const MAX_WORKFLOW_SCRIPT_BYTES: usize = 65_536;
const WORKFLOW_ISOLATION_MODES: [&str; 2] = ["shared", "lane-worktree"];
const WORKFLOW_HANDOFF_MODES: [&str; 3] = ["none", "previous_summary", "previous_structured_only"];

fn described(mut schema: Value, description: &str) -> Value {
    if let Some(object) = schema.as_object_mut() {
        object.insert("description".into(), json!(description));
    }
    schema
}

/// The `action` description: main words it for each set of declared actions.
fn action_description(declaration: &SubagentToolDeclarationOptions) -> &'static str {
    match (
        declaration.background_declared,
        declaration.pipelines_declared,
        declaration.pipelines_declared && declaration.workflow_scripts_declared,
    ) {
        (true, true, true) => {
            "\"run\" (default) launches tasks; \"list\" returns requestable MCP tools, models and efforts; \"run_pipeline\" executes a declarative multi-stage lane pipeline; \"run_workflow\" executes a sandboxed JS workflow or named resource (\"validate_workflow\" dry-checks with zero launches); \"status\", \"wait\", \"stop\", \"steer\", \"retry\", \"resume\", and \"detach\" manage existing subagent runs."
        }
        (true, true, false) => {
            "\"run\" (default) launches tasks; \"list\" returns requestable MCP tools, models and efforts; \"run_pipeline\" executes a declarative multi-stage lane pipeline; \"status\", \"wait\", \"stop\", \"steer\", \"retry\", \"resume\", and \"detach\" manage existing subagent runs."
        }
        (true, false, _) => {
            "\"run\" (default) launches tasks; \"list\" returns requestable MCP tools, models and efforts; \"status\", \"wait\", \"stop\", \"steer\", \"retry\", \"resume\", and \"detach\" manage existing subagent runs."
        }
        (false, true, true) => {
            "\"list\" returns the requestable MCP tools, models and efforts and launches nothing; \"run_pipeline\" executes a declarative multi-stage lane pipeline; \"run_workflow\" executes a sandboxed JS workflow or named resource (\"validate_workflow\" dry-checks with zero launches); \"run\" (the default) launches the tasks."
        }
        (false, true, false) => {
            "\"list\" returns the requestable MCP tools, models and efforts and launches nothing; \"run_pipeline\" executes a declarative multi-stage lane pipeline; \"run\" (the default) launches the tasks."
        }
        (false, false, _) => {
            "\"list\" returns the requestable MCP tools, models and efforts and launches nothing; \"run\" (the default) launches the tasks."
        }
    }
}

fn safe_label_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_SUBAGENT_LABEL_CHARS,
        "pattern": SUBAGENT_SAFE_LABEL_PATTERN
    })
}

/// `reuseFrom` on a pipeline or a workflow.
fn reuse_from_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_SUBAGENT_WORKFLOW_ID_CHARS,
        "description": "Optional prior workflow ID in this same chat and workspace whose verified completed steps may be reused."
    })
}

/// The `pipeline` object of action `run_pipeline`: lanes of stages, with the task fields that are
/// declared for this chat.
fn pipeline_schema(
    declaration: &SubagentToolDeclarationOptions,
    model_choice_declared: bool,
    roles: &[&str],
    capabilities: &Value,
    gate_schemas: Option<&(Value, Value)>,
) -> Value {
    let mut stage = Map::new();
    stage.insert("key".into(), json!({ "type": "string", "minLength": 1, "maxLength": 64 }));
    stage.insert("role".into(), json!({ "type": "string", "enum": roles }));
    stage.insert("label".into(), safe_label_schema());
    stage.insert("task".into(), json!({ "type": "string", "minLength": 1, "maxLength": MAX_SUBAGENT_TASK_CHARS }));
    stage
        .insert("maxTurns".into(), json!({ "type": "integer", "minimum": 1, "maximum": MAX_SUBAGENT_REQUESTED_TURNS }));
    stage.insert("capabilities".into(), capabilities.clone());
    if model_choice_declared {
        stage.insert("model".into(), json!({ "type": "string", "minLength": 1 }));
        stage.insert("effort".into(), json!({ "type": "string", "enum": GENERATION_THINKING_LEVELS }));
    }
    if declaration.structured_output_declared {
        stage
            .insert("outputSchema".into(), json!({ "type": "object", "properties": {}, "additionalProperties": true }));
    }
    if let Some((acceptance, gate)) = gate_schemas {
        stage.insert("acceptance".into(), acceptance.clone());
        stage.insert("gate".into(), gate.clone());
    }
    if declaration.custom_agents_declared {
        stage.insert(
            "agent".into(),
            json!({ "type": "string", "minLength": 1, "maxLength": MAX_CUSTOM_AGENT_NAME_CHARS }),
        );
    }
    stage.insert("handoff".into(), json!({ "type": "string", "enum": WORKFLOW_HANDOFF_MODES }));
    stage.insert(
        "blockOnVerdicts".into(),
        json!({
            "type": "array",
            "minItems": 1,
            "maxItems": MAX_WORKFLOW_BLOCK_ON_VERDICTS,
            "items": { "type": "string", "minLength": 1, "maxLength": 32 }
        }),
    );

    let mut pipeline = Map::new();
    pipeline.insert("label".into(), described(safe_label_schema(), "Short user-facing label for this pipeline."));
    pipeline.insert("context".into(), json!({ "type": "string", "enum": ["fresh", "fork"] }));
    if declaration.fork_mode_declared {
        // Stages never fork the warm cache: only "auto" and "pruned".
        pipeline.insert("forkMode".into(), json!({ "type": "string", "enum": ["auto", "pruned"] }));
    }
    pipeline.insert("execution".into(), json!({ "type": "string", "enum": ["foreground"] }));
    pipeline.insert(
        "concurrency".into(),
        json!({
            "type": "integer",
            "minimum": MIN_WORKFLOW_STAGE0_CONCURRENCY,
            "maximum": MAX_WORKFLOW_STAGE0_CONCURRENCY,
            "description": format!(
                "Stage-0 lane fan-out concurrency ({MIN_WORKFLOW_STAGE0_CONCURRENCY}..{MAX_WORKFLOW_STAGE0_CONCURRENCY})."
            )
        }),
    );
    pipeline.insert(
        "failFast".into(),
        json!({
            "type": "boolean",
            "description": "When true, a blocked or failed lane cancels sibling lanes; default false isolates failures per lane."
        }),
    );
    pipeline.insert(
        "isolation".into(),
        json!({
            "type": "string",
            "enum": WORKFLOW_ISOLATION_MODES,
            "description": "Default lane isolation: \"shared\" or \"lane-worktree\" (one Git worktree per lane shared across sequential stages)."
        }),
    );
    pipeline.insert("capabilities".into(), capabilities.clone());
    if declaration.workflow_resume_declared {
        pipeline.insert("reuseFrom".into(), reuse_from_schema());
    }
    pipeline.insert(
        "lanes".into(),
        json!({
            "type": "array",
            "minItems": 1,
            "maxItems": MAX_WORKFLOW_LANES,
            "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["laneId", "stages"],
                "properties": {
                    "laneId": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "label": safe_label_schema(),
                    "isolation": { "type": "string", "enum": WORKFLOW_ISOLATION_MODES },
                    "stages": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_STAGES_PER_LANE,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["key", "role", "task"],
                            "properties": Value::Object(stage)
                        }
                    }
                }
            }
        }),
    );
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["lanes"],
        "description": "Required when action is \"run_pipeline\".",
        "properties": Value::Object(pipeline)
    })
}

/// The `workflow` object of actions `run_workflow` and `validate_workflow`.
fn workflow_schema(declaration: &SubagentToolDeclarationOptions, capabilities: &Value) -> Value {
    let mut workflow = Map::new();
    workflow.insert(
        "script".into(),
        json!({
            "type": "string",
            "minLength": 1,
            "maxLength": MAX_WORKFLOW_SCRIPT_BYTES,
            "description": "Ad-hoc sandboxed JS async body (<= 64 KiB; no import/export/eval/Function/nested async; runs.host forbidden)."
        }),
    );
    workflow.insert(
        "resource".into(),
        json!({
            "type": "string",
            "minLength": 1,
            "maxLength": 64,
            "description": "Built-in named resource (\"parallel\", \"review-loop\", \"verify-and-fix\") or project .aiden/workflows/<name>.mjs resource."
        }),
    );
    workflow.insert("label".into(), safe_label_schema());
    workflow.insert(
        "args".into(),
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": true,
            "description": "Plain JSON args object (<= 16 KiB, <= 16 fields, <= 64 items, depth <= 8)."
        }),
    );
    workflow.insert("isolation".into(), json!({ "type": "string", "enum": WORKFLOW_ISOLATION_MODES }));
    workflow.insert("capabilities".into(), capabilities.clone());
    if declaration.workflow_resume_declared {
        workflow.insert("reuseFrom".into(), reuse_from_schema());
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "description": "Required when action is \"run_workflow\" or \"validate_workflow\".",
        "properties": Value::Object(workflow)
    })
}

/// Creates the cache-stable `subagent` tool declaration (`createSubagentTool`).
#[allow(clippy::too_many_arguments)]
pub fn create_subagent_tool(
    execute_fn: SubagentToolExecuteFn,
    mcp_inventory: Vec<SubagentRequestableMcpInventoryV2>,
    write_enabled: bool,
    mcp_mutation_inventory: Vec<SubagentRequestableMcpInventoryV2>,
    shell_enabled: bool,
    delegation_enabled: bool,
    model_options: Option<SubagentModelToolOptions>,
    declaration: SubagentToolDeclarationOptions,
) -> SubagentToolDeclaration {
    let mutations_declared = declaration.mcp_mutations_declared.unwrap_or(!mcp_mutation_inventory.is_empty());
    let model_choice_declared = declaration.model_choice_declared.unwrap_or(model_options.is_some());
    let caps = capability_schema(write_enabled, mutations_declared, shell_enabled, delegation_enabled);

    let implementer_available = write_enabled || shell_enabled;
    let roles: Vec<&str> = if implementer_available {
        vec!["scout", "planner", "reviewer", "implementer"]
    } else {
        vec!["scout", "planner", "reviewer"]
    };
    let role_description = if implementer_available {
        "Delegate 1–4 bounded tasks to scout, planner, reviewer, or implementer agents. Omitted task capabilities use role defaults: scout/planner/reviewer read-only; implementer requests workspace writes and shell, with no web, MCP, or nesting. When the batch root is omitted, Aiden infers only their exact union. Full workspace permission authorizes implementer writes and shell for the run; Ask requests one separate grant per lane on first use. All requests remain within parent authority and rollout flags."
    } else {
        "Delegate 1–4 bounded tasks to scout, planner, or reviewer agents. Omitted task capabilities use read-only role defaults. When the batch root is omitted, Aiden infers only their exact union. The implementer role is unavailable for this response because neither workspace writes nor shell can be requested."
    };
    let write_description = if write_enabled {
        "When the user asks a helper to change files, request workspaceWrite for that task. For file edits alone leave shell off. Workspace-write is a positive foreground authority request; implementer uses a run grant while other roles require exact one-shot owner approval. Only write_file/edit_file calls are exposed. "
    } else {
        ""
    };
    let shell_description = if shell_enabled {
        "Shell is a positive full-host execution request: implementer uses a run grant while other roles require exact Allow once. Commands use only a minimal environment, are not OS-sandboxed or rolled back, may use arbitrary network access, and deliberately detached processes may survive cancellation. "
    } else {
        ""
    };
    let delegation_description = if delegation_enabled {
        "Delegation is a positive foreground request. A permitted depth-1 child may launch one bounded depth-2 batch with fresh context by default or an explicit immutable user-visible fork; depth-2 children cannot delegate. "
    } else {
        ""
    };
    let model_description = if model_choice_declared {
        "Omit model and effort unless the user asks for a specific model or reasoning effort; children inherit the current model by default. Action \"list\" returns the requestable models and efforts; when it lists none, omit both. Put model and effort inside each requested task. A different model starts at its own default effort. An unsupported model or effort fails the batch. Model choice never changes a child's permissions or approvals. "
    } else {
        ""
    };
    let task_fields = if model_choice_declared {
        "role, label, task, optional maxTurns, optional narrower capabilities, optional model, and optional effort"
    } else {
        "role, label, task, optional maxTurns, and optional narrower capabilities"
    };
    let execution_description = if declaration.background_declared {
        "Subagents run in the background by default and return immediately. Reports arrive as notices in this chat — do not poll in a loop. Pass execution: \"foreground\" only when you need the result synchronously in this turn. Management actions: \"status\", \"wait\" (<=30s), \"stop\", \"steer\" (<=8000 chars), \"retry\", \"resume\" (fresh run with bounded prior transcript + instruction), and \"detach\" (move an eligible foreground run to the background). Timing, deadlines, and run IDs are host-owned. A read-only task may request maxTurns up to 128; omission keeps 24 turns. Never send deadline or other budget fields. "
    } else if declaration.foreground_declared {
        "Helpers run in this turn only. Always pass execution: \"foreground\". Timing, deadlines, and run IDs are host-owned. A read-only task may request maxTurns up to 128; omission keeps 24 turns. Never send deadline or other budget fields. "
    } else {
        "Timing, deadlines, and run IDs are host-owned. A read-only task may request maxTurns up to 128; omission keeps 24 turns. Never send execution, deadline, or other budget fields. "
    };
    let structured_output_description = if declaration.structured_output_declared {
        "A task may include an optional outputSchema (JSON Schema <= 16 KiB, no regex keywords, local #/$defs only) requiring the child to call submit_result with matching JSON. "
    } else {
        ""
    };
    let acceptance_description = if declaration.acceptance_gates_declared {
        "A task may include acceptance (\"auto\" | \"none\" | \"attested\" | \"checked\" | { mode, verify, reviewRequired }) or shorthand gate (never both). Background writers default to checked + independent reviewer unless acceptance: \"none\" is passed; foreground writers default to checked. "
    } else {
        ""
    };
    let custom_agents_description = if declaration.custom_agents_declared {
        "A task may optionally specify an approved custom agent name via agent (discoverable via action \"list\"); custom agents can only narrow their baseRole and never widen capabilities or bypass approvals. "
    } else {
        ""
    };
    let fork_mode_description = if declaration.fork_mode_declared {
        "When context is \"fork\", optional forkMode (\"auto\" default, \"full\", or \"pruned\") controls whether Aiden reuses the warm parent prompt cache (\"full\") or falls back to a bounded 64 KiB redacted projection (\"pruned\"). "
    } else {
        ""
    };
    let pipelines_description = if declaration.pipelines_declared {
        "Use action \"run_pipeline\" with a declarative pipeline ({ lanes, concurrency, failFast, isolation }) to run up to 8 parallel lanes of sequential stages (up to 8 stages/lane, 32 total) in-process without parent round-trips; \"lane-worktree\" shares one Git worktree per lane while keeping reviewer stages read-only. "
    } else {
        ""
    };
    let workflow_scripts_description = if declaration.pipelines_declared && declaration.workflow_scripts_declared {
        "Use action \"run_workflow\" (or \"validate_workflow\" for dry checks with zero launches) with workflow ({ script | resource, args?, label?, capabilities?, isolation? }) for sandboxed JS workflows or built-in named resources (\"parallel\", \"review-loop\", \"verify-and-fix\") and approved project .aiden/workflows/*.mjs files. Ad-hoc scripts may use runs.run/runs.all but can never call runs.host. "
    } else {
        ""
    };
    let workflow_resume_description = if declaration.pipelines_declared && declaration.workflow_resume_declared {
        "Use action \"resume_workflow\" with workflowId to resume an interrupted, failed, partial, or stopped workflow in this chat with content-addressed step reuse, or pass reuseFrom on pipeline/workflow to reuse verified completed steps from a prior workflow in the same chat and workspace. "
    } else {
        ""
    };
    let list_helpers_description = if declaration.list_helpers {
        if declaration.background_declared {
            "For a follow-up, call action \"list\" for this chat\u{2019}s helpers and set previousRunId on the task to continue that finished helper with its saved conversation under fresh permissions. Use the prior role and label. A follow-up always runs in the foreground and returns its result in this turn. Use \"resume\" only for a background run that stopped or needs attention. "
        } else {
            "For a follow-up, call action \"list\" for this chat\u{2019}s helpers and set previousRunId on the task to continue that finished helper with its saved conversation under fresh permissions. Use the prior role and label. "
        }
    } else {
        ""
    };
    let description = format!(
        "{role_description} {list_helpers_description}{write_description}{shell_description}{delegation_description}Web and server-declared read-only MCP capabilities are requests, not grants; each exact egress call pauses for owner approval, and the configured server controls the actual effect. Mutating MCP is a separate positive request: every exact call pauses for one-shot owner approval, the configured server controls the effect, rollback is unavailable, and Aiden never retries automatically. When supplied, task capabilities may only narrow their matching root lane. Call with action \"list\" to see the requestable read-only and mutating MCP tools before requesting any. Context is fresh by default; request a bounded conversation fork only when persisted user-visible decisions or attachments are required. {fork_mode_description}{pipelines_description}{workflow_scripts_description}{workflow_resume_description}{execution_description}{structured_output_description}{acceptance_description}{custom_agents_description}Each task contains {task_fields}. {model_description}Use for parallel evidence gathering, comparison, planning, implementation, or fresh review. You must reconcile their ordered results and write the final synthesis. {SUBAGENT_PARENT_SECURITY_GUIDANCE}"
    );

    let mut action_enum = vec!["run", "list"];
    if declaration.background_declared {
        action_enum.extend(["status", "wait", "stop", "steer", "retry", "resume", "detach"]);
    }
    if declaration.pipelines_declared {
        action_enum.push("run_pipeline");
        if declaration.workflow_scripts_declared {
            action_enum.extend(["run_workflow", "validate_workflow"]);
        }
        if declaration.workflow_resume_declared {
            action_enum.push("resume_workflow");
        }
    }

    let mut task_props = Map::new();
    task_props.insert(
        "role".into(),
        json!({ "type": "string", "enum": roles, "description": format!("Exactly one of: {}.", roles.join(", ")) }),
    );
    task_props.insert(
        "label".into(),
        json!({
            "type": "string",
            "minLength": 1,
            "maxLength": MAX_SUBAGENT_LABEL_CHARS,
            "pattern": SUBAGENT_SAFE_LABEL_PATTERN,
            "description": "Short user-facing label for this delegated task."
        }),
    );
    task_props.insert(
        "task".into(),
        json!({
            "type": "string",
            "minLength": 1,
            "maxLength": MAX_SUBAGENT_TASK_CHARS,
            "description": "One self-contained investigation for the child."
        }),
    );
    if declaration.list_helpers {
        task_props.insert(
            "previousRunId".into(),
            json!({ "type": "string", "description": "Run ID from this chat's helper list. Continue that conversation with fresh permissions." }),
        );
    }
    task_props.insert(
        "maxTurns".into(),
        json!({
            "type": "integer",
            "minimum": 1,
            "maximum": MAX_SUBAGENT_REQUESTED_TURNS,
            "description": "Read-only investigation turn budget; default 24. Other host limits still apply."
        }),
    );
    task_props.insert("capabilities".into(), caps.clone());
    if model_choice_declared {
        task_props.insert(
            "model".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Only when the user asks for a specific model: a model value from action \"list\". Omit to inherit the current model."
            }),
        );
        task_props.insert(
            "effort".into(),
            json!({
                "type": "string",
                "enum": GENERATION_THINKING_LEVELS,
                "description": "Only when the user asks for a reasoning effort, within the efforts action \"list\" returns. Omit to use the chosen model's default."
            }),
        );
    }
    if declaration.worktree_declared {
        task_props.insert(
            "worktree".into(),
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["mode"],
                "properties": {
                    "mode": {
                        "type": "string",
                        "enum": ["auto", "isolated", "none"],
                        "description": "\"auto\" (default) isolates background writers and concurrent writers in a managed Git worktree; \"isolated\" forces a dedicated worktree; \"none\" stays in the shared checkout."
                    }
                }
            }),
        );
    }
    if declaration.structured_output_declared {
        task_props.insert(
            "outputSchema".into(),
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": true,
                "description": "Optional JSON Schema (<= 16 KiB, no regex keywords, local #/$defs only) requiring the child to call submit_result with matching JSON."
            }),
        );
    }
    // TS `verifyGateSchema` (`SUBAGENT_ACCEPTANCE_COMMAND_MAX_CHARS` = the shell model command cap;
    // timeouts within the shell timeout) and the `acceptance` union, which pipeline stages declare
    // without its description.
    let gate_schemas = declaration.acceptance_gates_declared.then(|| {
        let gate = json!({
            "anyOf": [
                {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 16_384,
                    "description": "Host-side shell command run after child completion to verify acceptance."
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["command"],
                    "properties": {
                        "command": { "type": "string", "minLength": 1, "maxLength": 16_384 },
                        "output": { "type": "string", "enum": ["json"] },
                        "schema": { "type": "object", "properties": {}, "additionalProperties": true },
                        "timeoutMs": { "type": "integer", "minimum": 1_000, "maximum": 120_000 }
                    }
                }
            ]
        });
        let acceptance = json!({
            "anyOf": [
                { "type": "string", "enum": ["auto", "none", "attested", "checked"] },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "mode": { "type": "string", "enum": ["auto", "none", "attested", "checked", "verified"] },
                        "verify": gate.clone(),
                        "reviewRequired": { "type": "boolean" }
                    }
                }
            ]
        });
        (acceptance, gate)
    });
    if let Some((acceptance, gate)) = gate_schemas.as_ref() {
        task_props.insert(
            "acceptance".into(),
            described(
                acceptance.clone(),
                "Optional acceptance gate (\"auto\" | \"none\" | \"attested\" | \"checked\" | { mode, verify, reviewRequired }). Never combine with gate.",
            ),
        );
        task_props.insert("gate".into(), gate.clone());
    }
    if declaration.custom_agents_declared {
        task_props.insert(
            "agent".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_CUSTOM_AGENT_NAME_CHARS,
                "description": "Optional approved custom Markdown agent name returned by action \"list\"."
            }),
        );
    }

    let mut root_props = Map::new();
    root_props.insert(
        "action".into(),
        json!({ "type": "string", "enum": action_enum, "description": action_description(&declaration) }),
    );
    if declaration.foreground_declared {
        root_props.insert(
            "execution".into(),
            json!({ "type": "string", "enum": ["foreground"], "description": "Always \"foreground\" in this turn." }),
        );
    }
    if declaration.background_declared {
        root_props.insert(
            "execution".into(),
            json!({
                "type": "string",
                "enum": ["background", "foreground"],
                "description": "Default \"background\" returns immediately and delivers reports as chat notices. Pass \"foreground\" only when you need the result synchronously in this turn."
            }),
        );
        root_props.insert(
            "runId".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Target subagent run ID for \"status\", \"wait\", \"stop\", \"steer\", \"retry\", \"resume\", or \"detach\"."
            }),
        );
        root_props.insert(
            "groupId".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Target subagent batch group ID for \"status\" or \"wait\"."
            }),
        );
        root_props.insert(
            "timeoutMs".into(),
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_SUBAGENT_WAIT_TIMEOUT_MS,
                "description": format!("Maximum wait time in milliseconds for action \"wait\" (up to {MAX_SUBAGENT_WAIT_TIMEOUT_MS} ms).")
            }),
        );
        root_props.insert(
            "instruction".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_SUBAGENT_STEER_INSTRUCTION_CHARS,
                "description": "Follow-up guidance for action \"steer\" or \"resume\"."
            }),
        );
    }
    root_props.insert(
        "context".into(),
        json!({
            "type": "string",
            "enum": ["fresh", "fork"],
            "description": "Use fresh by default. Use fork only when the task depends on decisions or user-visible attachments in this persisted conversation."
        }),
    );
    if declaration.fork_mode_declared {
        root_props.insert(
            "forkMode".into(),
            json!({
                "type": "string",
                "enum": ["auto", "full", "pruned"],
                "description": "Valid only when context is \"fork\". \"auto\" (default) reuses the warm parent prompt cache (\"full\") when all preconditions match and falls back to bounded 64 KiB \"pruned\"; \"full\" requires a warm cache match; \"pruned\" always uses the bounded 64 KiB projection."
            }),
        );
    }
    root_props.insert("capabilities".into(), caps.clone());
    root_props.insert(
        "tasks".into(),
        json!({
            "type": "array",
            "minItems": 1,
            "maxItems": MAX_SUBAGENT_TASKS_PER_CALL,
            "description": "Required to delegate; omit with action \"list\".",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["role", "label", "task"],
                "properties": Value::Object(task_props)
            }
        }),
    );
    if declaration.pipelines_declared {
        root_props.insert(
            "pipeline".into(),
            pipeline_schema(&declaration, model_choice_declared, &roles, &caps, gate_schemas.as_ref()),
        );
        if declaration.workflow_scripts_declared {
            root_props.insert("workflow".into(), workflow_schema(&declaration, &caps));
        }
        if declaration.workflow_resume_declared {
            root_props.insert(
                "workflowId".into(),
                json!({
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_SUBAGENT_WORKFLOW_ID_CHARS,
                    "description": "Target workflow ID for action \"resume_workflow\"."
                }),
            );
        }
    }

    let parameters = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": Value::Object(root_props)
    });

    SubagentToolDeclaration {
        name: "subagent",
        label: "Delegate to Subagents",
        description,
        parameters,
        mcp_inventory,
        mcp_mutation_inventory,
        model_options,
        custom_agents: None,
        custom_agent_lister: None,
        list_helpers_declared: declaration.list_helpers,
        helper_lister: None,
        execute_fn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_exec() -> SubagentToolExecuteFn {
        Arc::new(|_| Box::pin(async { Ok("launched".to_owned()) }))
    }

    #[tokio::test]
    async fn action_list_emits_helpers_when_list_helpers_is_declared() {
        let tool = create_subagent_tool(
            noop_exec(),
            Vec::new(),
            false,
            Vec::new(),
            false,
            false,
            None,
            SubagentToolDeclarationOptions { list_helpers: true, background_declared: true, ..Default::default() },
        )
        .with_helper_lister(Arc::new(|| {
            Box::pin(async {
                Ok(vec![
                    SubagentHelperInventoryItem {
                        run_id: "run-new".to_owned(),
                        label: "Inspect API".to_owned(),
                        role: "scout".to_owned(),
                    },
                    SubagentHelperInventoryItem {
                        run_id: "run-old".to_owned(),
                        label: "Draft plan".to_owned(),
                        role: "planner".to_owned(),
                    },
                ])
            })
        }));

        assert!(tool.description.contains("set previousRunId on the task"));
        assert!(tool.description.contains("Use \"resume\" only for a background run"));
        let raw = tool.execute("call-1", json!({ "action": "list" })).await.expect("list succeeds");
        let parsed: Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(parsed["status"], json!("listed"));
        assert_eq!(
            parsed["helpers"],
            json!([
                { "runId": "run-new", "label": "Inspect API", "role": "scout" },
                { "runId": "run-old", "label": "Draft plan", "role": "planner" }
            ])
        );
    }

    /// TS `pipelinesDescription` / `workflowScriptsDescription` / `workflowResumeDescription`:
    /// declared pipelines tell the model how to call each action they add, in TS order before the
    /// execution sentence; workflow scripts and resume come only with pipelines.
    #[test]
    fn declared_pipelines_and_workflows_describe_their_actions() {
        let build = |pipelines: bool| {
            create_subagent_tool(
                noop_exec(),
                Vec::new(),
                false,
                Vec::new(),
                false,
                false,
                None,
                SubagentToolDeclarationOptions {
                    background_declared: true,
                    pipelines_declared: pipelines,
                    workflow_scripts_declared: true,
                    workflow_resume_declared: true,
                    ..Default::default()
                },
            )
        };
        let declared = build(true).description;
        let pipeline = declared.find("Use action \"run_pipeline\" with a declarative pipeline").expect("pipelines");
        let scripts = declared.find("Use action \"run_workflow\" (or \"validate_workflow\"").expect("workflow scripts");
        let resume = declared.find("Use action \"resume_workflow\" with workflowId").expect("workflow resume");
        assert!(pipeline < scripts && scripts < resume, "{declared}");
        let execution = declared.find("Each task contains").expect("task fields");
        assert!(resume < execution, "{declared}");

        let undeclared = build(false).description;
        assert!(!undeclared.contains("run_pipeline"), "{undeclared}");
        assert!(!undeclared.contains("run_workflow"), "workflow scripts need pipelines: {undeclared}");
        assert!(!undeclared.contains("resume_workflow"), "workflow resume needs pipelines: {undeclared}");
    }

    #[tokio::test]
    async fn action_list_omits_helpers_when_list_helpers_is_false() {
        let tool = create_subagent_tool(
            noop_exec(),
            Vec::new(),
            false,
            Vec::new(),
            false,
            false,
            None,
            SubagentToolDeclarationOptions { list_helpers: false, ..Default::default() },
        )
        .with_helper_lister(Arc::new(|| {
            Box::pin(async {
                Ok(vec![SubagentHelperInventoryItem {
                    run_id: "run-1".to_owned(),
                    label: "Should not appear".to_owned(),
                    role: "scout".to_owned(),
                }])
            })
        }));

        assert!(!tool.description.contains("previousRunId"));
        let raw = tool.execute("call-2", json!({ "action": "list" })).await.expect("list succeeds");
        let parsed: Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(parsed["status"], json!("listed"));
        assert!(parsed.get("helpers").is_none(), "helpers must be omitted when list_helpers is false");
    }

    #[tokio::test]
    async fn action_list_propagates_helper_lister_error() {
        let tool = create_subagent_tool(
            noop_exec(),
            Vec::new(),
            false,
            Vec::new(),
            false,
            false,
            None,
            SubagentToolDeclarationOptions { list_helpers: true, ..Default::default() },
        )
        .with_helper_lister(Arc::new(|| {
            Box::pin(async { Err("This helper conversation is no longer available in this workspace.".to_owned()) })
        }));

        let err = tool.execute("call-3", json!({ "action": "list" })).await.expect_err("must propagate error");
        assert_eq!(err, "This helper conversation is no longer available in this workspace.");
    }
}

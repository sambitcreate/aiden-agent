//! MCP tool descriptors and effect classification for the Bot rules classifier:
//! the parts of `main/services/subagents/subagent-mcp-read.ts` (`classifySubagentMcpToolV2`
//! and `SubagentMcpRemoteTool`) and `bot-runtime/bot-tool-policy.ts` (`BotToolFacts`) that
//! `main/services/bot-rules/mcp-action.ts` reads.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::classify::BotActionAnnotations;

/// What a granted MCP tool does: read-only or mutating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolGrantEffect {
    /// Changes nothing a rule covers.
    Read,
    /// Changes something a rule covers.
    Mutating,
}

/// A granted connection tool (`BotRuntimeMcpToolAuthority`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeMcpToolAuthority {
    /// The stable tool id.
    pub tool_id: String,
    /// The server's own tool name.
    pub name: String,
    /// Whether the tool is read-only or mutating.
    pub effect: McpToolGrantEffect,
    /// The input schema fingerprint.
    pub input_schema_fingerprint: String,
    /// The output schema fingerprint.
    pub output_schema_fingerprint: String,
    /// The effect fingerprint.
    pub effect_fingerprint: String,
    /// The exact grant fingerprint.
    pub exact_fingerprint: String,
}

/// One connection a Bot holds (`BotRuntimeMcpToolAuthority.connections[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRuntimeConnection {
    /// The connection's source id.
    pub source_id: String,
    /// Its granted tools.
    pub tools: Vec<BotRuntimeMcpToolAuthority>,
}

/// A live MCP server tool descriptor (`SubagentMcpRemoteTool`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMcpRemoteTool {
    /// The server's own tool name.
    pub name: String,
    /// The server's description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The declared input schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
    /// The declared output schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    /// The raw annotations object; kept raw so unknown hints fail closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
    /// The raw execution object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<Value>,
}

/// The facts `describeMcpAction` reads from the Bot's tool policy.
pub trait BotToolFacts {
    /// `authority.connections`.
    fn connections(&self) -> &[BotRuntimeConnection];

    /// `mcpTools()`: the granted tools, keyed by model-facing name.
    fn mcp_tools(&self) -> &BTreeMap<String, BotRuntimeMcpToolAuthority>;

    /// `mcpToolDescriptor?.(name)`: the live descriptor, when the host has one.
    fn mcp_tool_descriptor(&self, _name: &str) -> Option<SubagentMcpRemoteTool> {
        None
    }
}

/// How a mutating call's profile was declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpClassificationKind {
    /// The server said it mutates.
    DeclaredMutating,
    /// Nothing proved the call is safe.
    UnprovenMutating,
}

/// The server's destructive hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpDestructive {
    /// Destroys something.
    Destructive,
    /// Only adds.
    Additive,
    /// Nothing says.
    Unknown,
}

/// The server's idempotency hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpIdempotency {
    /// Repeating is safe.
    Idempotent,
    /// Nothing says.
    NotDeclared,
}

/// The server's open-world hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpOpenWorld {
    /// Reaches outside services.
    Open,
    /// Stays closed.
    Closed,
    /// Nothing says.
    Unknown,
}

/// The declared task support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTaskSupport {
    /// No task execution.
    Forbidden,
    /// Task execution is optional.
    Optional,
}

/// A mutating call's effect profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpMutationEffectProfile {
    /// How the mutation was declared.
    pub classification: McpClassificationKind,
    /// How destructive it is.
    pub destructive: McpDestructive,
    /// Whether repeats are idempotent.
    pub idempotency: McpIdempotency,
    /// Whether it reaches an open world.
    pub open_world: McpOpenWorld,
    /// The declared task support.
    pub task_support: McpTaskSupport,
}

/// What one tool call does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpToolClassification {
    /// Read-only.
    Read,
    /// Mutating, with the server's declared profile.
    Mutating(McpMutationEffectProfile),
}

fn highest_risk_profile() -> McpMutationEffectProfile {
    McpMutationEffectProfile {
        classification: McpClassificationKind::UnprovenMutating,
        destructive: McpDestructive::Unknown,
        idempotency: McpIdempotency::NotDeclared,
        open_world: McpOpenWorld::Unknown,
        task_support: McpTaskSupport::Optional,
    }
}

fn plain_object<'a>(value: &'a Value, allowed: &[&str]) -> Option<&'a Map<String, Value>> {
    let object = value.as_object()?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return None;
    }
    Some(object)
}

const ANNOTATION_KEYS: &[&str] = &["title", "readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"];
const EXECUTION_KEYS: &[&str] = &["taskSupport"];

/// `classifySubagentMcpToolV2`: the tool's effect from its annotations and execution, or
/// `None` when it requires unsupported task execution.
pub fn classify_subagent_mcp_tool_v2(
    annotations: Option<&Value>,
    execution: Option<&Value>,
) -> Option<McpToolClassification> {
    let Some(descriptors) = annotations.and_then(|value| plain_object(value, ANNOTATION_KEYS)) else {
        return Some(McpToolClassification::Mutating(highest_risk_profile()));
    };
    let execution_descriptors = match execution {
        None => None,
        Some(value) => match plain_object(value, EXECUTION_KEYS) {
            Some(object) => Some(object),
            None => return Some(McpToolClassification::Mutating(highest_risk_profile())),
        },
    };
    for hint in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
        if let Some(value) = descriptors.get(hint)
            && !value.is_boolean()
        {
            return Some(McpToolClassification::Mutating(highest_risk_profile()));
        }
    }
    if let Some(title) = descriptors.get("title")
        && !title.is_string()
    {
        return Some(McpToolClassification::Mutating(highest_risk_profile()));
    }
    let task_support = execution_descriptors.and_then(|object| object.get("taskSupport"));
    let task_support = match task_support {
        None => "forbidden",
        Some(Value::String(value)) => value.as_str(),
        Some(_) => return Some(McpToolClassification::Mutating(highest_risk_profile())),
    };
    if task_support == "required" {
        return None;
    }
    if task_support != "forbidden" && task_support != "optional" {
        return Some(McpToolClassification::Mutating(highest_risk_profile()));
    }
    let read_only = descriptors.get("readOnlyHint").and_then(Value::as_bool);
    if read_only != Some(true) {
        let destructive = match descriptors.get("destructiveHint").and_then(Value::as_bool) {
            Some(true) => McpDestructive::Destructive,
            Some(false) => McpDestructive::Additive,
            None => McpDestructive::Unknown,
        };
        let profile = McpMutationEffectProfile {
            classification: if read_only == Some(false) {
                McpClassificationKind::DeclaredMutating
            } else {
                McpClassificationKind::UnprovenMutating
            },
            destructive,
            idempotency: if descriptors.get("idempotentHint").and_then(Value::as_bool) == Some(true) {
                McpIdempotency::Idempotent
            } else {
                McpIdempotency::NotDeclared
            },
            open_world: match descriptors.get("openWorldHint").and_then(Value::as_bool) {
                Some(true) => McpOpenWorld::Open,
                Some(false) => McpOpenWorld::Closed,
                None => McpOpenWorld::Unknown,
            },
            task_support: if task_support == "optional" { McpTaskSupport::Optional } else { McpTaskSupport::Forbidden },
        };
        return Some(McpToolClassification::Mutating(profile));
    }
    if descriptors.get("destructiveHint").is_some_and(|value| value.as_bool() != Some(false)) {
        return Some(McpToolClassification::Mutating(highest_risk_profile()));
    }
    Some(McpToolClassification::Read)
}

const MAX_TITLE_CHARS: usize = 200;

/// The plain, well-typed annotation hints only; anything else is dropped.
pub fn annotations_of(value: Option<&Value>) -> Option<BotActionAnnotations> {
    let value = value?;
    let record = value.as_object()?;
    let mut annotations = BotActionAnnotations::default();
    if let Some(Value::String(title)) = record.get("title")
        && !title.is_empty()
    {
        annotations.title = Some(title.chars().take(MAX_TITLE_CHARS).collect());
    }
    if let Some(hint) = record.get("readOnlyHint").and_then(Value::as_bool) {
        annotations.read_only_hint = Some(hint);
    }
    if let Some(hint) = record.get("destructiveHint").and_then(Value::as_bool) {
        annotations.destructive_hint = Some(hint);
    }
    if let Some(hint) = record.get("openWorldHint").and_then(Value::as_bool) {
        annotations.open_world_hint = Some(hint);
    }
    (!annotations.keys().is_empty()).then_some(annotations)
}

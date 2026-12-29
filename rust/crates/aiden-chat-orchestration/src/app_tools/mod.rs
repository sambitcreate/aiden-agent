//! The tools that let a chat manage Aiden itself (main #1129).
//!
//! Reading and narrowing run at once. Everything that adds, widens or removes something becomes an
//! App Proposal card: the tool stores a digest-pinned change through [`ProposalTurn`] and the
//! person applies it. No tool here ever takes a secret; it names a masked field instead.
//!
//! Each tool talks to a port, so the desktop supplies the real stores and the tests a fake.

use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::{Object, Value, json};
use aiden_tools::seam::{ReplayPolicy, ToolError, ToolResult, ToolSpec};

pub mod app_window;
pub mod automation;
pub mod bots;
pub mod chats;
pub mod git;
pub mod mcp;
pub mod providers;
pub mod pull_request;
pub mod skill;
pub mod studio;
pub mod system;
pub mod terminal_panel;
pub mod turn;
pub mod usage;
pub mod voice;
pub mod workspaces;

pub use turn::ProposalTurn;

/// The `load_tools` line of every tool here (`declareOnDemandSummary`).
pub const APP_TOOL_SUMMARIES: &[(&str, &str)] = &[
    (mcp::TOOL_NAME, mcp::SUMMARY),
    (providers::TOOL_NAME, providers::SUMMARY),
    (chats::TOOL_NAME, chats::SUMMARY),
    (workspaces::TOOL_NAME, workspaces::SUMMARY),
    (git::TOOL_NAME, git::SUMMARY),
    (pull_request::TOOL_NAME, pull_request::SUMMARY),
    (bots::TOOL_NAME, bots::SUMMARY),
    (skill::TOOL_NAME, skill::SUMMARY),
    (automation::TOOL_NAME, automation::SUMMARY),
    (system::TOOL_NAME, system::SUMMARY),
    (usage::TOOL_NAME, usage::SUMMARY),
    (app_window::TOOL_NAME, app_window::SUMMARY),
    (voice::TOOL_NAME, voice::SUMMARY),
    (terminal_panel::TOOL_NAME, terminal_panel::SUMMARY),
    (studio::TOOL_NAME, studio::SUMMARY),
];

/// The `load_tools` line of an app tool.
pub fn app_tool_summary(name: &str) -> Option<&'static str> {
    APP_TOOL_SUMMARIES.iter().find_map(|&(tool, line)| (tool == name).then_some(line))
}

/// What a call produced, or the sentence the model reads instead.
pub(crate) type Outcome = Result<ToolResult, String>;

/// One call's arguments and its stop signal.
pub(crate) struct Call<'a> {
    pub id: &'a str,
    pub args: &'a Value,
    pub signal: Option<&'a AbortSignal>,
    cancelled: &'static str,
}

impl Call<'_> {
    pub fn text(&self, name: &str) -> Option<&str> {
        self.args.get(name).and_then(Value::as_str)
    }

    /// A string that is not empty, or `missing`.
    pub fn need(&self, name: &str, missing: &str) -> Result<&str, String> {
        self.text(name).filter(|text| !text.is_empty()).ok_or_else(|| missing.to_owned())
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.args.get(name).and_then(Value::as_bool)
    }

    /// A whole number, kept inside `range`.
    pub fn count(&self, name: &str, range: std::ops::RangeInclusive<usize>, default: usize) -> usize {
        let asked = self.args.get(name).and_then(Value::as_i64);
        asked.map_or(default, |asked| usize::try_from(asked).unwrap_or(0).clamp(*range.start(), *range.end()))
    }

    pub fn list(&self, name: &str) -> Option<Vec<String>> {
        let items = self.args.get(name)?.as_array()?;
        Some(items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    }

    /// Refuses once the call was stopped.
    pub fn check(&self) -> Result<(), String> {
        if self.signal.is_some_and(AbortSignal::aborted) { Err(self.cancelled.to_owned()) } else { Ok(()) }
    }
}

/// The words a tool is declared with.
pub(crate) struct Declaration {
    pub name: &'static str,
    pub label: &'static str,
    pub description: String,
    pub parameters: Value,
    /// What a stopped call answers.
    pub cancelled: &'static str,
}

/// A tool that never replays after a crash.
pub(crate) fn tool(declaration: Declaration, run: impl Fn(&Call<'_>) -> Outcome + Send + Sync + 'static) -> ToolSpec {
    let Declaration { name, label, description, parameters, cancelled } = declaration;
    let mut spec = ToolSpec::new(
        name,
        Arc::new(move |call, signal| {
            let call = Call { id: &call.id, args: &call.arguments, signal, cancelled };
            call.check().and_then(|()| run(&call)).map_err(ToolError::new)
        }),
    );
    spec.label = label.to_owned();
    spec.description = description;
    spec.parameters = parameters;
    spec.replay = Some(ReplayPolicy::Never);
    spec
}

/// A JSON answer from this computer.
pub(crate) fn answer(value: &Value) -> ToolResult {
    ToolResult::text(aiden_json::to_string(value))
}

/// A JSON answer whose words came from outside; it taints the run.
pub(crate) fn outside_answer(value: &Value) -> ToolResult {
    ToolResult { details: json!({ "outside": true }), ..answer(value) }
}

/// An object built field by field, leaving out what is absent.
#[derive(Default)]
pub(crate) struct Record(Object);

impl Record {
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.0.insert(name, value.into());
        self
    }

    pub fn maybe(self, name: &str, value: Option<impl Into<Value>>) -> Self {
        match value {
            Some(value) => self.with(name, value),
            None => self,
        }
    }

    pub fn build(self) -> Value {
        Value::Object(self.0)
    }
}

/// A list of strings as JSON.
pub(crate) fn strings<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Value {
    Value::Array(items.into_iter().map(|item| Value::from(item.as_ref())).collect())
}

/// A lowercase id part of at most `max` letters: runs of anything else become one dash.
pub(crate) fn slug(name: &str, max: usize) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_end_matches('-').to_owned();
    slug.truncate(max);
    slug
}

/// The parameter schemas the tools share, spelled as TypeBox writes them.
pub(crate) mod schema {
    use super::{Object, Value, json, strings};

    pub fn one_of(values: &[&str]) -> Value {
        let literals: Vec<Value> = values.iter().map(|value| json!({ "type": "string", "const": *value })).collect();
        json!({ "anyOf": literals })
    }

    pub fn text(min: usize, max: usize) -> Value {
        json!({ "type": "string", "minLength": min, "maxLength": max })
    }

    /// Text that may be empty.
    pub fn short(max: usize) -> Value {
        json!({ "type": "string", "maxLength": max })
    }

    pub fn flag() -> Value {
        json!({ "type": "boolean" })
    }

    pub fn list(items: Value, max: usize) -> Value {
        json!({ "type": "array", "items": items, "maxItems": max })
    }

    pub fn integer(min: i64, max: i64) -> Value {
        json!({ "type": "integer", "minimum": min, "maximum": max })
    }

    /// `Type.Record(Type.String(), value)`.
    pub fn map_of(value: Value) -> Value {
        json!({ "type": "object", "patternProperties": { "^.*$": value } })
    }

    /// An object that takes exactly these fields.
    pub fn exact(required: &[(&str, Value)], optional: &[(&str, Value)]) -> Value {
        let mut properties = Object::new();
        for (name, schema) in required.iter().chain(optional) {
            properties.insert(*name, schema.clone());
        }
        let mut schema = Object::new();
        schema.insert("type", Value::from("object"));
        // TypeBox leaves `required` out when every field is optional.
        if !required.is_empty() {
            schema.insert("required", strings(required.iter().map(|(name, _)| *name)));
        }
        schema.insert("properties", Value::Object(properties));
        schema.insert("additionalProperties", Value::Bool(false));
        Value::Object(schema)
    }
}

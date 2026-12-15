//! The remote wire's private-field fences (`assertNoPrivateChildProjectionFields` and
//! `assertNoPrivateSummaryProjectionFields` in `main/services/aiden-remote-protocol.ts`).
//!
//! A child run's transcript, task list and state are never a public mobile resource, and a chat
//! summary carries no transcript or model selection. The checkers walk the whole value and fail
//! closed on either a private child field or a private summary field, naming the path.

use aiden_json::{Object, Value};

use crate::error::{ProtoError, fail};

const PRIVATE_CHILD_BASES: [&str; 4] = ["children", "subagents", "subagent", "child"];

const PRIVATE_CHILD_PARTS: [&str; 85] = [
    "lifecycles",
    "histories",
    "snapshots",
    "messages",
    "controls",
    "projections",
    "generations",
    "workspaces",
    "milestones",
    "transcripts",
    "transcript",
    "sessions",
    "session",
    "interrupted",
    "completed",
    "authority",
    "projection",
    "generation",
    "workspace",
    "terminal",
    "execution",
    "warnings",
    "finished",
    "updated",
    "started",
    "lifecycle",
    "history",
    "snapshot",
    "message",
    "counts",
    "states",
    "results",
    "reports",
    "subagents",
    "children",
    "milestone",
    "notices",
    "activities",
    "activity",
    "markdown",
    "context",
    "revision",
    "version",
    "latest",
    "timed",
    "failed",
    "parent",
    "retry",
    "models",
    "turns",
    "tools",
    "tokens",
    "items",
    "count",
    "state",
    "control",
    "result",
    "report",
    "subagent",
    "child",
    "notice",
    "warning",
    "preview",
    "model",
    "group",
    "label",
    "role",
    "depth",
    "text",
    "error",
    "total",
    "item",
    "turn",
    "tool",
    "token",
    "tasks",
    "runs",
    "task",
    "run",
    "chat",
    "at",
    "out",
    "of",
    "ids",
    "id",
];

const PRIVATE_SUMMARY_KEYS: [&str; 10] = [
    "messages",
    "attachments",
    "htmlartifacts",
    "outcome",
    "timeline",
    "reasoning",
    "botid",
    "providerid",
    "modelid",
    "preview",
];

/// `AIDEN_REMOTE_PRIVATE_BOT_WIRE_KEYS`: credential, prompt and tool-result material never
/// crosses the wire, normalized like the TS checker.
const PRIVATE_BOT_WIRE_KEYS: [&str; 27] = [
    "credential",
    "credentials",
    "secret",
    "secrets",
    "apikey",
    "token",
    "accesstoken",
    "refreshtoken",
    "header",
    "headers",
    "endpoint",
    "path",
    "prompt",
    "instructions",
    "openinggreeting",
    "argument",
    "arguments",
    "args",
    "toolargument",
    "toolarguments",
    "toolargs",
    "result",
    "results",
    "toolresult",
    "toolresults",
    "reasoning",
    "reasoningcontent",
];

/// `isPrivateBotWireKey`: a private Bot key, or any forbidden wire key, normalized.
pub fn is_private_bot_wire_key(key: &str) -> bool {
    let key = normalized(key);
    PRIVATE_BOT_WIRE_KEYS.contains(&key.as_str())
        || crate::tokens::FORBIDDEN_WIRE_KEYS.iter().any(|entry| normalized(entry) == key)
}

/// `normalizedPrivateWireKey`: lower-case, with `-`, `_`, `.` and whitespace removed.
fn normalized(key: &str) -> String {
    key.chars()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' ') && !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// `isPrivateChildProjectionKey`: a child/subagent projection field, with compound words
/// segmented through [`PRIVATE_CHILD_PARTS`].
pub fn is_private_child_projection_key(key: &str) -> bool {
    let normalized = normalized(key);
    if normalized.starts_with("subagentrun") {
        return true;
    }
    for base in PRIVATE_CHILD_BASES {
        if normalized == base {
            return true;
        }
        let Some(remainder) = normalized.strip_prefix(base) else { continue };
        let mut reachable = vec![false; remainder.len() + 1];
        reachable[0] = true;
        for offset in 0..remainder.len() {
            if !reachable[offset] {
                continue;
            }
            for part in PRIVATE_CHILD_PARTS {
                if remainder[offset..].starts_with(part) {
                    reachable[offset + part.len()] = true;
                }
            }
        }
        if reachable[remainder.len()] {
            return true;
        }
    }
    false
}

fn walk(
    object: &Object,
    path: &mut Vec<String>,
    visit: &mut impl FnMut(&str, &[String]) -> Result<(), ProtoError>,
) -> Result<(), ProtoError> {
    for (key, value) in object {
        path.push(key.clone());
        visit(key, path)?;
        walk_value(value, path, visit)?;
        path.pop();
    }
    Ok(())
}

/// `walkJsonEntries`: every object entry with its path (`[]` for an array step).
pub(crate) fn walk_value(
    value: &Value,
    path: &mut Vec<String>,
    visit: &mut impl FnMut(&str, &[String]) -> Result<(), ProtoError>,
) -> Result<(), ProtoError> {
    match value {
        Value::Object(object) => walk(object, path, visit),
        Value::Array(items) => {
            for item in items {
                path.push("[]".to_owned());
                match item {
                    Value::Object(object) => walk(object, path, visit)?,
                    Value::Array(_) => walk_value(item, path, visit)?,
                    _ => {}
                }
                path.pop();
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn display_path(path: &[String]) -> String {
    path.join(".")
}

/// `assertNoPrivateChildProjectionFields`.
pub fn assert_no_private_child_fields(value: &Value, label: &str) -> Result<(), ProtoError> {
    let mut path = Vec::new();
    walk_value(value, &mut path, &mut |key, at| {
        if is_private_child_projection_key(key) {
            return fail(format!("{label} contains private child field {}.", display_path(at)));
        }
        Ok(())
    })
}

/// `assertNoPrivateSummaryProjectionFields`.
pub fn assert_no_private_summary_fields(value: &Value, label: &str) -> Result<(), ProtoError> {
    let mut path = Vec::new();
    walk_value(value, &mut path, &mut |key, at| {
        let normalized_key = normalized(key);
        if PRIVATE_SUMMARY_KEYS.contains(&normalized_key.as_str())
            || is_private_bot_wire_key(key)
            || is_private_child_projection_key(key)
        {
            return fail(format!("{label} contains private field {}.", display_path(at)));
        }
        Ok(())
    })
}

//! Hook proposal approval card contract (`renderer/shared/hook-proposal-approval.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const HOOK_PROPOSAL_APPROVAL_KIND: &str = "hook-proposal";
pub const HOOK_PROPOSAL_COMMAND_LIMIT: usize = 4096;
pub const HOOK_PROPOSAL_MATCHER_LIMIT: usize = 500;
pub const HOOK_PROPOSAL_LABEL_LIMIT: usize = 200;
pub const HOOK_PROPOSAL_WARNING_LIMIT: usize = 400;
pub const HOOK_PROPOSAL_MAX_WARNINGS: usize = 8;
pub const HOOK_PROPOSAL_MAX_ENV_ALLOW: usize = 32;
pub const HOOK_PROPOSAL_MAX_SCRIPT_FILES: usize = 16;
pub const HOOK_PROPOSAL_SCRIPT_FILE_LIMIT: usize = 500;

const HOOK_KEYS: &[&str] = &["event", "matcher", "command", "timeoutSeconds", "async", "failClosed", "envAllow"];

const DETAIL_KEYS: &[&str] = &[
    "kind",
    "action",
    "name",
    "scopeLabel",
    "warnings",
    "previous",
    "digestPrefix",
    "event",
    "matcher",
    "command",
    "timeoutSeconds",
    "async",
    "failClosed",
    "envAllow",
];

const OPTIONAL_DETAIL_KEYS: &[&str] = &["scriptFiles", "scriptCoverage"];

static ENV_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_]{0,127}$").unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});
static HEX_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-f0-9]+$").unwrap_or_else(|e| unreachable!("valid regex: {e}")));

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookProposalApprovalHook {
    pub event: String,
    pub matcher: String,
    pub command: String,
    #[serde(rename = "timeoutSeconds")]
    pub timeout_seconds: f64,
    #[serde(rename = "async")]
    pub runs_async: bool,
    #[serde(rename = "failClosed")]
    pub fail_closed: bool,
    #[serde(rename = "envAllow")]
    pub env_allow: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookProposalAction {
    Create,
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookProposalApprovalDetails {
    pub kind: String,
    pub action: HookProposalAction,
    pub name: String,
    #[serde(rename = "scopeLabel")]
    pub scope_label: String,
    pub warnings: Vec<String>,
    pub previous: Option<HookProposalApprovalHook>,
    #[serde(rename = "digestPrefix")]
    pub digest_prefix: String,
    pub event: String,
    pub matcher: String,
    pub command: String,
    #[serde(rename = "timeoutSeconds")]
    pub timeout_seconds: f64,
    #[serde(rename = "async")]
    pub runs_async: bool,
    #[serde(rename = "failClosed")]
    pub fail_closed: bool,
    #[serde(rename = "envAllow")]
    pub env_allow: Vec<String>,
    #[serde(rename = "scriptFiles", skip_serializing_if = "Option::is_none")]
    pub script_files: Option<Vec<String>>,
    #[serde(rename = "scriptCoverage", skip_serializing_if = "Option::is_none")]
    pub script_coverage: Option<String>,
}

fn unsafe_approval_code_point(cp: u32, multiline: bool) -> bool {
    let allowed_ws = multiline && matches!(cp, 0x09 | 0x0a | 0x0d);
    (!allowed_ws && cp <= 0x1f)
        || (0x7f..=0x9f).contains(&cp)
        || cp == 0x061c
        || cp == 0x200e
        || cp == 0x200f
        || (0x202a..=0x202e).contains(&cp)
        || cp == 0x2028
        || cp == 0x2029
        || (0x2066..=0x2069).contains(&cp)
}

/// Non-empty, trimmed, bounded text free of control and bidi characters.
pub fn safe_approval_text(value: Option<&Value>, limit: usize, multiline: bool) -> bool {
    let Some(s) = value.and_then(Value::as_str) else {
        return false;
    };
    if s.is_empty() || s.chars().count() > limit || s.trim() != s {
        return false;
    }
    !s.chars().any(|c| unsafe_approval_code_point(c as u32, multiline))
}

fn has_exact_keys(obj: &Map<String, Value>, required: &[&str], optional: &[&str]) -> bool {
    for &key in required {
        if !obj.contains_key(key) {
            return false;
        }
    }
    for key in obj.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return false;
        }
    }
    true
}

fn is_approval_hook(obj: &Map<String, Value>) -> bool {
    if !safe_approval_text(obj.get("event"), 40, false) {
        return false;
    }
    let matcher_ok = obj.get("matcher").and_then(Value::as_str) == Some("")
        || safe_approval_text(obj.get("matcher"), HOOK_PROPOSAL_MATCHER_LIMIT, false);
    if !matcher_ok {
        return false;
    }
    if !safe_approval_text(obj.get("command"), HOOK_PROPOSAL_COMMAND_LIMIT, true) {
        return false;
    }
    let Some(timeout) = obj.get("timeoutSeconds").and_then(Value::as_f64) else {
        return false;
    };
    let Some(is_async) = obj.get("async").and_then(Value::as_bool) else {
        return false;
    };
    let max_timeout = if is_async { 600.0 } else { 120.0 };
    if !timeout.is_finite() || timeout <= 0.0 || timeout > max_timeout {
        return false;
    }
    if obj.get("failClosed").and_then(Value::as_bool).is_none() {
        return false;
    }
    let Some(env_allow) = obj.get("envAllow").and_then(Value::as_array) else {
        return false;
    };
    if env_allow.len() > HOOK_PROPOSAL_MAX_ENV_ALLOW {
        return false;
    }
    env_allow.iter().all(|v| v.as_str().is_some_and(|s| ENV_NAME.is_match(s)))
}

/// Exact shape, bounded text with no control or bidi characters; anything else blocks the card.
pub fn is_hook_proposal_approval_details(value: &Value) -> bool {
    let Some(details) = value.as_object() else {
        return false;
    };
    if !has_exact_keys(details, DETAIL_KEYS, OPTIONAL_DETAIL_KEYS) {
        return false;
    }
    if let Some(sf) = details.get("scriptFiles") {
        let Some(arr) = sf.as_array() else {
            return false;
        };
        if arr.len() > HOOK_PROPOSAL_MAX_SCRIPT_FILES
            || !arr.iter().all(|f| safe_approval_text(Some(f), HOOK_PROPOSAL_SCRIPT_FILE_LIMIT, false))
        {
            return false;
        }
    }
    if let Some(sc) = details.get("scriptCoverage")
        && sc.as_str() != Some("partial")
    {
        return false;
    }
    if details.get("kind").and_then(Value::as_str) != Some(HOOK_PROPOSAL_APPROVAL_KIND) {
        return false;
    }
    let Some(action) = details.get("action").and_then(Value::as_str) else {
        return false;
    };
    if !matches!(action, "create" | "update" | "delete") {
        return false;
    }
    if !safe_approval_text(details.get("name"), HOOK_PROPOSAL_LABEL_LIMIT, false) {
        return false;
    }
    if !safe_approval_text(details.get("scopeLabel"), HOOK_PROPOSAL_LABEL_LIMIT, false) {
        return false;
    }
    if !safe_approval_text(details.get("digestPrefix"), 64, false)
        || !details.get("digestPrefix").and_then(Value::as_str).is_some_and(|s| HEX_PREFIX.is_match(s))
    {
        return false;
    }
    let Some(warnings) = details.get("warnings").and_then(Value::as_array) else {
        return false;
    };
    if warnings.len() > HOOK_PROPOSAL_MAX_WARNINGS
        || !warnings.iter().all(|w| safe_approval_text(Some(w), HOOK_PROPOSAL_WARNING_LIMIT, false))
    {
        return false;
    }
    if !is_approval_hook(details) {
        return false;
    }
    match details.get("previous") {
        Some(Value::Null) => action != "update",
        Some(Value::Object(prev)) => {
            action == "update" && has_exact_keys(prev, HOOK_KEYS, &[]) && is_approval_hook(prev)
        }
        _ => false,
    }
}

/// Validate and deserialize [`HookProposalApprovalDetails`] from a JSON value.
pub fn parse_hook_proposal_approval_details(value: &Value) -> Option<HookProposalApprovalDetails> {
    if !is_hook_proposal_approval_details(value) {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}

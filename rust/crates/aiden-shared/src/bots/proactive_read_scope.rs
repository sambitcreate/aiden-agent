//! Per-routine pre-approved read-only connector action scope.
//!
//! Port of `renderer/shared/bot-routine-read-scope.ts`.

use std::collections::HashSet;

use serde_json::Value;

/// Maximum number of pre-approved read-only action slugs per routine (`BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX`).
pub const BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX: usize = 20;

const READ_TOKENS: &[&str] = &[
    "get",
    "list",
    "read",
    "fetch",
    "search",
    "find",
    "query",
    "lookup",
    "inspect",
    "view",
    "show",
    "status",
    "summary",
    "summarize",
    "describe",
    "count",
    "discover",
];

const FORBIDDEN_TOKENS: &[&str] = &[
    "send",
    "reply",
    "forward",
    "delete",
    "remove",
    "destroy",
    "purge",
    "erase",
    "create",
    "add",
    "insert",
    "upsert",
    "update",
    "post",
    "put",
    "patch",
    "write",
    "edit",
    "modify",
    "replace",
    "rename",
    "set",
    "reset",
    "clear",
    "publish",
    "submit",
    "approve",
    "reject",
    "accept",
    "decline",
    "merge",
    "commit",
    "push",
    "deploy",
    "restart",
    "kill",
    "assign",
    "close",
    "complete",
    "resolve",
    "enable",
    "disable",
    "toggle",
    "trigger",
    "invoke",
    "mark",
    "pay",
    "charge",
    "refund",
    "transfer",
    "withdraw",
    "deposit",
    "purchase",
    "buy",
    "sell",
    "order",
    "book",
    "subscribe",
    "unsubscribe",
    "cancel",
    "trash",
    "archive",
    "move",
    "grant",
    "revoke",
    "invite",
    "share",
    "upload",
    "execute",
    "run",
    "eval",
    "exec",
    "shell",
    "password",
    "passwords",
    "secret",
    "secrets",
    "token",
    "tokens",
    "apikey",
    "private",
    "credential",
    "credentials",
    "oauth",
    "auth",
    "login",
    "sign",
    "signin",
    "cookie",
    "cookies",
    "card",
    "cards",
    "billing",
    "draft",
    "drafts",
];

fn matches_action_slug_pattern(normalized: &str) -> bool {
    let bytes = normalized.as_bytes();
    if bytes.len() < 2 || bytes.len() > 120 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn has_camel_case_boundary(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.windows(2).any(|w| (w[0].is_ascii_lowercase() || w[0].is_ascii_digit()) && w[1].is_ascii_uppercase())
}

fn slug_tokens(slug: &str) -> Vec<String> {
    let chars: Vec<char> = slug.chars().collect();
    let mut expanded = String::with_capacity(slug.len() + 8);
    for (i, &ch) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            let lower_to_upper = (prev.is_ascii_lowercase() || prev.is_ascii_digit()) && ch.is_ascii_uppercase();
            let acronym_to_word =
                prev.is_ascii_uppercase() && ch.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase());
            if lower_to_upper || acronym_to_word {
                expanded.push('_');
            }
        }
        expanded.push(ch.to_ascii_lowercase());
    }
    expanded.split(|c: char| !c.is_ascii_alphanumeric()).filter(|tok| !tok.is_empty()).map(str::to_owned).collect()
}

/// Whether `slug` is eligible for unattended per-routine read-only pre-approval (`isSafeReadOnlyActionSlug`).
pub fn is_safe_read_only_action_slug(slug: &str) -> bool {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return false;
    }
    let normalized = trimmed.to_ascii_lowercase();
    if !matches_action_slug_pattern(&normalized) {
        return false;
    }
    if normalized.starts_with("composio_") {
        return false;
    }
    let tokens = slug_tokens(trimmed);
    if tokens.is_empty() {
        return false;
    }
    if tokens.iter().any(|tok| FORBIDDEN_TOKENS.contains(&tok.as_str())) {
        return false;
    }
    tokens.iter().any(|tok| READ_TOKENS.contains(&tok.as_str()))
}

/// Strict parser for persisted or user-supplied routine `approvedReadActions` (`parseBotRoutineApprovedReadActions`).
pub fn parse_bot_routine_approved_read_actions(value: Option<&Value>) -> Result<Option<Vec<String>>, String> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let Some(items) = value.as_array() else {
        return Err(format!(
            "approvedReadActions must be an array of at most {BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX} read-only action slugs."
        ));
    };
    if items.len() > BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX {
        return Err(format!(
            "approvedReadActions must be an array of at most {BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX} read-only action slugs."
        ));
    }
    let mut raw_strings = Vec::with_capacity(items.len());
    for item in items {
        let Some(s) = item.as_str() else {
            return Err("Each approvedReadActions entry must be a string.".to_owned());
        };
        raw_strings.push(s.to_owned());
    }
    parse_bot_routine_approved_read_action_slice(&raw_strings)
}

/// Strict parser for a slice of string slugs.
pub fn parse_bot_routine_approved_read_action_slice(items: &[String]) -> Result<Option<Vec<String>>, String> {
    if items.len() > BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX {
        return Err(format!(
            "approvedReadActions must be an array of at most {BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX} read-only action slugs."
        ));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if !is_safe_read_only_action_slug(item) {
            return Err(format!("Action \"{item}\" is not an eligible read-only action slug."));
        }
        let trimmed = item.trim();
        let dedupe_key = trimmed.to_ascii_lowercase();
        let stored = if has_camel_case_boundary(trimmed) { trimmed.to_owned() } else { dedupe_key.clone() };
        if seen.insert(dedupe_key) {
            out.push(stored);
        }
    }
    Ok(if out.is_empty() { None } else { Some(out) })
}

/// Live verified MCP descriptor context for [`routine_approved_read_call_allowed`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RoutineApprovedReadContext<'a> {
    /// True ONLY when the live MCP descriptor is the verified Composio service gateway tool.
    pub is_composio_service: bool,
    /// Verified MCP server ID from the Bot's live connection grant.
    pub server_id: Option<&'a str>,
    /// Verified raw remote MCP tool name from the Bot's live grant.
    pub remote_name: Option<&'a str>,
    /// Live MCP annotation `destructiveHint === true`.
    pub destructive: bool,
}

/// Checks whether an unattended routine MCP tool call stays strictly within the routine's
/// pre-approved read-only connector action list (`routineApprovedReadCallAllowed`).
pub fn routine_approved_read_call_allowed(
    approved_read_actions: Option<&[String]>,
    args: Option<&Value>,
    context: &RoutineApprovedReadContext<'_>,
) -> bool {
    let Some(approved) = approved_read_actions else { return false };
    if approved.is_empty() {
        return false;
    }
    let allowed: HashSet<String> = approved
        .iter()
        .filter(|entry| is_safe_read_only_action_slug(entry))
        .map(|entry| entry.trim().to_ascii_lowercase())
        .collect();
    if allowed.is_empty() {
        return false;
    }

    if context.is_composio_service {
        let Some(record) = args.and_then(Value::as_object) else { return false };
        if record.keys().any(|key| !matches!(key.as_str(), "action" | "tool" | "arguments")) {
            return false;
        }
        if record.get("action").and_then(Value::as_str) != Some("call")
            || record.get("tool").and_then(Value::as_str) != Some("COMPOSIO_MULTI_EXECUTE_TOOL")
        {
            return false;
        }
        let Some(inner) = record.get("arguments").and_then(Value::as_object) else { return false };
        let Some(tools) = inner.get("tools").and_then(Value::as_array) else { return false };
        if tools.is_empty() || tools.len() > BOT_ROUTINE_APPROVED_READ_ACTIONS_MAX {
            return false;
        }
        for item in tools {
            let Some(obj) = item.as_object() else { return false };
            let Some(slug) = obj.get("tool_slug").and_then(Value::as_str) else { return false };
            if !is_safe_read_only_action_slug(slug) {
                return false;
            }
            if !allowed.contains(&slug.trim().to_ascii_lowercase()) {
                return false;
            }
        }
        return true;
    }

    // Non-Composio MCP tool: require verified server_id + remote_name and non-destructive; never trust args.
    if context.destructive {
        return false;
    }
    let (Some(server_id), Some(remote_name)) = (context.server_id, context.remote_name) else {
        return false;
    };
    if !is_safe_read_only_action_slug(remote_name) {
        return false;
    }
    let server = server_id.trim().to_ascii_lowercase();
    let remote = remote_name.trim().to_ascii_lowercase();
    allowed.contains(&format!("{server}:{remote}")) || allowed.contains(&format!("{server}__{remote}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_tokens_splits_acronym_boundaries_and_rejects_secret_token_slugs() {
        assert!(!is_safe_read_only_action_slug("getAPIToken"));
        assert!(!is_safe_read_only_action_slug("readAPISecret"));
        assert!(!is_safe_read_only_action_slug("listOAuthTokens"));
        assert!(!is_safe_read_only_action_slug("getAPIAuth"));
        assert!(!is_safe_read_only_action_slug("fetchApikey"));
        assert!(is_safe_read_only_action_slug("getIssueURL"));
        assert!(is_safe_read_only_action_slug("listHTTPHeaders"));
        assert!(is_safe_read_only_action_slug("linear:listEvents"));
    }
}

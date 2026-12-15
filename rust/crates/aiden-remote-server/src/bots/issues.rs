//! Port of `main/services/aiden-remote-bot-issues.ts` (contract revision 42).

use aiden_json::{Object, Value};
use aiden_remote_proto::bot::BOT_ISSUE_MAX;
use aiden_remote_proto::bot::session::parse_bot_issue;
use aiden_remote_proto::time::iso_millis;

/// Host-stored Bot issue projected onto the wire (`BotIssue`).
#[derive(Debug, Clone)]
pub struct StoredBotIssue {
    /// Issue id.
    pub id: String,
    /// Issue kind.
    pub kind: String,
    /// Title.
    pub title: String,
    /// Body.
    pub body: String,
    /// Optional routine id.
    pub routine_id: Option<String>,
    /// Offered actions (JSON objects with `kind`, optional `routineId`).
    pub actions: Vec<Value>,
    /// Creation time in epoch ms.
    pub created_at_ms: i64,
    /// Resolution time in epoch ms, when resolved.
    pub resolved_at_ms: Option<i64>,
}

/// `toRemoteBotIssue`: converts one stored issue into the wire shape, or `None` if hidden/unrepresentable.
#[must_use]
pub fn to_remote_bot_issue(issue: &StoredBotIssue, access_requests: bool) -> Option<Value> {
    if issue.kind == "access_needed" && !access_requests {
        return None;
    }
    let resolved = issue.resolved_at_ms.is_some();
    let actions: Vec<Value> = if resolved {
        Vec::new()
    } else {
        issue
            .actions
            .iter()
            .filter(|a| {
                let kind = a.get("kind").and_then(Value::as_str).unwrap_or("");
                kind != "open_settings" && (access_requests || !matches!(kind, "allow_folder" | "dismiss_access"))
            })
            .cloned()
            .collect()
    };
    let mut obj = Object::new();
    obj.insert("id", issue.id.as_str().into());
    obj.insert("kind", issue.kind.as_str().into());
    obj.insert("title", issue.title.as_str().into());
    obj.insert("body", issue.body.as_str().into());
    if let Some(rid) = &issue.routine_id {
        obj.insert("routineId", rid.as_str().into());
    }
    obj.insert("actions", Value::Array(actions));
    obj.insert("createdAt", iso_millis(issue.created_at_ms).into());
    obj.insert("resolved", resolved.into());
    parse_bot_issue(&Value::Object(obj)).ok()
}

/// `toRemoteBotIssues`: oldest-first, bounded to `BOT_ISSUE_MAX`.
#[must_use]
pub fn to_remote_bot_issues(issues: &[StoredBotIssue], access_requests: bool) -> Vec<Value> {
    let mut filtered: Vec<&StoredBotIssue> =
        issues.iter().filter(|i| access_requests || i.kind != "access_needed").take(BOT_ISSUE_MAX).collect();
    filtered.reverse();
    filtered.into_iter().filter_map(|i| to_remote_bot_issue(i, access_requests)).collect()
}

/// `projectBotSummaryIssuesForAudience`: strips `issueCount` for devices without `bot:issues`.
#[must_use]
pub fn project_bot_summary_issues_for_audience(summary: &Value, has_issues_grant: bool) -> Value {
    if has_issues_grant {
        return summary.clone();
    }
    let Some(obj) = summary.as_object() else {
        return summary.clone();
    };
    if !obj.contains_key("issueCount") {
        return summary.clone();
    }
    let mut out = obj.clone();
    out.remove("issueCount");
    Value::Object(out)
}

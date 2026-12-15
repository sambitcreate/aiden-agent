//! Plan coverage checks: `main/services/bot-plans/coverage.ts`.

use std::collections::BTreeMap;

use super::domain::{ActionSurface, BotClassifiableAction, COMPUTER_USE_TOOL_NAME};
use super::model::{BotPlanItem, BotPlanRecordStatus, BotPlanRuleRef, request_ids_intersect};
use super::store::BotPlanRecord;
use super::support::{is_payment_host, parse_site_host};

/// `BotPlanCoverCheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPlanCoverCheck {
    /// Host execution identity.
    pub execution_id: serde_json::Value,
    /// Host operation fingerprint.
    pub operation_fingerprint: serde_json::Value,
    /// Tool being called.
    pub tool_name: String,
    /// Request ids of the run.
    pub request_ids: Vec<Option<String>>,
    /// The classified action.
    pub action: Option<BotClassifiableAction>,
    /// Whether the tool's baseline approval is being covered.
    pub baseline: bool,
    /// Ask-first rule refs the call needs.
    pub rules: Vec<BotPlanRuleRef>,
}

impl BotPlanCoverCheck {
    /// A check with a valid execution identity and operation fingerprint.
    pub fn new(execution_id: &str, operation_fingerprint: &str) -> Self {
        Self {
            execution_id: serde_json::Value::String(execution_id.to_owned()),
            operation_fingerprint: serde_json::Value::String(operation_fingerprint.to_owned()),
            tool_name: String::new(),
            request_ids: Vec::new(),
            action: None,
            baseline: false,
            rules: Vec::new(),
        }
    }

    /// The execution id, when it is a bounded non-empty string.
    pub fn execution_id(&self) -> Option<&str> {
        bounded_identity(&self.execution_id, 256)
    }

    /// The operation fingerprint, when it is a bounded non-empty string.
    pub fn operation_fingerprint(&self) -> Option<&str> {
        bounded_identity(&self.operation_fingerprint, 512)
    }
}

/// `boundedIdentity`: a non-empty string without control or direction marks.
pub fn bounded_identity(value: &serde_json::Value, max: usize) -> Option<&str> {
    let text = value.as_str()?;
    if text.trim().is_empty() || text.chars().count() > max {
        return None;
    }
    let has_control = text.chars().any(|ch| {
        let code = ch as u32;
        (code < 0x20 && !matches!(code, 0x09 | 0x0A | 0x0D))
            || (0x7F..=0x9F).contains(&code)
            || (0x202A..=0x202E).contains(&code)
            || (0x2066..=0x2069).contains(&code)
    });
    (!has_control).then_some(text)
}

fn site_matches(host: &str, action: &BotClassifiableAction) -> bool {
    if action.surface != ActionSurface::Browser {
        return false;
    }
    let Some(url) = action.url.as_deref() else { return false };
    // `new URL(url)` requires an absolute URL; parse_site_host assumes https for bare hosts.
    if !url.contains("://") {
        return false;
    }
    let Some(parsed) = parse_site_host(url) else { return false };
    parsed.http
        && !is_payment_host(&parsed.hostname)
        && (parsed.hostname == host || parsed.hostname.ends_with(&format!(".{host}")))
}

/// `botPlanCoveredItems`: all required surface/rule items, or no coverage.
pub fn bot_plan_covered_items(
    plan: &BotPlanRecord,
    used: &BTreeMap<String, i64>,
    check: &BotPlanCoverCheck,
    now: i64,
) -> Option<Vec<String>> {
    if plan.status != BotPlanRecordStatus::Active
        || now < plan.approved_at
        || now >= plan.expires_at
        || !request_ids_intersect(&plan.request_ids, &check.request_ids)
        || check.tool_name == COMPUTER_USE_TOOL_NAME
        || check.action.as_ref().is_some_and(|action| action.surface == ActionSurface::ComputerUse)
    {
        return None;
    }
    let mut matched: Vec<String> = Vec::new();
    if check.baseline {
        let surfaces: Vec<&BotPlanItem> = plan
            .proposal
            .items
            .iter()
            .filter(|item| match item {
                BotPlanItem::Connector { tools, .. } => check.action.as_ref().is_some_and(|action| {
                    action.surface == ActionSurface::Mcp
                        && tools.iter().any(|tool| {
                            Some(tool.server_id.as_str()) == action.server_id.as_deref()
                                && Some(tool.remote_name.as_str()) == action.remote_name.as_deref()
                        })
                }),
                BotPlanItem::Site { host, .. } => {
                    check.action.as_ref().is_some_and(|action| site_matches(host.as_str(), action))
                }
                _ => false,
            })
            .collect();
        if surfaces.is_empty() {
            return None;
        }
        for item in surfaces {
            matched.push(item.id().to_owned());
        }
    }
    for rule_ref in &check.rules {
        if rule_ref.id == "locked.credentials" || rule_ref.id == "locked.money" {
            return None;
        }
        let items: Vec<&BotPlanItem> = plan
            .proposal
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    BotPlanItem::Rule { rule_id, rule_fingerprint, .. }
                        if rule_id.as_str() == rule_ref.id.as_str() && rule_fingerprint.as_str() == rule_ref.fingerprint.as_str()
                )
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        for item in items {
            matched.push(item.id().to_owned());
        }
    }
    if matched.is_empty() {
        return None;
    }
    for item in &plan.proposal.items {
        if !matched.iter().any(|id| id == item.id()) {
            continue;
        }
        let max = item.max()?;
        if used.get(item.id()).copied().unwrap_or(0) >= max {
            return None;
        }
    }
    Some(matched)
}

//! Strict version-one plan store decoding: `main/services/bot-plans/store.ts`.
//!
//! A malformed record invalidates the whole file; a partial salvage could erase an ended
//! identity and show a new approval.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::model::{
    BOT_PLAN_LIMITS, BOT_PLAN_MAX_MS, BotAccessTarget, BotPlanEndedStatus, BotPlanItem, BotPlanProposal,
    BotPlanRecordStatus, BotPlanRuleRef, BotPlanStepStatus, bot_access_authorization_of,
};
use super::validate::bot_plan_proposal_fingerprint;

/// `BotPlanFile.version`.
pub const BOT_PLAN_FILE_VERSION: i64 = 1;
/// The most plan records one Bot's file keeps.
pub const BOT_PLAN_HISTORY_MAX: usize = 20;

/// `BotPlanFile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanFile {
    /// Version (`1`).
    pub version: i64,
    /// Full records.
    pub plans: Vec<BotPlanRecord>,
    /// Hash-only ended receipts.
    pub receipts: Vec<BotPlanReceipt>,
}

/// `BotPlanRecord.counted[executionId]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanReservation {
    /// Host operation fingerprint.
    pub operation_fingerprint: String,
    /// Item ids the operation covers.
    pub item_ids: Vec<String>,
    /// Admission time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admitted_at: Option<i64>,
}

/// `BotPlanRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanRecord {
    /// Plan id.
    pub plan_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// The captured proposal.
    pub proposal: BotPlanProposal,
    /// Request ids the plan serves.
    pub request_ids: Vec<String>,
    /// Status.
    pub status: BotPlanRecordStatus,
    /// Step statuses.
    pub steps: Vec<BotPlanStepStatus>,
    /// Origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Approval time.
    pub approved_at: i64,
    /// Expiry.
    pub expires_at: i64,
    /// Delivery deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<i64>,
    /// End time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    /// Revision.
    pub revision: i64,
    /// Durable reservations.
    pub counted: BTreeMap<String, PlanReservation>,
}

/// `BotPlanReceipt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotPlanReceipt {
    /// Plan id.
    pub plan_id: String,
    /// The plan identity fingerprint.
    pub identity_fingerprint: String,
    /// Ended status.
    pub status: BotPlanEndedStatus,
    /// Expiry.
    pub expires_at: i64,
    /// End time.
    pub ended_at: i64,
    /// Operation fingerprints already reserved.
    pub execution_fingerprints: Vec<String>,
}

impl BotPlanFile {
    /// An empty version-one file.
    pub fn empty() -> Self {
        Self { version: BOT_PLAN_FILE_VERSION, plans: Vec::new(), receipts: Vec::new() }
    }
}

/// A store text value: non-empty, at most `max` scalars, no hidden controls or direction marks.
fn store_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= max
        && !value.chars().any(|ch| {
            matches!(
                ch as u32,
                0x0000..=0x0008
                    | 0x000B
                    | 0x000C
                    | 0x000E..=0x001F
                    | 0x007F..=0x009F
                    | 0x202A..=0x202E
                    | 0x2066..=0x2069
            )
        })
}

fn hash_text(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn plan_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn bounded_strings(values: &[String], max_length: usize) -> bool {
    !values.is_empty()
        && values.len() <= max_length
        && values.iter().all(|value| store_text(value, 256))
        && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

fn cap(value: i64) -> bool {
    (1..=BOT_PLAN_LIMITS.max_ceiling).contains(&value)
}

fn item_of(item: &BotPlanItem, index: usize) -> bool {
    if item.id() != format!("i{}", index + 1) {
        return false;
    }
    match item {
        BotPlanItem::Connector { app, action, tools, max, .. } => {
            store_text(app, 200)
                && store_text(action, BOT_PLAN_LIMITS.action_chars)
                && cap(*max)
                && !tools.is_empty()
                && tools.len() <= BOT_PLAN_LIMITS.tools_per_item
                && tools.iter().all(|tool| {
                    store_text(&tool.model_name, 256)
                        && store_text(&tool.server_id, 256)
                        && store_text(&tool.remote_name, 256)
                        && store_text(&tool.title, 256)
                })
                && tools.iter().map(|tool| &tool.server_id).collect::<BTreeSet<_>>().len() == 1
        }
        BotPlanItem::Site { host, max, .. } => {
            store_text(host, 253)
                && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
                && host.contains('.')
                && cap(*max)
        }
        BotPlanItem::Files { path, .. } => {
            store_text(path, 4096) && (path.starts_with('/') || path == "~" || path.starts_with("~/")) && path != "/"
        }
        BotPlanItem::Shell { .. } => true,
        BotPlanItem::Rule { rule_id, rule_fingerprint, label, max, .. } => {
            store_text(rule_id, 256)
                && rule_id != "locked.money"
                && rule_id != "locked.credentials"
                && store_text(rule_fingerprint, 256)
                && store_text(label, 200)
                && cap(*max)
        }
    }
}

fn rule_refs(items: &[BotPlanItem]) -> Vec<BotPlanRuleRef> {
    items
        .iter()
        .filter_map(|item| match item {
            BotPlanItem::Rule { rule_id, rule_fingerprint, .. } => {
                Some(BotPlanRuleRef { id: rule_id.clone(), fingerprint: rule_fingerprint.clone() })
            }
            _ => None,
        })
        .collect()
}

/// `isBotPlanProposal`.
pub fn is_bot_plan_proposal(proposal: &BotPlanProposal) -> bool {
    if !store_text(&proposal.title, 80)
        || !store_text(&proposal.why, 300)
        || proposal.steps.is_empty()
        || proposal.steps.len() > 10
        || !proposal.steps.iter().all(|step| store_text(step, 200))
        || proposal.items.is_empty()
        || proposal.items.len() > 8
        || !proposal.items.iter().enumerate().all(|(index, item)| item_of(item, index))
    {
        return false;
    }
    let authorization = &proposal.authorization;
    if !store_text(&authorization.policy_revision, 256)
        || !store_text(&authorization.binding_revision, 256)
        || !hash_text(&authorization.proposal_fingerprint)
        || authorization.rules.len() > 8
        || !authorization.rules.iter().all(|rule| store_text(&rule.id, 256) && store_text(&rule.fingerprint, 256))
    {
        return false;
    }
    let grants: Vec<&BotPlanItem> =
        proposal.items.iter().filter(|item| matches!(item, BotPlanItem::Files { grant: true, .. })).collect();
    if grants.len() > 1 {
        return false;
    }
    if let Some(folder) = &authorization.folder {
        let value = serde_json::to_value(folder).unwrap_or(serde_json::Value::Null);
        let Some(parsed) = bot_access_authorization_of(&value) else { return false };
        if parsed.target != BotAccessTarget::Folder || grants.len() != 1 {
            return false;
        }
        let Some(BotPlanItem::Files { path, .. }) = grants.first().copied() else { return false };
        if path != &parsed.root {
            return false;
        }
    } else if !grants.is_empty() {
        return false;
    }
    if rule_refs(&proposal.items) != authorization.rules {
        return false;
    }
    bot_plan_proposal_fingerprint(proposal) == authorization.proposal_fingerprint
}

fn valid_time(value: i64) -> bool {
    value >= 0
}

fn record_of(record: &BotPlanRecord, bot_id: &str) -> bool {
    if !plan_id(&record.plan_id)
        || record.bot_id != bot_id
        || !store_text(&record.tool_call_id, 256)
        || !is_bot_plan_proposal(&record.proposal)
        || !bounded_strings(&record.request_ids, 256)
        || !matches!(
            record.status,
            BotPlanRecordStatus::Active
                | BotPlanRecordStatus::Finished
                | BotPlanRecordStatus::Stopped
                | BotPlanRecordStatus::Expired
        )
        || record.steps.len() != record.proposal.steps.len()
        || record.from.as_deref().is_some_and(|from| !store_text(from, 120))
        || !valid_time(record.approved_at)
        || !valid_time(record.expires_at)
        || record.expires_at <= record.approved_at
        || record.expires_at > record.approved_at + BOT_PLAN_MAX_MS
        || record.revision < 1
    {
        return false;
    }
    if let Some(deadline) = record.deadline
        && (!valid_time(deadline) || record.expires_at > deadline)
    {
        return false;
    }
    if record.status == BotPlanRecordStatus::Active {
        if record.ended_at.is_some() || record.steps.iter().all(|step| *step != BotPlanStepStatus::Pending) {
            return false;
        }
    } else if record.ended_at.is_none_or(|ended_at| !valid_time(ended_at)) {
        return false;
    }
    let mut used: BTreeMap<&str, i64> = BTreeMap::new();
    for (execution_id, reservation) in &record.counted {
        if !store_text(execution_id, 256)
            || !store_text(&reservation.operation_fingerprint, 512)
            || !bounded_strings(&reservation.item_ids, 8)
        {
            return false;
        }
        if let Some(admitted_at) = reservation.admitted_at
            && (!valid_time(admitted_at) || admitted_at < record.approved_at || admitted_at >= record.expires_at)
        {
            return false;
        }
        for id in &reservation.item_ids {
            let Some(item) = record.proposal.items.iter().find(|item| item.id() == id) else {
                return false;
            };
            let Some(max) = item.max() else { return false };
            let count = used.entry(id.as_str()).or_insert(0);
            *count += 1;
            if *count > max {
                return false;
            }
        }
    }
    true
}

fn receipt_of_file(receipt: &BotPlanReceipt, file: &BotPlanFile) -> bool {
    if !plan_id(&receipt.plan_id)
        || !hash_text(&receipt.identity_fingerprint)
        || !valid_time(receipt.expires_at)
        || !valid_time(receipt.ended_at)
        || !receipt.execution_fingerprints.iter().all(|fingerprint| hash_text(fingerprint))
        || receipt.execution_fingerprints.iter().collect::<BTreeSet<_>>().len() != receipt.execution_fingerprints.len()
    {
        return false;
    }
    if let Some(full) = file.plans.iter().find(|plan| plan.plan_id == receipt.plan_id)
        && (BotPlanRecordStatus::from_ended(receipt.status) != full.status
            || full.expires_at != receipt.expires_at
            || full.ended_at != Some(receipt.ended_at))
    {
        return false;
    }
    true
}

/// `parseBotPlanFile`.
pub fn parse_bot_plan_file(value: &aiden_json::Value, bot_id: &str) -> Option<BotPlanFile> {
    let file: BotPlanFile = aiden_json::from_value(value.clone()).ok()?;
    if file.version != 1
        || file.plans.len() > BOT_PLAN_HISTORY_MAX
        || !file.plans.iter().all(|record| record_of(record, bot_id))
        || file.plans.iter().map(|plan| &plan.plan_id).collect::<BTreeSet<_>>().len() != file.plans.len()
        || file.plans.iter().filter(|plan| plan.status == BotPlanRecordStatus::Active).count() > 1
    {
        return None;
    }
    if !file.receipts.iter().all(|receipt| receipt_of_file(receipt, &file)) {
        return None;
    }
    if file.receipts.iter().map(|receipt| &receipt.plan_id).collect::<BTreeSet<_>>().len() != file.receipts.len() {
        return None;
    }
    Some(file)
}

/// The JSON value of a plan file.
pub fn bot_plan_file_value(file: &BotPlanFile) -> Option<aiden_json::Value> {
    aiden_json::to_value(file).ok()
}

//! Durable Resume operation deduplication and cost-receipt scope nonces
//! (`main/services/bot-runtime/bot-resume-operations.ts`).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::durable_harness::DurableConversation;

/// Document kind storing accepted Resume operation receipts.
pub const BOT_RESUME_OPERATIONS_DOC_KIND: &str = "aiden.resume-operations";
/// Document kind storing the per-incarnation cost receipt scope nonce.
pub const BOT_COST_RECEIPT_SCOPE_DOC_KIND: &str = "aiden.cost-receipt-scope";

const RECEIPTS_MAX: usize = 512;
const RETENTION_MS: i64 = 24 * 60 * 60 * 1_000;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// One persisted Resume operation receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotResumeReceipt {
    pub id: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub accepted_at: i64,
    pub expires_at: i64,
}

/// Persisted document for `aiden.resume-operations`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotResumeOperationsDoc {
    pub receipts: Vec<BotResumeReceipt>,
}

/// Options supplied with a Resume operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotResumeOperationOptions {
    pub acknowledge_unknown_cost: bool,
    pub expected_submission_id: Option<String>,
    pub expected_cost_receipt_id: Option<String>,
}

/// Outcome of [`consume_bot_resume_operation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotResumeOperationOutcome {
    /// Fresh operation; caller may proceed to execute Resume.
    New,
    /// Identical operation id + signature already accepted within retention; observe only.
    Replayed,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn valid_source(value: &str) -> bool {
    !value.is_empty() && value.len() <= 32 && value.as_bytes()[0] != b'0' && value.bytes().all(|b| b.is_ascii_digit())
}

fn valid_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_cost_receipt_id(value: &str) -> bool {
    value.strip_prefix("cost_").is_some_and(valid_hex64)
}

fn valid_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if i == 14 {
            if b != b'4' {
                return false;
            }
        } else if i == 19 {
            if !matches!(b, b'8' | b'9' | b'a' | b'b') {
                return false;
            }
        } else if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    true
}

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Host-private session incarnation nonce; resets/forks cannot alias a prior cost dialog.
pub fn bot_cost_receipt_scope(conversation: &DurableConversation) -> Result<String, String> {
    let scope_key = conversation.id();
    let existing = conversation.read_doc(BOT_COST_RECEIPT_SCOPE_DOC_KIND, scope_key).map_err(|e| e.to_string())?;
    let mut nonce = existing.as_ref().and_then(|v| v.get("nonce")).and_then(Value::as_str).unwrap_or("").to_owned();
    if nonce.is_empty() {
        nonce = uuid::Uuid::new_v4().to_string();
        conversation
            .write_doc(BOT_COST_RECEIPT_SCOPE_DOC_KIND, scope_key, &json!({ "nonce": nonce }))
            .map_err(|e| e.to_string())?;
    }
    if !valid_uuid_v4(&nonce) {
        return Err("The saved cost decision scope is unavailable.".to_owned());
    }
    Ok(nonce)
}

/// Consumed before effects: a replay can observe current state, never perform Resume again.
///
/// A read-only `assert_eligible` refusal spends no identity; an already accepted replay
/// remains observational even while paused.
pub fn consume_bot_resume_operation<F>(
    conversation: &DurableConversation,
    id: &str,
    options: Option<&BotResumeOperationOptions>,
    source: Option<&str>,
    now: i64,
    assert_eligible: Option<F>,
) -> Result<BotResumeOperationOutcome, String>
where
    F: FnOnce() -> Result<(), String>,
{
    let invalid = "This Resume action is invalid. Review the current work and try a new action.";
    if !valid_id(id) || !(0..=MAX_SAFE_INTEGER - RETENTION_MS).contains(&now) {
        return Err(invalid.to_owned());
    }
    if let Some(s) = source
        && !valid_source(s)
    {
        return Err(invalid.to_owned());
    }
    let opts = options.cloned().unwrap_or_default();
    if let Some(ref sub) = opts.expected_submission_id
        && !valid_source(sub)
    {
        return Err(invalid.to_owned());
    }
    if let Some(ref cid) = opts.expected_cost_receipt_id
        && !valid_cost_receipt_id(cid)
    {
        return Err(invalid.to_owned());
    }

    let sig_json = serde_json::to_string(&json!({
        "acknowledgeUnknownCost": opts.acknowledge_unknown_cost,
        "expectedSubmissionId": opts.expected_submission_id,
        "expectedCostReceiptId": opts.expected_cost_receipt_id,
    }))
    .unwrap_or_default();
    let signature = sha256_hex(&sig_json);

    let scope_key = conversation.id();
    let raw = conversation.read_doc(BOT_RESUME_OPERATIONS_DOC_KIND, scope_key).map_err(|e| e.to_string())?;
    let stored: BotResumeOperationsDoc = match raw {
        None => BotResumeOperationsDoc::default(),
        Some(v) => {
            let doc: BotResumeOperationsDoc = serde_json::from_value(v).map_err(|_| {
                "Saved Resume decisions are unavailable. Preserve this Bot's session before retrying.".to_owned()
            })?;
            doc
        }
    };

    let unavailable = "Saved Resume decisions are unavailable. Preserve this Bot's session before retrying.";
    if stored.receipts.len() > RECEIPTS_MAX {
        return Err(unavailable.to_owned());
    }
    let mut seen_ids = HashSet::new();
    for row in &stored.receipts {
        if !seen_ids.insert(row.id.as_str())
            || !valid_id(&row.id)
            || !valid_hex64(&row.signature)
            || row.source.as_deref().is_some_and(|s| !valid_source(s))
            || row.accepted_at < 0
            || row.expires_at != row.accepted_at + RETENTION_MS
        {
            return Err(unavailable.to_owned());
        }
    }

    if let Some(prev) = stored.receipts.iter().find(|r| r.id == id && r.expires_at > now) {
        if prev.signature != signature {
            return Err(
                "This Resume identity was already used with a different decision. Review the current work and use a new action."
                    .to_owned(),
            );
        }
        return Ok(BotResumeOperationOutcome::Replayed);
    }

    let mut retained: Vec<BotResumeReceipt> = stored.receipts.into_iter().filter(|r| r.expires_at > now).collect();
    if retained.len() >= RECEIPTS_MAX {
        return Err("Recent Resume decisions are still protected. Try again after their retention period.".to_owned());
    }

    if let Some(check) = assert_eligible {
        check()?;
    }

    retained.push(BotResumeReceipt {
        id: id.to_owned(),
        signature,
        source: source.map(str::to_owned),
        accepted_at: now,
        expires_at: now + RETENTION_MS,
    });
    let next_doc = BotResumeOperationsDoc { receipts: retained };
    conversation
        .write_doc(
            BOT_RESUME_OPERATIONS_DOC_KIND,
            scope_key,
            &serde_json::to_value(&next_doc).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    Ok(BotResumeOperationOutcome::New)
}

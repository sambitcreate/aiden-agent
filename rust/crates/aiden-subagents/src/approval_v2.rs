//! Subagent V2 one-shot approval ledger and canonical argument digests
//! (port of `main/services/subagents/approval-v2.ts`).
//!
//! Re-exports [`SubagentRunGrantV2`] and [`next_subagent_run_grant_phase_v2`] from
//! `aiden_approvals::subagent_run_grant`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_json::Value;
use sha2::{Digest, Sha256};

pub use aiden_approvals::subagent_run_grant::{
    SubagentAuthorityLike, SubagentGrantAuthority, SubagentRunGrantEventV2, SubagentRunGrantPhaseV2,
    SubagentRunGrantV2, next_subagent_run_grant_phase_v2,
};

use crate::safe_text::is_safe_subagent_identifier;

pub const MAX_CANONICAL_ARGUMENT_BYTES: usize = 64 * 1024;
/// 30-minute approval window for background `needs_attention` waits (D3).
pub const SUBAGENT_BACKGROUND_APPROVAL_WINDOW_MS: i64 = 30 * 60_000;
const MAX_CANONICAL_DEPTH: usize = 32;
const MAX_CANONICAL_ENTRIES: usize = 2_048;
const MAX_PENDING_SUBAGENT_APPROVALS: usize = 128;
const MAX_SUBAGENT_APPROVAL_ID_ALLOCATION_ATTEMPTS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentApprovalBindingV2 {
    pub tree_root_id: String,
    pub run_id: String,
    pub child_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub owner_document_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub authority_revision: u32,
    pub argument_digest: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrepareSubagentApprovalV2Input {
    pub tree_root_id: String,
    pub run_id: String,
    pub child_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub owner_document_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub authority_revision: u32,
    pub arguments: Value,
    pub expires_at: i64,
}

struct CanonicalState {
    depth: usize,
    entries: usize,
}

fn canonical_value(value: &Value, state: &mut CanonicalState) -> Result<String, String> {
    state.entries += 1;
    if state.entries > MAX_CANONICAL_ENTRIES {
        return Err("Subagent approval arguments exceed their structural limit.".to_owned());
    }
    match value {
        Value::Null => Ok("null".to_owned()),
        Value::Bool(_) | Value::String(_) => Ok(aiden_json::to_string(value)),
        Value::Number(n) => {
            if !n.is_finite() {
                return Err("Subagent approval arguments are not finite.".to_owned());
            }
            let normalized = if *n == 0.0 { 0.0 } else { *n };
            Ok(aiden_json::to_string(&Value::from(normalized)))
        }
        Value::Array(items) => {
            state.depth += 1;
            if state.depth > MAX_CANONICAL_DEPTH || items.len() > MAX_CANONICAL_ENTRIES {
                state.depth -= 1;
                return Err("Subagent approval arguments exceed their structural limit.".to_owned());
            }
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(canonical_value(item, state)?);
            }
            state.depth -= 1;
            Ok(format!("[{}]", parts.join(",")))
        }
        Value::Object(map) => {
            state.depth += 1;
            if state.depth > MAX_CANONICAL_DEPTH {
                state.depth -= 1;
                return Err("Subagent approval arguments exceed their structural limit.".to_owned());
            }
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            let mut parts = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                parts.push(format!(
                    "{}:{}",
                    aiden_json::to_string(&Value::from(k.as_str())),
                    canonical_value(v, state)?
                ));
            }
            state.depth -= 1;
            Ok(format!("{{{}}}", parts.join(",")))
        }
    }
}

/// `subagentApprovalArgumentDigestV2`.
pub fn subagent_approval_argument_digest_v2(tool_name: &str, value: &Value) -> Result<String, String> {
    if !is_safe_subagent_identifier(tool_name) {
        return Err("Invalid subagent approval tool identity.".to_owned());
    }
    let mut wrapper = aiden_json::Object::new();
    wrapper.insert("toolName", Value::from(tool_name));
    wrapper.insert("arguments", value.clone());
    let mut state = CanonicalState { depth: 0, entries: 0 };
    let canonical = canonical_value(&Value::Object(wrapper), &mut state)?;
    if canonical.len() > MAX_CANONICAL_ARGUMENT_BYTES {
        return Err("Subagent approval arguments exceed their byte limit.".to_owned());
    }
    Ok(Sha256::digest(canonical.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
}

/// `canonicalSubagentApprovalArgumentsV2`.
pub fn canonical_subagent_approval_arguments_v2(value: &Value, maximum_bytes: usize) -> Result<String, String> {
    if !(1..=MAX_CANONICAL_ARGUMENT_BYTES).contains(&maximum_bytes) {
        return Err("Invalid subagent approval argument byte limit.".to_owned());
    }
    let mut state = CanonicalState { depth: 0, entries: 0 };
    let canonical = canonical_value(value, &mut state)?;
    if canonical.len() > maximum_bytes {
        return Err("Subagent approval arguments exceed their byte limit.".to_owned());
    }
    Ok(canonical)
}

fn valid_binding(binding: &SubagentApprovalBindingV2) -> bool {
    [
        binding.tree_root_id.as_str(),
        binding.run_id.as_str(),
        binding.child_id.as_str(),
        binding.chat_id.as_str(),
        binding.workspace_id.as_str(),
        binding.tool_call_id.as_str(),
        binding.tool_name.as_str(),
    ]
    .into_iter()
    .all(is_safe_subagent_identifier)
        && !binding.owner_document_id.is_empty()
        && binding.owner_document_id.len() <= 256
        && !binding.owner_document_id.contains('\0')
        && binding.authority_revision >= 1
        && binding.argument_digest.len() == 64
        && binding.argument_digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && binding.expires_at > 0
}

fn same_binding(binding: &SubagentApprovalBindingV2, current: &PrepareSubagentApprovalV2Input) -> bool {
    let Ok(digest) = subagent_approval_argument_digest_v2(&current.tool_name, &current.arguments) else {
        return false;
    };
    binding.tree_root_id == current.tree_root_id
        && binding.run_id == current.run_id
        && binding.child_id == current.child_id
        && binding.chat_id == current.chat_id
        && binding.workspace_id == current.workspace_id
        && binding.owner_document_id == current.owner_document_id
        && binding.tool_call_id == current.tool_call_id
        && binding.tool_name == current.tool_name
        && binding.authority_revision == current.authority_revision
        && binding.argument_digest == digest
        && binding.expires_at == current.expires_at
}

struct PendingEntry {
    binding: SubagentApprovalBindingV2,
    authorized: bool,
}

/// One-shot owner-bound approval ledger (`SubagentApprovalLedgerV2`).
pub struct SubagentApprovalLedgerV2 {
    pending: HashMap<String, PendingEntry>,
    call_owners: HashSet<String>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    allocate_id: Arc<dyn Fn() -> String + Send + Sync>,
}

impl Default for SubagentApprovalLedgerV2 {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentApprovalLedgerV2 {
    pub fn new() -> Self {
        let clock = SystemClock::new();
        Self::with_hooks(Arc::new(move || clock.now_ms()), Arc::new(|| format!("approval-{}", RandomIds.uuid())))
    }

    /// `new SubagentApprovalLedgerV2(now)`: an injected clock with the default id allocator.
    pub fn with_clock(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self::with_hooks(now, Arc::new(|| format!("approval-{}", RandomIds.uuid())))
    }

    pub fn with_hooks(
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        allocate_id: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self { pending: HashMap::new(), call_owners: HashSet::new(), now, allocate_id }
    }

    pub fn prepare(
        &mut self,
        input: &PrepareSubagentApprovalV2Input,
    ) -> Result<(String, SubagentApprovalBindingV2), String> {
        self.remove_expired();
        if self.pending.len() >= MAX_PENDING_SUBAGENT_APPROVALS {
            return Err("Too many subagent approvals are pending.".to_owned());
        }
        let argument_digest = subagent_approval_argument_digest_v2(&input.tool_name, &input.arguments)?;
        let binding = SubagentApprovalBindingV2 {
            tree_root_id: input.tree_root_id.clone(),
            run_id: input.run_id.clone(),
            child_id: input.child_id.clone(),
            chat_id: input.chat_id.clone(),
            workspace_id: input.workspace_id.clone(),
            owner_document_id: input.owner_document_id.clone(),
            tool_call_id: input.tool_call_id.clone(),
            tool_name: input.tool_name.clone(),
            authority_revision: input.authority_revision,
            argument_digest,
            expires_at: input.expires_at,
        };
        if !valid_binding(&binding) || binding.expires_at <= (self.now)() {
            return Err("Invalid or expired subagent approval binding.".to_owned());
        }
        let call_owner = format!("{}\0{}", binding.run_id, binding.tool_call_id);
        if self.call_owners.contains(&call_owner) {
            return Err("A subagent tool call already has an approval binding.".to_owned());
        }
        let mut approval_id = None;
        for _ in 0..MAX_SUBAGENT_APPROVAL_ID_ALLOCATION_ATTEMPTS {
            let candidate = (self.allocate_id)();
            if is_safe_subagent_identifier(&candidate) && !self.pending.contains_key(&candidate) {
                approval_id = Some(candidate);
                break;
            }
        }
        let Some(approval_id) = approval_id else {
            return Err("Could not allocate a subagent approval identity.".to_owned());
        };
        self.call_owners.insert(call_owner);
        self.pending.insert(approval_id.clone(), PendingEntry { binding: binding.clone(), authorized: false });
        Ok((approval_id, binding))
    }

    pub fn authorize(
        &mut self,
        approval_id: &str,
        owner_document_id: &str,
        current: &PrepareSubagentApprovalV2Input,
    ) -> bool {
        let now = (self.now)();
        let Some(entry) = self.pending.get_mut(approval_id) else {
            return false;
        };
        if entry.authorized || entry.binding.owner_document_id != owner_document_id {
            return false;
        }
        if entry.binding.expires_at <= now {
            self.remove(approval_id);
            return false;
        }
        if !same_binding(&entry.binding, current) {
            return false;
        }
        entry.authorized = true;
        true
    }

    pub fn consume(&mut self, approval_id: &str, current: &PrepareSubagentApprovalV2Input) -> bool {
        let now = (self.now)();
        let Some(entry) = self.pending.get(approval_id) else {
            return false;
        };
        if !entry.authorized {
            return false;
        }
        if entry.binding.expires_at <= now {
            self.remove(approval_id);
            return false;
        }
        if !same_binding(&entry.binding, current) {
            return false;
        }
        self.remove(approval_id);
        true
    }

    pub fn deny(&mut self, approval_id: &str, owner_document_id: &str) -> bool {
        let matches_owner =
            self.pending.get(approval_id).is_some_and(|e| e.binding.owner_document_id == owner_document_id);
        if !matches_owner {
            return false;
        }
        self.remove(approval_id);
        true
    }

    pub fn cancel_run(&mut self, run_id: &str) {
        let ids: Vec<String> =
            self.pending.iter().filter(|(_, e)| e.binding.run_id == run_id).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.remove(&id);
        }
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.call_owners.clear();
    }

    pub fn pending_count(&mut self) -> usize {
        self.remove_expired();
        self.pending.len()
    }

    fn remove_expired(&mut self) {
        let now = (self.now)();
        let expired: Vec<String> =
            self.pending.iter().filter(|(_, e)| e.binding.expires_at <= now).map(|(id, _)| id.clone()).collect();
        for id in expired {
            self.remove(&id);
        }
    }

    fn remove(&mut self, approval_id: &str) {
        if let Some(entry) = self.pending.remove(approval_id) {
            self.call_owners.remove(&format!("{}\0{}", entry.binding.run_id, entry.binding.tool_call_id));
        }
    }
}

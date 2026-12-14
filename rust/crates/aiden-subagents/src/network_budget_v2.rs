//! Shared main-owned per-authority network operation budget
//! (port of `main/services/subagents/network-budget-v2.ts`).

use std::collections::HashMap;

use crate::authority_v2::SubagentAuthorityV2;
use crate::wire::SubagentExecutionModeV2;

pub const MAX_SUBAGENT_NETWORK_BUDGETS: usize = 256;

struct NetworkBudgetEntry {
    signature: String,
    used: u32,
    maximum: u32,
}

fn key(authority: &SubagentAuthorityV2) -> String {
    format!("{}\0{}\0{}", authority.grant_id, authority.run_id, authority.authority_revision)
}

fn signature(authority: &SubagentAuthorityV2) -> String {
    serde_json::to_string(authority).unwrap_or_default()
}

/// One atomic main-owned budget shared by every outbound proxy for an authority (`SubagentNetworkBudgetV2`).
#[derive(Default)]
pub struct SubagentNetworkBudgetV2 {
    entries: HashMap<String, NetworkBudgetEntry>,
}

impl SubagentNetworkBudgetV2 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn consume(&mut self, authority: &SubagentAuthorityV2) -> Result<bool, String> {
        if authority.execution != SubagentExecutionModeV2::Foreground {
            return Err("Subagent network access is foreground-only.".to_owned());
        }
        let identity = key(authority);
        let exact = signature(authority);
        if let Some(existing) = self.entries.get(&identity) {
            if existing.signature != exact {
                return Err("Subagent network authority changed.".to_owned());
            }
        } else if self.entries.len() >= MAX_SUBAGENT_NETWORK_BUDGETS {
            return Err("Too many subagent network budgets are active.".to_owned());
        }
        let entry = self.entries.entry(identity).or_insert_with(|| NetworkBudgetEntry {
            signature: exact,
            used: 0,
            maximum: authority.budgets.max_network_operations,
        });
        if entry.used >= entry.maximum {
            return Err("Subagent network operation budget exhausted.".to_owned());
        }
        entry.used += 1;
        Ok(true)
    }

    pub fn release(&mut self, authority: &SubagentAuthorityV2) -> bool {
        let identity = key(authority);
        let matches = self.entries.get(&identity).is_some_and(|e| e.signature == signature(authority));
        if !matches {
            return false;
        }
        self.entries.remove(&identity).is_some()
    }

    pub fn used(&self, authority: &SubagentAuthorityV2) -> u32 {
        self.entries.get(&key(authority)).filter(|e| e.signature == signature(authority)).map_or(0, |e| e.used)
    }
}

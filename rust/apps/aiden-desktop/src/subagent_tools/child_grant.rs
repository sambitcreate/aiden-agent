//! A helper's grant while it runs: every tool that reaches outside asks it again before each call.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use aiden_subagent_tools::mcp::mutation::{ConsumeNetworkOpFn, MutationCurrentAuthorityFn};
use aiden_subagents::authority_v2::SubagentAuthorityV2;

/// The grant a helper started with, whether it still holds, and its one network budget.
#[derive(Clone)]
pub struct ChildGrant {
    authority: SubagentAuthorityV2,
    current: MutationCurrentAuthorityFn,
    consume: ConsumeNetworkOpFn,
}

impl ChildGrant {
    /// `current` answers the run's grant as it stands now, none once it was revoked. With no
    /// `consume` (a run outside a supervisor's batch) the grant counts its own budget.
    #[must_use]
    pub fn new(
        authority: SubagentAuthorityV2,
        current: MutationCurrentAuthorityFn,
        consume: Option<ConsumeNetworkOpFn>,
    ) -> Self {
        let consume = consume.unwrap_or_else(|| {
            let left = AtomicU32::new(authority.budgets.max_network_operations);
            Arc::new(move |_| left.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok())
        });
        Self { authority, current, consume }
    }

    #[must_use]
    pub fn authority(&self) -> &SubagentAuthorityV2 {
        &self.authority
    }

    /// The live check a broker makes before each call.
    #[must_use]
    pub fn current(&self) -> MutationCurrentAuthorityFn {
        Arc::clone(&self.current)
    }

    /// The network budget every outbound tool of the helper shares.
    #[must_use]
    pub fn consume(&self) -> ConsumeNetworkOpFn {
        Arc::clone(&self.consume)
    }

    /// TS `currentReadAuthority()`: the grant is still exactly the one the helper started with.
    ///
    /// # Errors
    /// When it was revoked, changed or has expired.
    pub fn assert_live(&self, now: i64) -> Result<SubagentAuthorityV2, String> {
        (self.current)(&self.authority.run_id)
            .filter(|current| *current == self.authority && current.expires_at > now)
            .ok_or_else(|| "Subagent MCP authority was revoked.".to_owned())
    }

    /// Spends one network operation of a grant that still holds.
    ///
    /// # Errors
    /// When the grant no longer holds or its budget is used up.
    pub fn spend_network(&self, now: i64) -> Result<(), String> {
        let current = self.assert_live(now)?;
        if (self.consume)(&current) { Ok(()) } else { Err("Subagent MCP network budget was not granted.".to_owned()) }
    }
}

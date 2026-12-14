//! Per-run subagent implementer grant (`SubagentRunGrantV2`).
//!
//! Port of `SubagentRunGrantV2` and `nextSubagentRunGrantPhaseV2` from
//! `main/services/subagents/approval-v2.ts`. Lives in `aiden-approvals` because it delegates
//! directly to [`crate::gate::plan_action_gate`] and is tested in the approval decision table;
//! `aiden-subagents` re-exports it and implements [`SubagentAuthorityLike`] for full
//! `SubagentAuthorityV2` values.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use aiden_core::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::coordinator::AbortSignal;
use crate::gate::{GateAccess, GateAction, GateContext, GateDecision, GateSurface, plan_action_gate};

/// Lifecycle phase of a subagent run grant (`SubagentRunGrantPhaseV2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubagentRunGrantPhaseV2 {
    /// No prompt has been requested yet.
    Unrequested,
    /// A single prompt is currently in flight.
    Requesting,
    /// Allowed for the remainder of this bound run.
    Granted,
    /// Denied by the person or failed/aborted (terminal).
    Denied,
    /// Explicitly revoked (terminal).
    Revoked,
}

/// Transition event for [`next_subagent_run_grant_phase_v2`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubagentRunGrantEventV2 {
    /// Start requesting permission.
    Request,
    /// Person allowed the grant.
    Allow,
    /// Person denied or the request failed/aborted.
    Deny,
    /// Explicitly revoke the grant.
    Revoke,
}

/// Pure transition table for [`SubagentRunGrantPhaseV2`] (`nextSubagentRunGrantPhaseV2`).
///
/// Only `Requesting` can reach `Granted`, so a grant is never issued unasked, and `Denied` and
/// `Revoked` are terminal, so an answer that lands after revocation cannot revive it. An event
/// with no transition from the current phase leaves the phase unchanged.
pub fn next_subagent_run_grant_phase_v2(
    phase: SubagentRunGrantPhaseV2,
    event: SubagentRunGrantEventV2,
) -> SubagentRunGrantPhaseV2 {
    use SubagentRunGrantEventV2 as E;
    use SubagentRunGrantPhaseV2 as P;
    if matches!(phase, P::Denied | P::Revoked) {
        return phase;
    }
    if event == E::Revoke {
        return P::Revoked;
    }
    if phase == P::Unrequested {
        return if event == E::Request { P::Requesting } else { phase };
    }
    if phase == P::Requesting {
        return match event {
            E::Allow => P::Granted,
            E::Deny => P::Denied,
            E::Request | E::Revoke => phase,
        };
    }
    phase
}

/// Computes `sha256("aiden-subagent-authority-v2\0" || json_bytes)` as lowercase hex, matching
/// `subagentAuthorityDigestV2` in `main/services/subagents/authority-v2.ts`.
pub fn subagent_authority_digest_from_json(json_str: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"aiden-subagent-authority-v2\0");
    hasher.update(json_str.as_bytes());
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Authority projection required by [`SubagentRunGrantV2`].
pub trait SubagentAuthorityLike {
    /// Expiry timestamp in epoch milliseconds (`authority.expiresAt`).
    fn expires_at_ms(&self) -> i64;
    /// Canonical authority digest (`subagentAuthorityDigestV2(authority)`).
    fn authority_digest(&self) -> String;
}

/// Lightweight authority record used when only `expiresAt` and serialized JSON identity are needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentGrantAuthority {
    /// Expiry timestamp in epoch milliseconds.
    pub expires_at_ms: i64,
    /// Precomputed digest (`subagent_authority_digest_from_json`).
    pub digest: String,
}

impl SubagentGrantAuthority {
    /// Builds a handle from an expiry timestamp and the serialized JSON string of the authority.
    pub fn from_json(expires_at_ms: i64, json: &str) -> Self {
        Self { expires_at_ms, digest: subagent_authority_digest_from_json(json) }
    }
}

impl SubagentAuthorityLike for SubagentGrantAuthority {
    fn expires_at_ms(&self) -> i64 {
        self.expires_at_ms
    }

    fn authority_digest(&self) -> String {
        self.digest.clone()
    }
}

struct GrantState {
    phase: SubagentRunGrantPhaseV2,
    settled: bool,
    wakers: Vec<Waker>,
}

struct WaitSettled {
    state: Arc<Mutex<GrantState>>,
}

impl Future for WaitSettled {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut guard = lock(&self.state);
        if guard.settled || guard.phase != SubagentRunGrantPhaseV2::Requesting {
            Poll::Ready(())
        } else {
            guard.wakers.push(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One in-memory decision for one child run and one privileged lane (`SubagentRunGrantV2`).
pub struct SubagentRunGrantV2 {
    state: Arc<Mutex<GrantState>>,
    condvar: Arc<Condvar>,
    authority_digest: String,
    permission: GateAccess,
    signal: Option<AbortSignal>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SubagentRunGrantV2 {
    /// Creates a new grant bound to `authority` and `permission`, using the system clock.
    pub fn new(authority: &impl SubagentAuthorityLike, permission: GateAccess, signal: Option<AbortSignal>) -> Self {
        let clock = SystemClock::new();
        Self::with_clock(authority, permission, signal, Arc::new(move || clock.now_ms()))
    }

    /// Creates a new grant with an explicit clock closure (in epoch milliseconds).
    pub fn with_clock(
        authority: &impl SubagentAuthorityLike,
        permission: GateAccess,
        signal: Option<AbortSignal>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        let phase = if permission == GateAccess::Full {
            SubagentRunGrantPhaseV2::Granted
        } else {
            SubagentRunGrantPhaseV2::Unrequested
        };
        Self {
            state: Arc::new(Mutex::new(GrantState { phase, settled: false, wakers: Vec::new() })),
            condvar: Arc::new(Condvar::new()),
            authority_digest: authority.authority_digest(),
            permission,
            signal,
            now,
        }
    }

    /// Current grant phase.
    pub fn phase(&self) -> SubagentRunGrantPhaseV2 {
        lock(&self.state).phase
    }

    fn bound(&self, authority: &impl SubagentAuthorityLike, permission: GateAccess) -> bool {
        let aborted = self.signal.as_ref().is_some_and(AbortSignal::aborted);
        !aborted
            && permission == self.permission
            && authority.expires_at_ms() > (self.now)()
            && authority.authority_digest() == self.authority_digest
    }

    fn apply_and_notify(&self, event: SubagentRunGrantEventV2, mark_settled: bool) {
        let wakers = {
            let mut guard = lock(&self.state);
            guard.phase = next_subagent_run_grant_phase_v2(guard.phase, event);
            if mark_settled {
                guard.settled = true;
            }
            if guard.settled || guard.phase != SubagentRunGrantPhaseV2::Requesting {
                std::mem::take(&mut guard.wakers)
            } else {
                Vec::new()
            }
        };
        self.condvar.notify_all();
        for waker in wakers {
            waker.wake();
        }
    }

    /// Whether the grant is currently active and bound to the given authority and permission.
    pub fn valid(&self, authority: &impl SubagentAuthorityLike, permission: GateAccess) -> bool {
        self.phase() == SubagentRunGrantPhaseV2::Granted && self.bound(authority, permission)
    }

    fn gate_decision(&self, authority: &impl SubagentAuthorityLike, permission: GateAccess) -> GateDecision {
        let phase = self.phase();
        let bound = self.bound(authority, permission);
        let mut action = GateAction {
            tool_name: "subagent_run_grant".to_owned(),
            consequential: Some(true),
            ..GateAction::default()
        };
        if !bound {
            action.stale = Some(true);
        }
        if matches!(phase, SubagentRunGrantPhaseV2::Denied | SubagentRunGrantPhaseV2::Revoked) {
            action.declined_in_run = Some(true);
        }
        if phase == SubagentRunGrantPhaseV2::Granted {
            action.granted = Some(true);
        }
        plan_action_gate(&GateContext::new(GateSurface::Subagent, self.permission), &action)
    }

    /// Synchronous version of `ensure` for callers without an async executor.
    pub fn ensure_sync<F>(&self, authority: &impl SubagentAuthorityLike, permission: GateAccess, request: F) -> bool
    where
        F: FnOnce() -> Result<bool, String>,
    {
        let decision = self.gate_decision(authority, permission);
        if matches!(decision, GateDecision::Allow { .. }) {
            return self.valid(authority, permission);
        }
        if !matches!(decision, GateDecision::Ask { .. }) {
            return false;
        }
        let is_initiator = {
            let mut guard = lock(&self.state);
            if guard.phase == SubagentRunGrantPhaseV2::Unrequested {
                guard.phase = next_subagent_run_grant_phase_v2(guard.phase, SubagentRunGrantEventV2::Request);
                true
            } else {
                false
            }
        };
        if is_initiator {
            let outcome = request();
            let aborted = self.signal.as_ref().is_some_and(AbortSignal::aborted);
            let ev = match outcome {
                Ok(true) if !aborted => SubagentRunGrantEventV2::Allow,
                _ => SubagentRunGrantEventV2::Deny,
            };
            self.apply_and_notify(ev, true);
        } else {
            let mut guard = lock(&self.state);
            if guard.phase != SubagentRunGrantPhaseV2::Requesting {
                return false;
            }
            while !guard.settled && guard.phase == SubagentRunGrantPhaseV2::Requesting {
                guard = self.condvar.wait(guard).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        self.valid(authority, permission)
    }

    /// Async `ensure` matching `SubagentRunGrantV2.ensure(authority, permission, request)`.
    /// Concurrent callers share the single in-flight request.
    pub async fn ensure<F, Fut>(
        &self,
        authority: &impl SubagentAuthorityLike,
        permission: GateAccess,
        request: F,
    ) -> bool
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<bool, String>>,
    {
        let decision = self.gate_decision(authority, permission);
        if matches!(decision, GateDecision::Allow { .. }) {
            return self.valid(authority, permission);
        }
        if !matches!(decision, GateDecision::Ask { .. }) {
            return false;
        }
        let is_initiator = {
            let mut guard = lock(&self.state);
            if guard.phase == SubagentRunGrantPhaseV2::Unrequested {
                guard.phase = next_subagent_run_grant_phase_v2(guard.phase, SubagentRunGrantEventV2::Request);
                true
            } else {
                false
            }
        };
        if is_initiator {
            let outcome = request().await;
            let aborted = self.signal.as_ref().is_some_and(AbortSignal::aborted);
            let ev = match outcome {
                Ok(true) if !aborted => SubagentRunGrantEventV2::Allow,
                _ => SubagentRunGrantEventV2::Deny,
            };
            self.apply_and_notify(ev, true);
        } else {
            if self.phase() != SubagentRunGrantPhaseV2::Requesting {
                return false;
            }
            WaitSettled { state: Arc::clone(&self.state) }.await;
        }
        self.valid(authority, permission)
    }

    /// Permanently revokes this grant (`revoke()`).
    pub fn revoke(&self) {
        self.apply_and_notify(SubagentRunGrantEventV2::Revoke, false);
    }
}

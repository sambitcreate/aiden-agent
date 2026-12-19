//! Port of `main/services/create-images/consent-core.ts`. Paid-run consents live only in memory.
//! They are single-use, bound to the document that asked, and expire after five minutes. Nothing
//! here sends a provider request; an unused or expired consent simply disappears.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, IdSource, RandomIds};

use crate::run_types::{ImageRunConsentPlan, ImageRunConsentRequest, RunCostEstimate, RunScope};

/// `CONSENT_TTL_MS`.
pub const CONSENT_TTL_MS: i64 = 5 * 60 * 1_000;
const MAX_PENDING: usize = 64;

/// `ConsentDraft`: a plan before it has an id and times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentDraft {
    /// The workflow.
    pub workflow_id: String,
    /// The revision it was planned from.
    pub workflow_revision: u64,
    /// What will run.
    pub scope: RunScope,
    /// Every paid request.
    pub requests: Vec<ImageRunConsentRequest>,
    /// `requests.len()`.
    pub total_requests: usize,
    /// Always unknown.
    pub estimate: RunCostEstimate,
}

struct Entry<T> {
    owner_key: String,
    plan: ImageRunConsentPlan,
    internal: T,
}

/// Unguessable consent ids: two random UUIDs without their hyphens, 244 random bits.
struct ConsentIds;

impl IdSource for ConsentIds {
    fn uuid(&self) -> String {
        format!("{}{}", RandomIds.uuid(), RandomIds.uuid()).replace('-', "")
    }
}

/// `RunConsentStore`.
pub struct RunConsentStore<T> {
    /// Oldest first.
    entries: Mutex<VecDeque<Entry<T>>>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
}

impl<T> RunConsentStore<T> {
    /// An empty store with random ids.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::with_ids(clock, Arc::new(ConsentIds))
    }

    /// An empty store whose ids come from `ids`.
    pub fn with_ids(clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Self {
        Self { entries: Mutex::default(), clock, ids }
    }

    /// The live entries.
    fn swept(&self) -> MutexGuard<'_, VecDeque<Entry<T>>> {
        let now = self.clock.now_ms();
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|entry| now < entry.plan.expires_at);
        entries
    }

    /// Remembers a plan for `owner_key`; the oldest pending consent is dropped past 64.
    pub fn issue(&self, owner_key: &str, draft: ConsentDraft, internal: T) -> ImageRunConsentPlan {
        let mut entries = self.swept();
        let created_at = self.clock.now_ms();
        let plan = ImageRunConsentPlan {
            consent_id: self.ids.uuid(),
            workflow_id: draft.workflow_id,
            workflow_revision: draft.workflow_revision,
            scope: draft.scope,
            requests: draft.requests,
            total_requests: draft.total_requests,
            estimate: draft.estimate,
            created_at,
            expires_at: created_at + CONSENT_TTL_MS,
        };
        entries.push_back(Entry { owner_key: owner_key.to_owned(), plan: plan.clone(), internal });
        while entries.len() > MAX_PENDING {
            entries.pop_front();
        }
        plan
    }

    /// Takes a consent. `None` when it is unknown, expired, or another document's; another
    /// document's attempt does not use it up.
    pub fn consume(&self, consent_id: &str, owner_key: &str) -> Option<(ImageRunConsentPlan, T)> {
        let mut entries = self.swept();
        let position =
            entries.iter().position(|entry| entry.plan.consent_id == consent_id && entry.owner_key == owner_key)?;
        entries.remove(position).map(|entry| (entry.plan, entry.internal))
    }

    /// Consents not yet used or expired.
    pub fn pending(&self) -> usize {
        self.swept().len()
    }
}

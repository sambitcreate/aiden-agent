//! port-of: main/services/create-images/consent-core.test.ts

use std::sync::Arc;

use aiden_core::{FakeClock, SequentialIds};
use aiden_create_images::consent_core::{CONSENT_TTL_MS, ConsentDraft, RunConsentStore};
use aiden_create_images::run_types::{ImageRunConsentPlan, ImageRunConsentRequest, RunCostEstimate, RunScope};
use pretty_assertions::assert_eq;

fn draft() -> ConsentDraft {
    ConsentDraft {
        workflow_id: "wf".to_owned(),
        workflow_revision: 2,
        scope: RunScope::All,
        requests: vec![ImageRunConsentRequest {
            node_id: "g".to_owned(),
            variant: 0,
            provider: "openrouter".to_owned(),
            provider_label: "OpenRouter".to_owned(),
            model: "m".to_owned(),
            model_label: "Model".to_owned(),
            reference_count: 0,
            reference_bytes: 0,
            pending_reference_count: 0,
            pending_reference_steps: None,
        }],
        total_requests: 1,
        estimate: RunCostEstimate::Unknown,
    }
}

fn store() -> (RunConsentStore<&'static str>, FakeClock) {
    let clock = FakeClock::new(10_000);
    let ids = Arc::new(SequentialIds::new(1, 0));
    (RunConsentStore::with_ids(Arc::new(clock.clone()), ids), clock)
}

/// ts: a consent names the plan, expires five minutes later and is single-use
#[test]
fn a_consent_names_the_plan_expires_five_minutes_later_and_is_single_use() {
    let (consents, _) = store();
    let plan = consents.issue("window-a", draft(), "digest");
    let draft = draft();
    let expected = ImageRunConsentPlan {
        consent_id: plan.consent_id.clone(),
        workflow_id: draft.workflow_id,
        workflow_revision: draft.workflow_revision,
        scope: draft.scope,
        requests: draft.requests,
        total_requests: draft.total_requests,
        estimate: draft.estimate,
        created_at: 10_000,
        expires_at: 10_000 + CONSENT_TTL_MS,
    };
    assert_eq!(plan, expected);
    assert_eq!(CONSENT_TTL_MS, 300_000);
    assert_eq!(consents.consume(&plan.consent_id, "window-a"), Some((expected, "digest")));
    assert_eq!(consents.consume(&plan.consent_id, "window-a"), None);
}

/// ts: another window can neither use a consent nor burn it
#[test]
fn another_window_can_neither_use_a_consent_nor_burn_it() {
    let (consents, _) = store();
    let plan = consents.issue("window-a", draft(), "digest");
    assert_eq!(consents.consume(&plan.consent_id, "window-b"), None);
    assert!(consents.consume(&plan.consent_id, "window-a").is_some());
}

/// ts: a consent is valid until its expiry instant and not after
#[test]
fn a_consent_is_valid_until_its_expiry_instant_and_not_after() {
    let (consents, clock) = store();
    let early = consents.issue("window-a", draft(), "a");
    let late = consents.issue("window-a", draft(), "b");
    clock.advance(CONSENT_TTL_MS.unsigned_abs() - 1);
    assert!(consents.consume(&early.consent_id, "window-a").is_some());
    clock.advance(1);
    assert_eq!(consents.consume(&late.consent_id, "window-a"), None);
    assert_eq!(consents.pending(), 0);
}

/// ts: pending consents are capped; the oldest is dropped first
#[test]
fn pending_consents_are_capped_the_oldest_is_dropped_first() {
    let (consents, _) = store();
    let first = consents.issue("window-a", draft(), "first");
    let second = consents.issue("window-a", draft(), "second");
    for _ in 0..63 {
        consents.issue("window-a", draft(), "later");
    }
    assert_eq!(consents.pending(), 64);
    assert_eq!(consents.consume(&first.consent_id, "window-a"), None);
    assert!(consents.consume(&second.consent_id, "window-a").is_some(), "only the oldest was dropped");
}

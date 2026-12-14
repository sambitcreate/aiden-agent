//! port-of: main/services/form-fill/batch-core.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_computer_use::form_fill::batch::{
    FORM_FILL_BATCH_VERSION, FormFillActionSource, FormFillBatchAction, FormFillBatchError, FormFillBatchErrorCode,
    FormFillBatchLedger, FormFillBatchPlan, FormFillBatchStatus, FormFillBatchWindow, form_fill_plan_digest,
};

fn make_plan() -> FormFillBatchPlan {
    FormFillBatchPlan {
        version: FORM_FILL_BATCH_VERSION,
        plan_id: "ffp-test-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        generation_id: "gen-1".to_owned(),
        document_id: "doc-1".to_owned(),
        attachment_id: "att-1".to_owned(),
        attachment_hash: "a".repeat(64),
        attachment_name: "patient.txt".to_owned(),
        window: FormFillBatchWindow {
            pid: 42,
            window_id: 7,
            app_name: "Safari".to_owned(),
            title: "Registration".to_owned(),
        },
        controller_epoch: 3,
        structure_hash: None,
        actions: vec![
            FormFillBatchAction {
                order: 0,
                element_index: 5,
                element_token: Some("tok-5".to_owned()),
                role: "AXTextField".to_owned(),
                label: "First name".to_owned(),
                entity_index: 0,
                value: "Ada".to_owned(),
                source: FormFillActionSource {
                    attachment_id: "att-1".to_owned(),
                    label: "First name".to_owned(),
                    line: 2,
                },
            },
            FormFillBatchAction {
                order: 1,
                element_index: 6,
                element_token: None,
                role: "AXTextField".to_owned(),
                label: "Last name".to_owned(),
                entity_index: 1,
                value: "Lovelace".to_owned(),
                source: FormFillActionSource {
                    attachment_id: "att-1".to_owned(),
                    label: "Last name".to_owned(),
                    line: 3,
                },
            },
        ],
        excluded_orders: None,
        max_actions: 2,
        submit: false,
        expires_at: 1_000_000,
    }
}

fn make_plan_with(patch: impl FnOnce(&mut FormFillBatchPlan)) -> FormFillBatchPlan {
    let mut plan = make_plan();
    patch(&mut plan);
    plan
}

fn ledger_at(now: u64) -> FormFillBatchLedger {
    FormFillBatchLedger::new(Arc::new(move || now))
}

fn ledger_with_clock(start: u64) -> (FormFillBatchLedger, Arc<AtomicU64>) {
    let clock = Arc::new(AtomicU64::new(start));
    let reader = Arc::clone(&clock);
    (FormFillBatchLedger::new(Arc::new(move || reader.load(Ordering::SeqCst))), clock)
}

fn assert_code<T: std::fmt::Debug>(result: Result<T, FormFillBatchError>, code: FormFillBatchErrorCode) {
    assert_eq!(result.unwrap_err().code, code);
}

/// ts: digest is stable and covers every bound field
#[test]
fn digest_is_stable_and_covers_every_bound_field() {
    let plan = make_plan();
    let digest = form_fill_plan_digest(&plan);
    assert_eq!(digest, form_fill_plan_digest(&plan.clone()));
    let mutations: Vec<(&str, Box<dyn Fn(&mut FormFillBatchPlan)>)> = vec![
        ("chat", Box::new(|p| p.chat_id = "chat-2".to_owned())),
        ("generation", Box::new(|p| p.generation_id = "gen-2".to_owned())),
        ("document", Box::new(|p| p.document_id = "doc-2".to_owned())),
        ("attachment", Box::new(|p| p.attachment_id = "att-2".to_owned())),
        ("attachment hash", Box::new(|p| p.attachment_hash = "b".repeat(64))),
        (
            "window",
            Box::new(|p| {
                p.window = FormFillBatchWindow {
                    pid: 42,
                    window_id: 8,
                    app_name: "Safari".to_owned(),
                    title: "Registration".to_owned(),
                };
            }),
        ),
        ("epoch", Box::new(|p| p.controller_epoch = 4)),
        ("expiry", Box::new(|p| p.expires_at = 2_000_000)),
        ("action value", Box::new(|p| p.actions[0].value = "Grace".to_owned())),
        ("submit", Box::new(|p| p.submit = true)),
    ];
    for (name, patch) in mutations {
        let mut changed = plan.clone();
        patch(&mut changed);
        assert_ne!(form_fill_plan_digest(&changed), digest, "digest must change when {name} changes");
    }
}

/// ts: authorize issues a one-use token bound to the minted digest
#[test]
fn authorize_issues_a_one_use_token_bound_to_the_minted_digest() {
    let ledger = ledger_at(500_000);
    let plan = make_plan();
    let digest = ledger.mint(plan.clone());
    let (token, _) = ledger.authorize(&plan.plan_id, &digest, &[]).unwrap();
    assert!(token.starts_with("ffb-"), "{token}");
    let bound = ledger.consume(&token, &plan).unwrap();
    assert_eq!(bound.plan_id, plan.plan_id);
    assert_eq!(ledger.status_of(&plan.plan_id), Some(FormFillBatchStatus::Consumed));
}

/// ts: consume rejects a second use and an unapproved call
#[test]
fn consume_rejects_a_second_use_and_an_unapproved_call() {
    let ledger = ledger_at(500_000);
    let plan = make_plan();
    let digest = ledger.mint(plan.clone());
    let (token, _) = ledger.authorize(&plan.plan_id, &digest, &[]).unwrap();
    ledger.consume(&token, &plan).unwrap();
    assert_code(ledger.consume(&token, &plan), FormFillBatchErrorCode::PlanConsumed);
    assert_code(ledger.consume("ffb-forged", &plan), FormFillBatchErrorCode::NotAuthorized);
}

/// ts: authorize rejects a plan whose contents changed after review
#[test]
fn authorize_rejects_a_plan_whose_contents_changed_after_review() {
    let ledger = ledger_at(500_000);
    let plan = make_plan();
    ledger.mint(plan.clone());
    assert_code(ledger.authorize(&plan.plan_id, &"0".repeat(64), &[]), FormFillBatchErrorCode::PlanMismatch);
}

/// ts: consume rejects a tampered plan passed at execution
#[test]
fn consume_rejects_a_tampered_plan_passed_at_execution() {
    let ledger = ledger_at(500_000);
    let plan = make_plan();
    let digest = ledger.mint(plan.clone());
    let (token, _) = ledger.authorize(&plan.plan_id, &digest, &[]).unwrap();
    let mut tampered = plan.clone();
    tampered.actions[0].value = "Mallory".to_owned();
    assert_code(ledger.consume(&token, &tampered), FormFillBatchErrorCode::PlanMismatch);
}

/// ts: expiry, revocation, and generation revocation fail closed
#[test]
fn expiry_revocation_and_generation_revocation_fail_closed() {
    let (ledger, now) = ledger_with_clock(500_000);
    let expired = make_plan_with(|p| p.plan_id = "ffp-exp".to_owned());
    ledger.mint(expired.clone());
    now.store(2_000_000, Ordering::SeqCst);
    assert_code(
        ledger.authorize(&expired.plan_id, &ledger.digest_of(&expired.plan_id).unwrap(), &[]),
        FormFillBatchErrorCode::PlanExpired,
    );
    assert_eq!(ledger.status_of(&expired.plan_id), Some(FormFillBatchStatus::Expired));

    now.store(500_000, Ordering::SeqCst);
    let revoked = make_plan_with(|p| p.plan_id = "ffp-rev".to_owned());
    let revoked_digest = ledger.mint(revoked.clone());
    ledger.revoke(&revoked.plan_id);
    assert_code(ledger.authorize(&revoked.plan_id, &revoked_digest, &[]), FormFillBatchErrorCode::PlanRevoked);

    let generation_plan = make_plan_with(|p| {
        p.plan_id = "ffp-gen".to_owned();
        p.generation_id = "gen-9".to_owned();
    });
    let generation_digest = ledger.mint(generation_plan.clone());
    ledger.revoke_generation("gen-9");
    assert_code(
        ledger.authorize(&generation_plan.plan_id, &generation_digest, &[]),
        FormFillBatchErrorCode::PlanRevoked,
    );

    let other_generation = make_plan_with(|p| {
        p.plan_id = "ffp-gen2".to_owned();
        p.generation_id = "gen-8".to_owned();
    });
    let other_digest = ledger.mint(other_generation.clone());
    assert_eq!(ledger.status_of(&other_generation.plan_id), Some(FormFillBatchStatus::Pending));
    ledger.revoke_all();
    assert_code(ledger.authorize(&other_generation.plan_id, &other_digest, &[]), FormFillBatchErrorCode::PlanRevoked);
}

/// ts: an authorized plan that expires before execution cannot be consumed
#[test]
fn an_authorized_plan_that_expires_before_execution_cannot_be_consumed() {
    let (ledger, now) = ledger_with_clock(500_000);
    let plan = make_plan_with(|p| p.plan_id = "ffp-late".to_owned());
    let (token, _) = ledger.authorize(&plan.plan_id, &ledger.mint(plan.clone()), &[]).unwrap();
    now.store(plan.expires_at, Ordering::SeqCst);
    assert_code(ledger.consume(&token, &plan), FormFillBatchErrorCode::PlanExpired);
    now.store(500_000, Ordering::SeqCst);
    // A clock rollback must not revive it.
    assert_code(ledger.consume(&token, &plan), FormFillBatchErrorCode::PlanExpired);
    assert_eq!(ledger.status_of(&plan.plan_id), Some(FormFillBatchStatus::Expired));
}

/// ts: revoking an authorized plan closes its token, and a consumed plan stays consumed
#[test]
fn revoking_an_authorized_plan_closes_its_token_and_a_consumed_plan_stays_consumed() {
    let ledger = ledger_at(500_000);
    let revoked = make_plan_with(|p| p.plan_id = "ffp-token-revoked".to_owned());
    let (token, _) = ledger.authorize(&revoked.plan_id, &ledger.mint(revoked.clone()), &[]).unwrap();
    ledger.revoke(&revoked.plan_id);
    assert_code(ledger.consume(&token, &revoked), FormFillBatchErrorCode::PlanRevoked);

    let used = make_plan_with(|p| p.plan_id = "ffp-used".to_owned());
    let (authority_token, authority_plan) = ledger.authorize(&used.plan_id, &ledger.mint(used.clone()), &[]).unwrap();
    ledger.consume(&authority_token, &authority_plan).unwrap();
    ledger.revoke_all();
    assert_eq!(ledger.status_of(&used.plan_id), Some(FormFillBatchStatus::Consumed));
}

/// ts: row deselection authorizes a strict subset with its own digest
#[test]
fn row_deselection_authorizes_a_strict_subset_with_its_own_digest() {
    let ledger = ledger_at(500_000);
    let plan = make_plan();
    let digest = ledger.mint(plan.clone());
    let (token, derived) = ledger.authorize(&plan.plan_id, &digest, &[1]).unwrap();
    assert_eq!(derived.excluded_orders, Some(vec![1]));
    assert_ne!(form_fill_plan_digest(&derived), digest);
    assert_code(
        ledger.authorize(&make_plan_with(|p| p.plan_id = "ffp-x".to_owned()).plan_id, &digest, &[9]),
        FormFillBatchErrorCode::PlanUnknown,
    );
    ledger.consume(&token, &derived).unwrap();
    // Token is bound to the derived digest — replaying the unfiltered plan fails.
    let ledger2 = ledger_at(500_000);
    let plan2 = make_plan_with(|p| p.plan_id = "ffp-2".to_owned());
    let digest2 = ledger2.mint(plan2.clone());
    let (token2, _) = ledger2.authorize(&plan2.plan_id, &digest2, &[0]).unwrap();
    assert_code(ledger2.consume(&token2, &plan2), FormFillBatchErrorCode::PlanMismatch);
    assert_code(ledger_at(500_000).authorize(&plan.plan_id, &digest, &[]), FormFillBatchErrorCode::PlanUnknown);
}

/// ts: deselection of a row outside the plan is rejected
#[test]
fn deselection_of_a_row_outside_the_plan_is_rejected() {
    let ledger = ledger_at(500_000);
    let plan = make_plan();
    let digest = ledger.mint(plan.clone());
    assert_code(ledger.authorize(&plan.plan_id, &digest, &[7]), FormFillBatchErrorCode::PlanMismatch);
}

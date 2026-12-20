//! port-of: main/services/create-images/run-ledger.perf.test.ts
//!
//! The TS budget is one second in a run of its own. This file stays in `parity` so
//! `cargo xtask parity verify` (which reads `ci` and `e2e` JUnit reports) verifies both `/// ts:`
//! cases in concurrent unoptimized CI with a wide 10 s scaling guard; the isolated opt-in suite
//! enforcing TS's exact 1 s budgets lives in `tests/manual/main.rs`
//! (`cargo xtask test --profile manual -p aiden-create-images`).

use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_create_images::image_port::create_image_generation_port;
use aiden_create_images::ipc_types::{GetRunRequest, PrepareRunRequest, PrepareRunResponse};
use aiden_create_images::run_coordinator::{ImageRunCoordinator, RunCoordinatorDependencies, StoredWorkflows};
use aiden_create_images::run_ledger::{
    AttemptFinish, CreateAttempt, CreateRunInput, ImageRunLedger, ImageRunLedgerOptions, RunHistory as _,
    RunRecords as _,
};
use aiden_create_images::run_types::{AttemptCostStatus, RunScope, RunState};
use aiden_create_images::scheduler_core::StepState;
use aiden_testkit::TempRoot;
use pretty_assertions::assert_eq;

use crate::support::{
    Assets, HookedLedger, OpenRouterHost, edge, fake_image_models, generate, nano_banana, open_workflows, out, output,
    prompt, save_workflow,
};

const BUDGET: Duration = Duration::from_secs(10);

/// ts: a 500-node run spends under one second inside the ledger
#[tokio::test]
async fn a_500_node_run_spends_little_time_inside_the_ledger() {
    let root = TempRoot::new();
    let assets = Assets::open(&root.path().join("assets"));
    let workflows = open_workflows(root.path(), &assets);
    let options = ImageRunLedgerOptions::new(root.path().join("create-images"));
    let ledger = Arc::new(HookedLedger::new(&Arc::new(ImageRunLedger::open(&options).unwrap()), |_| Ok(())));
    let fake = fake_image_models();
    let coordinator = ImageRunCoordinator::new(RunCoordinatorDependencies::new(
        Arc::clone(&ledger) as _,
        create_image_generation_port(Arc::clone(&fake) as _, Arc::new(OpenRouterHost)),
        Arc::clone(&assets.0) as _,
        Arc::new(StoredWorkflows(Arc::clone(&workflows))),
    ));
    // 1 prompt, 4 Generate nodes (the request cap) and 495 Output nodes: 500 nodes, 499 edges.
    let doc = save_workflow(&workflows, |doc| {
        doc.nodes = vec![prompt("p", "A red bicycle at dawn")];
        doc.edges = Vec::new();
        for index in 0..4 {
            let id = format!("g{index}");
            doc.nodes.push(generate(&id));
            doc.edges.push(edge("p", "text", &id, "prompt"));
        }
        for index in 0..495 {
            let id = format!("o{index}");
            doc.nodes.push(output(&id));
            doc.edges.push(edge(&format!("g{}", index % 4), "images", &id, "images"));
        }
    });
    assert_eq!(doc.nodes.len(), 500);
    let request = PrepareRunRequest { workflow_id: doc.id.clone(), revision: doc.revision, scope: RunScope::All };
    let PrepareRunResponse::Plan(plan) = coordinator.prepare("1:doc", &request).await.unwrap() else {
        panic!("not planned")
    };
    let run_id = coordinator.start("1:doc", &plan.consent_id).await.unwrap().unwrap();
    coordinator.when_idle().await;

    let snapshot = coordinator.get_run(&GetRunRequest::Run { run_id }).unwrap().unwrap();
    assert_eq!((snapshot.attempts.len(), snapshot.run.state), (500, RunState::Succeeded));
    assert_eq!(fake.count(), 4);
    let spent = ledger.spent();
    assert!(spent > Duration::ZERO && spent < BUDGET, "ledger time {spent:?}");
    coordinator.shutdown("test-end").await;
}

/// ts: 500 provider-shaped attempts claim and finish in under one second
#[test]
fn five_hundred_attempts_claim_and_finish_quickly() {
    let root = TempRoot::new();
    let ledger = ImageRunLedger::open(&ImageRunLedgerOptions::new(root.path())).unwrap();
    let nodes: Vec<String> = (0..500).map(|index| format!("g{index}")).collect();
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let attempt = |node_id: &String| CreateAttempt {
        node_id: node_id.clone(),
        variant: 0,
        provider: Some(nano_banana().provider),
        model: Some(nano_banana().id),
    };
    ledger
        .create_run(&CreateRunInput {
            run_id: "perf".to_owned(),
            workflow_id: "wf".to_owned(),
            workflow_revision: 1,
            scope: RunScope::All,
            request_limit: 500,
            attempts: nodes.iter().map(attempt).collect(),
        })
        .unwrap();
    for node_id in &nodes {
        assert!(ledger.claim_provider_request("perf", node_id, 0, None).unwrap());
        let finish = AttemptFinish {
            cost_status: Some(AttemptCostStatus::Unavailable),
            output: vec![out("a")],
            ..AttemptFinish::new("perf", node_id, 0, StepState::Succeeded)
        };
        ledger.finish_attempts(&[finish]).unwrap();
    }
    ledger.finish_run("perf", RunState::Succeeded, None).unwrap();
    let elapsed = clock.monotonic().saturating_sub(started);
    assert_eq!(ledger.snapshot("perf").unwrap().unwrap().run.requests_sent, 500);
    assert!(elapsed < BUDGET, "500 claims and finishes took {elapsed:?}");
    ledger.close();
}

//! Opt-in performance budgets for `aiden-create-images` run ledger (mirroring
//! `main/services/create-images/run-ledger.perf.test.ts` with TS's exact 1,000 ms budget).
//!
//! Run serially outside CI:
//! - Debug:   `cargo xtask test --profile manual -p aiden-create-images`
//! - Release: `cargo test --locked --release -p aiden-create-images --test manual -- --test-threads=1 --nocapture`
//!
//! Never carries `//! port-of:` or `/// ts:` parity markers: those stay on
//! `tests/parity/run_ledger_perf.rs` so `cargo xtask parity check` and `cargo xtask parity verify`
//! remain satisfied without ledger edits.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "opt-in perf harness")]

#[path = "../parity/support.rs"]
#[allow(dead_code, reason = "reuses a subset of parity support helpers")]
mod support;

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

/// Exact TS budget (`BUDGET_MS = 1_000` in `main/services/create-images/run-ledger.perf.test.ts`).
const BUDGET: Duration = Duration::from_secs(1);
const MEASURED_RUNS: usize = 3;

fn build_profile() -> &'static str {
    if cfg!(debug_assertions) { "debug" } else { "release" }
}

fn median_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

async fn run_500_node_once() -> Duration {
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
    coordinator.shutdown("test-end").await;
    spent
}

fn run_500_attempts_once() -> Duration {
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
    ledger.close();
    elapsed
}

#[tokio::test]
async fn run_ledger_500_node_run_under_one_second() {
    // Warm up SQLite / allocator before timing.
    let _warmup = run_500_node_once().await;
    let mut samples = Vec::with_capacity(MEASURED_RUNS);
    for _ in 0..MEASURED_RUNS {
        let spent = run_500_node_once().await;
        assert!(spent > Duration::ZERO);
        samples.push(spent.as_secs_f64() * 1_000.0);
    }
    let median = median_ms(&mut samples);
    let max = samples.iter().copied().fold(0.0_f64, f64::max);
    eprintln!(
        "[perf:aiden-create-images] 500_node_run_ledger profile={} median={median:.2}ms max={max:.2}ms budget={:.1}ms",
        build_profile(),
        BUDGET.as_secs_f64() * 1_000.0,
    );
    assert!(
        median < BUDGET.as_secs_f64() * 1_000.0,
        "500-node run ledger median {median:.2} ms exceeded {:.1} ms budget",
        BUDGET.as_secs_f64() * 1_000.0,
    );
}

#[test]
fn run_ledger_500_attempts_claim_and_finish_under_one_second() {
    let _warmup = run_500_attempts_once();
    let mut samples = Vec::with_capacity(MEASURED_RUNS);
    for _ in 0..MEASURED_RUNS {
        let elapsed = run_500_attempts_once();
        assert!(elapsed > Duration::ZERO);
        samples.push(elapsed.as_secs_f64() * 1_000.0);
    }
    let median = median_ms(&mut samples);
    let max = samples.iter().copied().fold(0.0_f64, f64::max);
    eprintln!(
        "[perf:aiden-create-images] 500_attempts_claim_finish profile={} median={median:.2}ms max={max:.2}ms budget={:.1}ms",
        build_profile(),
        BUDGET.as_secs_f64() * 1_000.0,
    );
    assert!(
        median < BUDGET.as_secs_f64() * 1_000.0,
        "500 attempts claim+finish median {median:.2} ms exceeded {:.1} ms budget",
        BUDGET.as_secs_f64() * 1_000.0,
    );
}

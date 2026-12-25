//! Rust-only: how long a server that starts may be silent, when reading its sockets takes longer.

use std::sync::atomic::Ordering;

use aiden_design_canvas::app_server_b::launch_support::DesignAppConsentAnswer;
use aiden_design_canvas::app_server_b::server_main::DESIGN_APP_READY_IDLE_MS;
use aiden_design_core::design_app::{DesignAppPhase, DesignAppProblem};

use super::main_harness::{Harness, HarnessOptions, settle};

#[tokio::test]
async fn output_counts_while_the_sockets_are_still_being_read() {
    let h = Harness::new(HarnessOptions::default());
    h.jobs.sockets_hang.store(true, Ordering::Relaxed);
    let (srv, input) = (h.servers.clone(), h.input());
    let start = tokio::spawn(async move { srv.start(input).await });
    settle().await;
    h.answer(DesignAppConsentAnswer::Allow).await;
    let job = h.jobs.last();
    for _ in 0..2 {
        h.clock.advance(DESIGN_APP_READY_IDLE_MS / 2).await;
        h.jobs.output(&job.view.id, "compiling...\n");
        h.clock.advance(DESIGN_APP_READY_IDLE_MS / 2).await;
        assert_eq!(h.latest(".", "ws").unwrap().phase, DesignAppPhase::Starting);
    }
    h.clock.advance(DESIGN_APP_READY_IDLE_MS).await;
    let problem = start.await.unwrap().problem;
    assert!(matches!(problem, Some(DesignAppProblem::NotReady { .. })), "silent for too long: {problem:?}");
}

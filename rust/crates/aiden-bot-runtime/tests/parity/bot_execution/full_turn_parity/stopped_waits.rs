//! Stop drops a request that still waits for its Bot's turn (`durable_harness.rs`), so the wait must end
//! without another poll. In main such a request never reached `active` (bot-dispatch-coordinator.ts:7-29).

use std::sync::Arc;
use std::time::Duration;

use aiden_bot_runtime::bot_execution::{BotDispatchCoordinator, BotDispatchLease};
use aiden_bot_runtime::error::BotSignal;
use tokio::time::timeout;

async fn acquire(coordinator: Arc<BotDispatchCoordinator>, scopes: &[&str]) -> BotDispatchLease {
    let scopes: Vec<String> = scopes.iter().map(|scope| (*scope).to_owned()).collect();
    coordinator.acquire("request", &scopes, BotSignal::new()).await.expect("never aborted")
}

/// rust-only: a wait that is dropped, before or after its turn came, leaves the turn to the next request
#[tokio::test]
async fn a_dropped_wait_keeps_no_turn() {
    for turn_came_first in [false, true] {
        let coordinator = BotDispatchCoordinator::new();
        let first = acquire(Arc::clone(&coordinator), &["bot:root"]).await;
        let mut stopped = Box::pin(acquire(Arc::clone(&coordinator), &["bot:helper", "bot:root"]));
        assert!(timeout(Duration::ZERO, &mut stopped).await.is_err(), "the first request has the turn");
        if turn_came_first {
            drop(first);
            drop(stopped);
        } else {
            drop(stopped);
            drop(first);
        }
        for scope in ["bot:helper", "bot:root"] {
            let next = timeout(Duration::from_secs(5), acquire(Arc::clone(&coordinator), &[scope])).await;
            assert!(next.is_ok(), "{scope} is free (turn came first: {turn_came_first})");
        }
    }
}

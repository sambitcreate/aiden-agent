//! Asks several MCP servers at once (`mapWithConcurrency` in `main/shared/concurrency.ts`).

use std::future::Future;

use tokio::sync::Semaphore;

/// Servers asked at the same time (`CONNECTOR_DISCOVERY_CONCURRENCY`, `MCP_EVENTS_LIST_CONCURRENCY`,
/// `MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY`).
pub const MCP_SERVERS_AT_ONCE: usize = 4;

/// Run `ask` for every item, [`MCP_SERVERS_AT_ONCE`] at a time, started and answered in the order of
/// `items`. A server that is done makes room for the next one, so a silent one holds up only itself.
pub async fn ask_servers<T, F: Future>(items: impl IntoIterator<Item = T>, ask: impl Fn(T) -> F) -> Vec<F::Output> {
    let (slots, ask) = (&Semaphore::new(MCP_SERVERS_AT_ONCE), &ask);
    let answers = items.into_iter().map(|item| async move {
        // Never closed. `ask` runs only once its turn has come.
        let _slot = slots.acquire().await;
        ask(item).await
    });
    futures_util::future::join_all(answers).await
}

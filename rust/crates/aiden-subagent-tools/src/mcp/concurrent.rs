//! One concurrent wave of subagent MCP inspections (main #1117, `subagent-mcp-concurrent.ts`).

use std::future::Future;

use futures_util::future::join_all;
use tokio_util::sync::CancellationToken;

/// Runs `run` for every item at once and returns the results in input order.
///
/// The first failure cancels its siblings, and every sibling is still awaited, so nothing
/// outlives the wave. The reported failure is the earliest one in input order that is not merely
/// a sibling's cancellation (`is_cancelled`): which server answers first never picks the message.
pub(crate) async fn run_subagent_mcp_concurrent_wave<T, R, E, F, Fut>(
    items: Vec<T>,
    signal: &CancellationToken,
    cancelled: impl Fn() -> E,
    is_cancelled: impl Fn(&E) -> bool,
    run: F,
) -> Result<Vec<R>, E>
where
    F: Fn(T, CancellationToken) -> Fut,
    Fut: Future<Output = Result<R, E>>,
{
    if signal.is_cancelled() {
        return Err(cancelled());
    }
    let wave = signal.child_token();
    let outcomes = join_all(items.into_iter().map(|item| {
        let running = run(item, wave.clone());
        let wave = &wave;
        async move {
            let outcome = running.await;
            if outcome.is_err() {
                wave.cancel();
            }
            outcome
        }
    }))
    .await;
    if signal.is_cancelled() {
        return Err(cancelled());
    }
    let mut results = Vec::with_capacity(outcomes.len());
    let mut stopped = None;
    for outcome in outcomes {
        match outcome {
            Ok(result) => results.push(result),
            Err(error) if is_cancelled(&error) => stopped = stopped.or(Some(error)),
            Err(error) => return Err(error),
        }
    }
    stopped.map_or(Ok(results), Err)
}

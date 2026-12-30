//! The per-run execution scope that policy reads (`main/services/bot-runtime/bot-execution.ts`).
//!
//! Wave H2B owns the full execution engine; this module exposes the scope carrier and the
//! admission wrapper the policy and tools read, so H2B can wire its port to it directly.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;

use crate::error::BotResult;
use crate::harness_host::SessionSlot;

tokio::task_local! {
    static EXECUTION_SCOPE: Option<BotExecutionScope>;
    static CONNECTOR_TASK_SCOPE: Option<BotConnectorTaskScope>;
}

/// Active connector boundary carried on a Bot execution task scope.
#[derive(Debug, Clone, PartialEq)]
pub struct BotConnectorTaskScope {
    /// Connector inventory server id, when scoped.
    pub server_id: Option<String>,
    /// Connector execution restriction JSON, when scoped.
    pub restriction: Option<Value>,
}

/// The minimal execution claim slice the tool policy reads.
#[derive(Debug, Clone, PartialEq)]
pub struct BotExecutionClaimScope {
    /// Claim id.
    pub id: String,
    /// Owning Bot id.
    pub bot_id: String,
    /// Request id.
    pub request_id: String,
    /// Connector server id, when scoped.
    pub connector_server_id: Option<String>,
    /// Connector execution restriction JSON, when scoped.
    pub connector_restriction: Option<Value>,
}

/// `BotExecutionScope`.
#[derive(Debug, Clone, PartialEq)]
pub struct BotExecutionScope {
    /// Owning Bot id.
    pub bot_id: String,
    /// The routine whose own conversation the run is in. None in the Bot's.
    pub routine_id: Option<String>,
    /// The claim.
    pub claim: BotExecutionClaimScope,
    /// Task id.
    pub task_id: String,
    /// Request ids.
    pub request_ids: Vec<String>,
    /// Optional scope id.
    pub scope_id: Option<String>,
}

impl BotExecutionScope {
    /// The conversation the run is in.
    pub fn slot(&self) -> SessionSlot {
        SessionSlot::of(self.bot_id.as_str(), self.routine_id.as_deref())
    }
}

/// The port admission uses (`BotExecutionPort` reduced to `resolve`).
pub trait BotExecutionPort: Send + Sync {
    /// Resolve the claimed runtime; the returned closure releases it.
    fn resolve(
        &self,
        bot_id: String,
        claim: BotExecutionClaimScope,
    ) -> Pin<Box<dyn Future<Output = BotResult<Box<dyn FnOnce() + Send + Sync>>> + Send>>;
}

/// `withBotExecutionAdmission`: run `operation` under a live execution scope.
pub async fn with_bot_execution_admission<T, F>(
    bot_id: &str,
    claim: BotExecutionClaimScope,
    port: &Arc<dyn BotExecutionPort>,
    operation: F,
) -> BotResult<T>
where
    F: Future<Output = BotResult<T>> + Send,
{
    let release = port.resolve(bot_id.to_owned(), claim.clone()).await?;
    let scope = BotExecutionScope {
        bot_id: bot_id.to_owned(),
        routine_id: None,
        claim: claim.clone(),
        task_id: "admission".to_owned(),
        request_ids: vec![claim.request_id.clone()],
        scope_id: None,
    };
    struct ReleaseGuard(Option<Box<dyn FnOnce() + Send + Sync>>);
    impl Drop for ReleaseGuard {
        fn drop(&mut self) {
            if let Some(release) = self.0.take() {
                release();
            }
        }
    }
    let _release = ReleaseGuard(Some(release));
    let connector = BotConnectorTaskScope {
        server_id: claim.connector_server_id.clone(),
        restriction: claim.connector_restriction.clone(),
    };
    CONNECTOR_TASK_SCOPE.scope(Some(connector), EXECUTION_SCOPE.scope(Some(scope), operation)).await
}

/// Run a non-Result future under a scope.
pub async fn with_bot_execution_scope<T, F>(scope: BotExecutionScope, future: F) -> T
where
    F: Future<Output = T> + Send,
{
    EXECUTION_SCOPE.scope(Some(scope), future).await
}

/// `withoutBotExecutionScope`: run `future` detached from any active Bot execution scope.
pub async fn without_bot_execution_scope<T, F>(future: F) -> T
where
    F: Future<Output = T> + Send,
{
    EXECUTION_SCOPE.scope(None, future).await
}

/// `botExecutionScope(botId?)`: the active scope, or `None` outside one.
pub fn bot_execution_scope(bot_id: Option<&str>) -> Option<BotExecutionScope> {
    EXECUTION_SCOPE
        .try_with(|opt| opt.as_ref().filter(|scope| bot_id.is_none_or(|id| scope.bot_id == id)).cloned())
        .ok()
        .flatten()
}

/// The conversation of `bot_id` whose run this is, or its own outside a run.
pub fn bot_execution_slot(bot_id: &str) -> SessionSlot {
    bot_execution_scope(Some(bot_id)).map_or_else(|| SessionSlot::main(bot_id), |scope| scope.slot())
}

/// Run `future` inside a connector task scope (`withBotConnectorTaskScope`).
pub async fn with_bot_connector_task_scope<T, F>(restriction: Option<Value>, server_id: Option<String>, future: F) -> T
where
    F: Future<Output = T> + Send,
{
    let scope = if restriction.is_none() && server_id.is_none() {
        None
    } else {
        Some(BotConnectorTaskScope { server_id, restriction })
    };
    CONNECTOR_TASK_SCOPE.scope(scope, future).await
}

/// Drop any ambient connector task scope while running `future`.
pub async fn without_bot_connector_task_scope<T, F>(future: F) -> T
where
    F: Future<Output = T> + Send,
{
    CONNECTOR_TASK_SCOPE.scope(None, future).await
}

/// Active connector inventory server id (`botConnectorInventoryServer`).
pub fn bot_connector_inventory_server() -> Option<String> {
    CONNECTOR_TASK_SCOPE.try_with(|opt| opt.as_ref().and_then(|s| s.server_id.clone())).ok().flatten()
}

/// Active connector execution restriction (`botConnectorExecutionRestriction`).
pub fn bot_connector_execution_restriction() -> Option<Value> {
    CONNECTOR_TASK_SCOPE.try_with(|opt| opt.as_ref().and_then(|s| s.restriction.clone())).ok().flatten()
}

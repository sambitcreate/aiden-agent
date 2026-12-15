//! The admission, deadline and lifetime shared by the two explicit Settings actions on the existing
//! Composio service: the watch-schema inspection and the Calendar read check.

use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use aiden_composio::service_tool::{COMPOSIO_SERVICE_SERVER_ID, is_composio_service_server};
use aiden_mcp::exposure::mcp_server_offers_tools;
use aiden_mcp::server::McpServer;

use crate::foreground_composio_settings_client::{ForegroundClientAction, ForegroundComposioSettingsClientPort};
use crate::runtime_scope::{
    CheckFn, ForegroundLifetime, run_check, run_foreground_scope, run_inventory_scope, spawn_scoped,
};
use crate::util::{AbortSignal, BoxFuture};

/// Reads the saved Composio server.
pub type ConfiguredServer = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<McpServer>, String>> + Send + Sync>;

/// Runs an action on a disposable client for the saved server.
pub type WithSettingsClient = Arc<
    dyn Fn(McpServer, AbortSignal, ForegroundClientAction) -> BoxFuture<'static, Result<Box<dyn Any + Send>, String>>
        + Send
        + Sync,
>;

/// The existing service allowance: enabled, on-model and with no tool hidden.
pub(crate) fn service_allowed(server: &McpServer) -> bool {
    is_composio_service_server(server)
        && server.enabled
        && mcp_server_offers_tools(Some(server.exposure))
        && server.hidden_tools.is_empty()
}

pub(crate) struct SettingsSession {
    pub raw: Arc<dyn ForegroundComposioSettingsClientPort>,
    pub signal: AbortSignal,
    /// The action, its document and its connection are all still current.
    pub current: CheckFn,
}

pub(crate) enum SettingsActionFailure {
    Cancelled,
    TimedOut,
    Failed,
}

pub(crate) struct SettingsAction {
    pub configured: ConfiguredServer,
    pub with_client: WithSettingsClient,
    pub lifetime: ForegroundLifetime,
    pub timeout_ms: u64,
}

impl SettingsAction {
    /// Runs `operation` on one disposable client, within the deadline and the caller's lifetime.
    /// Work still waiting on something uncooperative then keeps only an aborted signal, which every
    /// later step checks first.
    pub(crate) async fn run<T: Send + 'static>(
        self,
        operation: impl FnOnce(SettingsSession) -> BoxFuture<'static, Result<T, String>> + Send + 'static,
    ) -> Result<T, SettingsActionFailure> {
        let Self { configured, with_client, lifetime, timeout_ms } = self;
        let owner = lifetime.signal.clone();
        let finished = AbortSignal::new();
        let deadline = AbortSignal::timeout(Duration::from_millis(timeout_ms));
        let signal = AbortSignal::any(&[finished.clone(), deadline.clone(), owner.clone()]);
        let current = admission(configured.clone(), lifetime, signal.clone());
        let scope = ForegroundLifetime::new(signal.clone(), current.clone());
        let held = signal.clone();
        let work = run_inventory_scope(COMPOSIO_SERVICE_SERVER_ID, async move {
            run_check(&current).await?;
            let server = configured().await?.ok_or_else(unavailable)?;
            run_check(&current).await?;
            let session_signal = held.clone();
            let action: ForegroundClientAction = Box::new(move |raw| {
                let connected: CheckFn = {
                    let raw = raw.clone();
                    Arc::new(move || {
                        let (raw, current) = (raw.clone(), current.clone());
                        Box::pin(async move {
                            run_check(&current).await?;
                            raw.assert_current().await?;
                            run_check(&current).await
                        })
                    })
                };
                let done = operation(SettingsSession { raw, signal: session_signal, current: connected });
                Box::pin(async move { done.await.map(|value| Box::new(value) as Box<dyn Any + Send>) })
            });
            let value = with_client(server, held, action).await?;
            value.downcast::<T>().map(|value| *value).map_err(|_| "Unexpected action result.".to_owned())
        });
        let work = spawn_scoped(run_foreground_scope(scope, work));
        let result = tokio::select! {
            biased;
            reason = signal.cancelled() => Err(reason),
            done = work => match done {
                Ok(result) => result,
                Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
                Err(error) => Err(error.to_string()),
            },
        };
        let result = result.map_err(|_| {
            if owner.is_aborted() {
                SettingsActionFailure::Cancelled
            } else if deadline.is_aborted() {
                SettingsActionFailure::TimedOut
            } else {
                SettingsActionFailure::Failed
            }
        });
        finished.abort("This action has finished.");
        result
    }
}

fn unavailable() -> String {
    "The existing Composio service allowance is unavailable.".to_owned()
}

fn admission(configured: ConfiguredServer, lifetime: ForegroundLifetime, signal: AbortSignal) -> CheckFn {
    Arc::new(move || {
        let (configured, lifetime, signal) = (configured.clone(), lifetime.clone(), signal.clone());
        Box::pin(async move {
            signal.check()?;
            run_check(&lifetime.assert_current).await?;
            signal.check()?;
            let server = configured().await?;
            signal.check()?;
            if !server.is_some_and(|server| server.id == COMPOSIO_SERVICE_SERVER_ID && service_allowed(&server)) {
                return Err(unavailable());
            }
            run_check(&lifetime.assert_current).await?;
            signal.check()
        })
    })
}

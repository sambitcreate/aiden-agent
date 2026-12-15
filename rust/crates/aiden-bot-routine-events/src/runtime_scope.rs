//! Async-local scopes shared by connector watches and source inspection
//! (`main/services/bot-connector-inventory-scope.ts`).
//!
//! Each TypeScript `AsyncLocalStorage` is one field of an immutable task-local value. A scope is
//! only ever entered around a future, so it follows that future across threads, never reaches
//! another task polled on the same thread, and ends when the future does. Work handed to another
//! task keeps its caller's scope through [`spawn_scoped`].

use std::future::Future;
use std::sync::Arc;

use aiden_bots::mcp_inventory::with_bot_connector_inventory_scope;
use aiden_schedule::trigger::ConnectorWatchCondition;

use crate::connector_types::BotConnectorWatchBinding;
use crate::util::{AbortSignal, BoxFuture};

/// A host check that may be sync or return a future.
pub type CheckFn = Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Lift a synchronous check into a [`CheckFn`].
pub fn check_sync<F>(function: F) -> CheckFn
where
    F: Fn() -> Result<(), String> + Send + Sync + 'static,
{
    Arc::new(move || Box::pin(std::future::ready(function())))
}

/// A check that always succeeds.
pub fn check_ok() -> CheckFn {
    check_sync(|| Ok(()))
}

/// Run a [`CheckFn`].
pub async fn run_check(check: &CheckFn) -> Result<(), String> {
    check().await
}

/// `BotConnectorExecutionRestriction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotConnectorExecutionRestriction {
    pub routine_id: String,
    pub revision: i64,
    pub binding: BotConnectorWatchBinding,
    pub condition: Option<ConnectorWatchCondition>,
}

/// `BotConnectorForegroundLifetime`.
#[derive(Clone)]
pub struct ForegroundLifetime {
    pub signal: AbortSignal,
    pub assert_current: CheckFn,
}

impl std::fmt::Debug for ForegroundLifetime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForegroundLifetime").field("aborted", &self.signal.is_aborted()).finish()
    }
}

impl ForegroundLifetime {
    pub fn new(signal: AbortSignal, assert_current: CheckFn) -> Self {
        Self { signal, assert_current }
    }

    pub async fn check(&self) -> Result<(), String> {
        self.signal.check()?;
        run_check(&self.assert_current).await?;
        self.signal.check()
    }
}

/// `MetadataRenewal`.
#[derive(Clone)]
pub struct MetadataRenewal {
    pub server_id: String,
    pub signal: AbortSignal,
    pub assert_current: CheckFn,
}

impl MetadataRenewal {
    pub fn new(server_id: impl Into<String>, signal: AbortSignal, assert_current: CheckFn) -> Self {
        Self { server_id: server_id.into(), signal, assert_current }
    }
}

/// What the running task is limited to.
#[derive(Clone, Default)]
struct Scope {
    inventory: Option<String>,
    cached_only: bool,
    metadata: Option<MetadataRenewal>,
    foreground: Option<ForegroundLifetime>,
    restriction: Option<Arc<BotConnectorExecutionRestriction>>,
    model_effect: Option<CheckFn>,
}

tokio::task_local! {
    static SCOPE: Scope;
}

fn read<T>(view: impl FnOnce(&Scope) -> T) -> Option<T> {
    SCOPE.try_with(view).ok()
}

fn current() -> Scope {
    read(Clone::clone).unwrap_or_default()
}

/// Spawns `future` in the caller's scope, as an `AsyncLocalStorage` context follows started work.
pub fn spawn_scoped<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(SCOPE.scope(current(), future))
}

/// Runs blocking `work` off the async threads, in the caller's scope. It finishes even when the
/// caller stops waiting; `work` may wait for async checks on the given runtime.
///
/// `aiden-bots` is synchronous and keeps its own copy of the selected connector, so its inventory
/// calls belong in here: they then see the connector this task is limited to.
pub async fn run_blocking_scoped<T, F>(work: F) -> Result<T, String>
where
    F: FnOnce(&tokio::runtime::Handle) -> T + Send + 'static,
    T: Send + 'static,
{
    let scope = current();
    let runtime = tokio::runtime::Handle::current();
    let selected = scope.inventory.clone().filter(|id| !id.is_empty());
    let scoped = move || {
        SCOPE.sync_scope(scope, || match selected {
            Some(id) => with_bot_connector_inventory_scope(&id, || Ok(work(&runtime))),
            None => Ok(work(&runtime)),
        })
    };
    tokio::task::spawn_blocking(scoped).await.map_err(|error| error.to_string())?
}

/// `botConnectorInventoryServer`.
pub fn bot_connector_inventory_server() -> Option<String> {
    read(|scope| scope.inventory.clone()).flatten()
}

impl Scope {
    /// `withBotConnectorInventoryScope`: rejects switching to a different connector.
    fn inventory(mut self, server_id: &str) -> Result<Self, String> {
        if self.inventory.as_deref().is_some_and(|parent| !parent.is_empty() && parent != server_id) {
            return Err("Watch work cannot switch its selected connector.".to_owned());
        }
        self.inventory = Some(server_id.to_owned());
        Ok(self)
    }

    /// `withBotConnectorExecutionRestriction`.
    fn restriction(mut self, input: BotConnectorExecutionRestriction) -> Result<Self, String> {
        if input.routine_id.is_empty() || input.revision < 0 || input.binding.server_id.is_empty() {
            return Err("This watch has no valid accepted connector binding.".to_owned());
        }
        if input.binding.is_calendar() {
            match &input.condition {
                Some(ConnectorWatchCondition::Calendar { look_ahead_minutes, .. })
                    if (15..=1440).contains(look_ahead_minutes) => {}
                _ => return Err("This Calendar watch has no accepted window condition.".to_owned()),
            }
            self.cached_only = true;
        }
        if self.restriction.as_deref().is_some_and(|parent| *parent != input) {
            return Err("Watch execution cannot switch its accepted account or resource.".to_owned());
        }
        let scope = self.inventory(&input.binding.server_id)?;
        Ok(Self { restriction: Some(Arc::new(input)), ..scope })
    }
}

/// `withBotConnectorInventoryScope`.
pub async fn run_inventory_scope<T, E, F>(server_id: &str, future: F) -> Result<T, E>
where
    E: From<String>,
    F: Future<Output = Result<T, E>>,
{
    SCOPE.scope(current().inventory(server_id)?, future).await
}

/// `botConnectorInventoryCacheOnly`.
pub fn bot_connector_inventory_cache_only() -> bool {
    read(|scope| scope.cached_only).unwrap_or(false)
}

/// `withBotConnectorCachedInventoryScope`.
pub async fn run_cached_scope<T, E, F>(server_id: &str, future: F) -> Result<T, E>
where
    E: From<String>,
    F: Future<Output = Result<T, E>>,
{
    let scope = Scope { cached_only: true, ..current().inventory(server_id)? };
    SCOPE.scope(scope, future).await
}

/// `withBotConnectorMetadataRenewal`: only the accepted source reader enters this, and cache-only
/// is off inside it.
pub async fn run_metadata_renewal<T, E, F>(input: MetadataRenewal, future: F) -> Result<T, E>
where
    E: From<String>,
    F: Future<Output = Result<T, E>>,
{
    let scope = current().inventory(&input.server_id)?;
    SCOPE.scope(Scope { metadata: Some(input), cached_only: false, ..scope }, future).await
}

/// `assertBotConnectorMetadataRenewalCurrent`.
pub async fn assert_bot_connector_metadata_renewal_current() -> Result<(), String> {
    let Some(value) = read(|scope| scope.metadata.clone()).flatten() else { return Ok(()) };
    value.signal.check()?;
    if bot_connector_inventory_server().as_deref() != Some(value.server_id.as_str()) {
        return Err("Connector metadata renewal changed source.".to_owned());
    }
    run_check(&value.assert_current).await?;
    value.signal.check()
}

/// `botConnectorForegroundLifetime`.
pub fn bot_connector_foreground_lifetime() -> Option<ForegroundLifetime> {
    read(|scope| scope.foreground.clone()).flatten()
}

/// `withBotConnectorForegroundLifetime`.
pub async fn run_foreground_scope<T, F>(lifetime: ForegroundLifetime, future: F) -> T
where
    F: Future<Output = T>,
{
    SCOPE.scope(Scope { foreground: Some(lifetime), ..current() }, future).await
}

/// `botConnectorExecutionRestriction`: a defensive private copy.
pub fn bot_connector_execution_restriction() -> Option<BotConnectorExecutionRestriction> {
    read(|scope| scope.restriction.as_deref().cloned()).flatten()
}

/// `withBotConnectorExecutionRestriction`: freezes the accepted account and resource, in addition
/// to the connector. Calendar work stays on cached tools.
pub async fn run_restricted_scope<T, E, F>(input: BotConnectorExecutionRestriction, future: F) -> Result<T, E>
where
    E: From<String>,
    F: Future<Output = Result<T, E>>,
{
    SCOPE.scope(current().restriction(input)?, future).await
}

/// `withBotConnectorTaskScope`: entered only at the host's durable task boundary. A queued task may
/// be drained by a callback another input created, so the caller's connector scope is left first.
pub async fn run_task_scope<T, E, F>(
    restriction: Option<BotConnectorExecutionRestriction>,
    server_id: Option<&str>,
    future: F,
) -> Result<T, E>
where
    E: From<String>,
    F: Future<Output = Result<T, E>>,
{
    let outside = Scope { inventory: None, restriction: None, cached_only: false, ..current() };
    let scope = match (restriction, server_id.filter(|id| !id.is_empty())) {
        (Some(restriction), _) => outside.restriction(restriction)?,
        (None, Some(server_id)) => outside.inventory(server_id)?,
        (None, None) => outside,
    };
    SCOPE.scope(scope, future).await
}

/// `withBotConnectorModelEffect`.
pub async fn run_with_model_effect<T, F>(check: CheckFn, future: F) -> T
where
    F: Future<Output = T>,
{
    SCOPE.scope(Scope { model_effect: Some(check), ..current() }, future).await
}

/// `assertBotConnectorModelEffectCurrent`.
pub async fn assert_bot_connector_model_effect_current() -> Result<(), String> {
    match read(|scope| scope.model_effect.clone()).flatten() {
        Some(check) => run_check(&check).await,
        None => Ok(()),
    }
}

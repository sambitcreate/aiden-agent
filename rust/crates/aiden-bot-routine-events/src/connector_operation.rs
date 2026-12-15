//! The shape the Calendar host, the Mail host and the source inspection share: one bounded operation
//! on an existing client, its connector scopes, and the one source lease it holds
//! (`operation` in `main/services/bot-routine-events/composio-calendar-host.ts` and
//! `imcp-mail-host.ts`).

use std::any::Any;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::Value;
use async_trait::async_trait;

use crate::connector_source_admission::BotConnectorSourceAdmission;
use crate::connector_types::{BotConnectorWatchError, Refusals};
use crate::mcp_inventory::McpToolInventoryLimits;
use crate::runtime_scope::{
    CheckFn, ForegroundLifetime, run_cached_scope, run_foreground_scope, run_inventory_scope, spawn_scoped,
};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture};

pub type HostResult<T> = Result<T, BotConnectorWatchError>;

/// `BotConnectorMcpClientPort`: one approved live client.
#[async_trait]
pub trait BotConnectorMcpClientPort: Send + Sync {
    /// Synchronous client, configuration and inventory fence. No I/O.
    fn assert_current(&self) -> Result<(), String> {
        Ok(())
    }

    /// Host-only attestation bound to this live client, never to diagnostics.
    fn attest_connection_fingerprint(&self, _fingerprint: &str) {}

    fn connection_fingerprint(&self) -> Option<String> {
        None
    }

    async fn list(&self, limits: Option<McpToolInventoryLimits>) -> Result<Vec<BotMcpRemoteTool>, String>;

    async fn call(&self, name: &str, args: Value) -> Result<Value, String>;
}

/// A type-erased result, so the host ports stay object-safe.
pub type ClientOutput = Box<dyn Any + Send>;

/// Work on one live client.
pub type ClientAction =
    Box<dyn FnOnce(Arc<dyn BotConnectorMcpClientPort>) -> BoxFuture<'static, HostResult<ClientOutput>> + Send>;

pub(crate) fn client_output<T: 'static>(output: ClientOutput) -> HostResult<T> {
    output
        .downcast::<T>()
        .map(|value| *value)
        .map_err(|_| BotConnectorWatchError::unavailable("The connector returned an unexpected result."))
}

/// A host check that keeps its error's code.
pub(crate) type HostCheck = Arc<dyn Fn() -> BoxFuture<'static, HostResult<()>> + Send + Sync>;

/// A synchronous fence over a lease and a live client.
pub(crate) type CurrentGuard = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// The check as the connector scopes and ports take it.
pub(crate) fn plain_check(check: &HostCheck, refusals: &Refusals) -> CheckFn {
    let (check, refusals) = (check.clone(), refusals.clone());
    Arc::new(move || {
        let (checked, refusals) = (check(), refusals.clone());
        Box::pin(async move { checked.await.map_err(|error| refusals.text(error)) })
    })
}

/// `active`: the Bot isn't paused and the foreground request, if any, still stands.
pub(crate) fn bot_active(
    signal: AbortSignal,
    is_paused: impl Fn() -> BoxFuture<'static, HostResult<bool>> + Send + Sync + 'static,
    foreground: Option<CheckFn>,
) -> HostCheck {
    Arc::new(move || {
        let (signal, paused, foreground) = (signal.clone(), is_paused(), foreground.clone());
        Box::pin(async move {
            signal.check()?;
            if paused.await? {
                return Err(BotConnectorWatchError::unavailable("This Bot is paused."));
            }
            if let Some(foreground) = foreground {
                foreground().await?;
            }
            signal.check()?;
            Ok(())
        })
    })
}

/// One admitted source while an operation uses it.
#[derive(Clone)]
pub(crate) struct AdmittedSource {
    /// The operation and the lease.
    pub signal: AbortSignal,
    pub held: BotConnectorSourceAdmission,
    pub active: HostCheck,
    /// The saved server and its own admission are read again.
    pub recheck: HostCheck,
    pub refusals: Refusals,
}

impl AdmittedSource {
    /// `current`: everything this operation was admitted with still holds.
    pub(crate) async fn current(&self) -> HostResult<()> {
        self.signal.check()?;
        (self.active)().await?;
        (self.recheck)().await?;
        self.held.revalidate_before_effect().await?;
        (self.active)().await?;
        self.signal.check()?;
        Ok(())
    }

    /// [`Self::current`] for a port that reports text only.
    pub(crate) async fn assert_current(&self) -> Result<(), String> {
        self.current().await.map_err(|error| self.refusals.text(error))
    }

    /// A refusal for a port that reports text only.
    pub(crate) fn refuse<T>(&self, message: &str) -> Result<T, String> {
        Err(self.refusals.text(BotConnectorWatchError::unavailable(message)))
    }

    pub(crate) fn current_check(&self) -> HostCheck {
        let source = self.clone();
        Arc::new(move || {
            let source = source.clone();
            Box::pin(async move { source.current().await })
        })
    }

    /// The synchronous fence a caller keeps until it publishes.
    pub(crate) fn guard(&self, raw: Arc<dyn BotConnectorMcpClientPort>) -> CurrentGuard {
        let (signal, held) = (self.signal.clone(), self.held.clone());
        Arc::new(move || {
            signal.check()?;
            held.assert_current()?;
            raw.assert_current()
        })
    }
}

/// The lease an operation admitted itself, released exactly once: when the operation ends, when it
/// is cancelled, or as soon as a late admission arrives.
#[derive(Clone, Default)]
pub(crate) struct OwnedLease(Arc<Mutex<LeaseState>>);

#[derive(Default)]
enum LeaseState {
    #[default]
    Awaited,
    Held(BotConnectorSourceAdmission),
    Closed,
}

impl OwnedLease {
    pub(crate) fn hold(&self, admission: &BotConnectorSourceAdmission) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, LeaseState::Closed) {
            drop(state);
            admission.release();
        } else {
            *state = LeaseState::Held(admission.clone());
        }
    }

    /// Releases the lease and refuses a later one.
    pub(crate) fn close(&self) {
        let held = std::mem::replace(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner), LeaseState::Closed);
        if let LeaseState::Held(admission) = held {
            admission.release();
        }
    }

    /// Leaves the lease to whoever holds the admission now.
    pub(crate) fn keep(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = LeaseState::Closed;
    }
}

/// Runs `work` to its end on its own task, in the caller's scope, and answers as soon as `signal`
/// aborts. Work that ignores the abort stops at its next check and never keeps the lease.
pub(crate) async fn race_operation<T: Send + 'static>(
    signal: &AbortSignal,
    lease: &OwnedLease,
    work: impl Future<Output = HostResult<T>> + Send + 'static,
) -> HostResult<T> {
    let held = lease.clone();
    let task = spawn_scoped(async move {
        let _release = Defer::new(move || held.close());
        work.await
    });
    let closing = lease.clone();
    let _release = Defer::new(move || closing.close());
    tokio::select! {
        biased;
        reason = signal.cancelled() => Err(reason.into()),
        done = task => match done {
            Ok(result) => result,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(error) => Err(error.to_string().into()),
        },
    }
}

/// `operation`: discovery runs in the foreground lifetime, everything else on cached tools only, and
/// both stay on the one selected connector.
pub(crate) async fn run_connector_operation<T: Send + 'static>(
    server_id: &str,
    signal: &AbortSignal,
    foreground: Option<HostCheck>,
    lease: &OwnedLease,
    refusals: &Refusals,
    work: impl Future<Output = HostResult<T>> + Send + 'static,
) -> HostResult<T> {
    let server_id = server_id.to_owned();
    let done = match foreground {
        Some(active) => {
            let lifetime = ForegroundLifetime::new(signal.clone(), plain_check(&active, refusals));
            let scoped = async move { run_inventory_scope(&server_id, work).await };
            race_operation(signal, lease, run_foreground_scope(lifetime, scoped)).await
        }
        None => race_operation(signal, lease, async move { run_cached_scope(&server_id, work).await }).await,
    };
    done.map_err(|error| refusals.restore(error))
}

/// Validates a held source and leaves the latest synchronous fence in the slot.
pub(crate) type ValidateSource =
    Arc<dyn Fn(BotConnectorSourceAdmission, GuardSlot) -> BoxFuture<'static, HostResult<()>> + Send + Sync>;

/// The fence the last validation captured.
pub(crate) type GuardSlot = Arc<Mutex<Option<CurrentGuard>>>;

/// `authorize`: the validated source lease, still held for the caller's own atomic publication.
pub(crate) async fn authorize_source(
    admit: BoxFuture<'static, HostResult<BotConnectorSourceAdmission>>,
    validate: ValidateSource,
) -> HostResult<BotConnectorSourceAdmission> {
    let held = admit.await?;
    let lease = OwnedLease::default();
    lease.hold(&held);
    let closing = lease.clone();
    let _release = Defer::new(move || closing.close());
    let slot = GuardSlot::default();
    let validate_held = {
        let (held, slot) = (held.clone(), slot.clone());
        move || {
            let (held, validated) = (held.clone(), validate(held.clone(), slot.clone()));
            async move {
                validated.await?;
                held.signal.check()?;
                HostResult::Ok(())
            }
        }
    };
    validate_held().await?;
    lease.keep();
    let (current, refusals) = (held.clone(), held.refusals.clone());
    let authorized = held
        .with_assert_current(move || {
            current.assert_current()?;
            let guard = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            guard.map_or(Ok(()), |guard| guard())
        })
        .with_revalidate(move || {
            let validated = validate_held();
            let refusals = refusals.clone();
            Box::pin(async move { validated.await.map_err(|error| refusals.text(error)) })
        });
    Ok(authorized)
}

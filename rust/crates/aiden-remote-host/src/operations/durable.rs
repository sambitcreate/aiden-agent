//! `aiden-remote-durable-operation.ts`: an idempotent action whose admission and outcome are both
//! written to disk before the caller is answered.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use aiden_json::{Value, to_string};
use aiden_remote_proto::ErrorCode;

use super::contract::{ActionError, IdempotencyLedger, LedgerError, OperationScope, Ownership, Recorded};
use crate::error::{HostError, HostResult, ServiceError};
use crate::util::BoxFut;

/// Persists a ledger snapshot.
pub type PersistLedger = Arc<dyn Fn(Value) -> BoxFut<'static, HostResult<()>> + Send + Sync>;

/// `AidenDurableOperationOwner`.
#[derive(Clone)]
pub struct DurableOwner {
    /// Ledger.
    pub ledger: IdempotencyLedger,
    /// Snapshot writer; `None` runs the plain ledger.
    pub persist: Option<PersistLedger>,
    /// Message when the admission could not be written.
    pub not_prepared_message: String,
    /// Message when the outcome could not be written.
    pub outcome_unrecorded_message: String,
}

impl DurableOwner {
    /// A durable owner over a ledger.
    pub fn new(
        ledger: IdempotencyLedger,
        persist: Option<PersistLedger>,
        not_prepared: &str,
        unrecorded: &str,
    ) -> Self {
        Self {
            ledger,
            persist,
            not_prepared_message: not_prepared.to_owned(),
            outcome_unrecorded_message: unrecorded.to_owned(),
        }
    }
}

fn operation_key(scope: &OperationScope) -> String {
    to_string(&Value::Array(vec![
        scope.device_id.as_str().into(),
        scope.route.as_str().into(),
        scope.resource_id.as_str().into(),
        scope.key.as_str().into(),
    ]))
}

async fn wait(
    mut receiver: tokio::sync::watch::Receiver<Option<Result<Value, LedgerError>>>,
) -> Result<Value, LedgerError> {
    loop {
        if let Some(outcome) = receiver.borrow().clone() {
            return outcome;
        }
        if receiver.changed().await.is_err() {
            return Err(LedgerError::Contract(super::contract::ContractCode::IdempotencyInFlight));
        }
    }
}

/// `executeAidenDurableOperation(owner, scope, input, action)`.
pub async fn execute_durable<F>(
    owner: &DurableOwner,
    scope: &OperationScope,
    input: &Value,
    action: F,
) -> Result<Value, LedgerError>
where
    F: Future<Output = Result<Value, ActionError>>,
{
    let Some(persist) = owner.persist.clone() else {
        return owner.ledger.execute(scope, input, action).await;
    };
    // Without the saved entries nobody can tell whether this request already ran.
    if owner.ledger.ready.as_ref().is_some_and(|ready| !ready(&owner.ledger)) {
        return Err(not_prepared(owner));
    }
    let key = operation_key(scope);
    let unfinished =
        || owner.ledger.unfinished.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key).cloned();
    let begun = match owner.ledger.begin_recorded(scope, input) {
        Ok(begun) => begun,
        Err(error) => {
            if let (LedgerError::Replayed(_), Some(receiver)) = (&error, unfinished()) {
                return wait(receiver).await;
            }
            return Err(error);
        }
    };
    let ownership = match begun {
        // A settled phase can still belong to an owner whose outcome write is pending: a replay
        // learns what the owner learns, never a value whose write may then fail.
        Recorded::Done(outcome) => {
            return match unfinished() {
                Some(receiver) => wait(receiver).await,
                None => outcome,
            };
        }
        Recorded::Wait(receiver) => {
            return wait(unfinished().unwrap_or(receiver)).await;
        }
        Recorded::Admitted(ownership) => ownership,
    };
    let receiver = ownership.receiver();
    owner
        .ledger
        .unfinished
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key.clone(), receiver.clone());
    // TS `settleDurably` always runs to completion; a dropped Rust future must not leave the key
    // stuck in flight, so the guard settles whatever stage the drop interrupted.
    let guard = SettleGuard {
        owner,
        key,
        receiver,
        ownership,
        stage: AtomicU8::new(Stage::Admitting as u8),
        armed: AtomicBool::new(true),
    };
    let ownership = &guard.ownership;
    let unrecorded = || {
        LedgerError::Action(HostError::Service(ServiceError::new(
            ErrorCode::IdempotencyInFlight,
            owner.outcome_unrecorded_message.clone(),
            409,
        )))
    };
    let outcome = async {
        let admission = owner.ledger.snapshot().map_err(LedgerError::Contract)?;
        if persist(admission).await.is_err() {
            ownership.forget();
            ownership.recorded();
            return Err(not_prepared(owner));
        }
        guard.stage.store(Stage::Running as u8, Ordering::SeqCst);
        let result = ownership.run(action).await;
        guard.stage.store(Stage::Recording as u8, Ordering::SeqCst);
        let written = match owner.ledger.snapshot() {
            Ok(snapshot) => persist(snapshot).await.is_ok(),
            Err(_) => false,
        };
        if !written {
            ownership.unrecorded();
            return Err(unrecorded());
        }
        ownership.recorded();
        match result {
            Ok(value) => Ok(value),
            Err(_) if ownership.outcome_unknown() => Err(unrecorded()),
            Err(error) => Err(error),
        }
    }
    .await;
    guard.finish(outcome.clone());
    outcome
}

fn not_prepared(owner: &DurableOwner) -> LedgerError {
    LedgerError::Action(HostError::Service(ServiceError::new(
        ErrorCode::InternalError,
        owner.not_prepared_message.clone(),
        500,
    )))
}

#[repr(u8)]
enum Stage {
    /// The admission write is pending; the action has not started.
    Admitting = 0,
    /// The action may have run partway.
    Running,
    /// The action settled in memory; its outcome write is pending.
    Recording,
}

/// Settles an admitted durable operation even when its future is dropped mid-await.
struct SettleGuard<'a> {
    owner: &'a DurableOwner,
    key: String,
    receiver: tokio::sync::watch::Receiver<Option<Result<Value, LedgerError>>>,
    ownership: Ownership,
    /// A [`Stage`] discriminant; atomic so the guard stays `Sync` across awaits.
    stage: AtomicU8,
    armed: AtomicBool,
}

impl SettleGuard<'_> {
    fn finish(&self, outcome: Result<Value, LedgerError>) {
        self.armed.store(false, Ordering::SeqCst);
        self.ownership.publish(outcome);
        let mut unfinished = self.owner.ledger.unfinished.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if unfinished.get(&self.key).is_some_and(|current| current.same_channel(&self.receiver)) {
            unfinished.remove(&self.key);
        }
    }
}

impl Drop for SettleGuard<'_> {
    fn drop(&mut self) {
        if !self.armed.load(Ordering::SeqCst) {
            return;
        }
        let admitting = self.stage.load(Ordering::SeqCst) == Stage::Admitting as u8;
        let outcome = if admitting {
            // Nothing ran, so the key is freed like a refused admission write.
            self.ownership.forget();
            self.ownership.recorded();
            Err(not_prepared(self.owner))
        } else {
            // The effect may have happened and its outcome is not on disk: replay as unknown.
            self.ownership.lose();
            self.ownership.unrecorded();
            Err(LedgerError::Contract(super::contract::ContractCode::IdempotencyInFlight))
        };
        self.finish(outcome);
    }
}

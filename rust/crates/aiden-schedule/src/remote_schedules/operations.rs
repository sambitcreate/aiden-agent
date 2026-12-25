//! Where the Remote schedule service records its creates, pauses, resumes and runs, so a phone's
//! retry gets the first answer instead of a second task or run.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Mutex;

use super::RemoteScheduleError;

/// `{ deviceId, route, resourceId, key }`.
#[derive(Debug, Clone, Copy)]
pub struct RemoteScheduleScope<'a> {
    pub device_id: &'a str,
    pub route: &'a str,
    pub resource_id: &'a str,
    /// The phone's `Idempotency-Key`.
    pub key: &'a str,
}

/// Why a recorded schedule request did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteScheduleActionError {
    /// It ran and failed: the key is spent.
    Failed(RemoteScheduleError),
    /// Nothing ran: the same key may be sent again.
    NotExecuted(RemoteScheduleError),
}

impl RemoteScheduleActionError {
    fn into_error(self) -> RemoteScheduleError {
        match self {
            Self::Failed(error) | Self::NotExecuted(error) => error,
        }
    }
}

/// One request's work.
pub type RemoteScheduleAction<'a> = Pin<Box<dyn Future<Output = Result<Value, RemoteScheduleActionError>> + Send + 'a>>;

/// The host's record of handled phone requests.
#[async_trait]
pub trait RemoteScheduleOperations: Send + Sync {
    /// Runs `action` once for `scope`, or answers what it answered before.
    async fn execute(
        &self,
        scope: RemoteScheduleScope<'_>,
        input: Value,
        action: RemoteScheduleAction<'_>,
    ) -> Result<Value, RemoteScheduleError>;
}

/// Answers kept for this process only: a service whose host gave it no record.
#[derive(Default)]
pub(crate) struct UnsavedOperations {
    answers: Mutex<HashMap<[String; 4], (Value, Value)>>,
}

#[async_trait]
impl RemoteScheduleOperations for UnsavedOperations {
    async fn execute(
        &self,
        scope: RemoteScheduleScope<'_>,
        input: Value,
        action: RemoteScheduleAction<'_>,
    ) -> Result<Value, RemoteScheduleError> {
        let key = [scope.device_id, scope.route, scope.resource_id, scope.key].map(str::to_owned);
        // Held while the action runs, so a retry sent meanwhile waits for its answer.
        let mut answers = self.answers.lock().await;
        if let Some((asked, answer)) = answers.get(&key) {
            if *asked != input {
                return Err(RemoteScheduleError::new(
                    "idempotency_conflict",
                    "This scheduled-task request reused an idempotency key for a different operation.",
                    409,
                ));
            }
            return Ok(answer.clone());
        }
        let answer = action.await.map_err(RemoteScheduleActionError::into_error)?;
        answers.insert(key, (input, answer.clone()));
        Ok(answer)
    }
}

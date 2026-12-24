//! The Remote `/scheduled-tasks*` and `/server/keep-awake` port over TS
//! `AidenRemoteScheduleService` (`aiden_schedule::remote_schedules`): the router's
//! [`SchedulesPort`] with TS's response shapes (`{ tasks }`, `{ runs }`, `{ notifications, now }`,
//! `{ dates }`, `{ scripts }`, `{ servers }`, `{ revision, ...settings }`) and its mapped errors.

use aiden_json::{Object, Value as JsonValue};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::operations::{
    ActionError, ContractCode, DurableOwner, LedgerError, OperationLedger, OperationScope, execute_durable,
};
use aiden_remote_host::ports::{ActionOutcome, SchedulesPort, unavailable};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_schedule::remote_schedules::operations::{
    RemoteScheduleAction, RemoteScheduleActionError, RemoteScheduleOperations, RemoteScheduleScope,
};
use aiden_schedule::remote_schedules::{
    AidenRemoteScheduleQueryOptions, AidenRemoteScheduleService, RemoteScheduleError,
};
use serde_json::Value;

/// Parse optional `?includeTriggers=1|true|0|false` query parameter (`scheduledTriggersQuery`).
pub(crate) fn scheduled_triggers_query(query: &str) -> HostResult<bool> {
    let raw = crate::http::single_raw_query_value(query, "includeTriggers", "The scheduled-task query is invalid.")?;
    match raw.as_deref() {
        None | Some("0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some(_) => Err(HostError::service(ErrorCode::InvalidRequest, "The scheduled-task query is invalid.", 400)),
    }
}

/// Match `POST /scheduled-tasks/{taskId}/test-check` (not in rev-75 OpenAPI table).
pub(crate) fn match_test_check_task_id<'a>(method: &str, path: &'a str) -> Option<&'a str> {
    if method != "POST" {
        return None;
    }
    let rest = path.strip_prefix("/scheduled-tasks/")?;
    let id = rest.strip_suffix("/test-check")?;
    let ok = (1..=160).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    ok.then_some(id)
}

/// The router's `SchedulesPort` over [`AidenRemoteScheduleService`], with TS's response shapes.
pub struct ScheduleServicePort {
    service: AidenRemoteScheduleService,
}

impl ScheduleServicePort {
    /// The port over `service`.
    pub fn new(service: AidenRemoteScheduleService) -> Self {
        Self { service }
    }
}

/// The schedule service's requests in the host's saved ledger, shared with chats, Bots, workspaces
/// and Git (`idempotency`, `persistIdempotency`).
pub struct SavedScheduleOperations {
    owner: DurableOwner,
}

impl SavedScheduleOperations {
    /// Requests recorded in `operations`.
    pub fn new(operations: &OperationLedger) -> Self {
        Self {
            owner: operations.owner(
                "Aiden could not durably prepare this scheduled-task request.",
                "The scheduled-task change may have completed, but Aiden could not record its outcome.",
            ),
        }
    }
}

#[async_trait::async_trait]
impl RemoteScheduleOperations for SavedScheduleOperations {
    async fn execute(
        &self,
        scope: RemoteScheduleScope<'_>,
        input: Value,
        action: RemoteScheduleAction<'_>,
    ) -> Result<Value, RemoteScheduleError> {
        let scope = OperationScope::new(scope.device_id, scope.route, scope.resource_id, scope.key);
        let input = wire(&input).map_err(|error| schedule_error(LedgerError::Action(error)))?;
        let recorded = async move {
            match action.await {
                Ok(answer) => wire(&answer).map_err(ActionError::Failed),
                Err(RemoteScheduleActionError::Failed(error)) => Err(ActionError::Failed(host_error(error))),
                Err(RemoteScheduleActionError::NotExecuted(error)) => Err(ActionError::NotExecuted(host_error(error))),
            }
        };
        let answer = execute_durable(&self.owner, &scope, &input, recorded).await.map_err(schedule_error)?;
        Ok(to_serde(&answer))
    }
}

/// `mapError` of the schedule service for what the ledger refuses.
fn schedule_error(error: LedgerError) -> RemoteScheduleError {
    let code = match error {
        LedgerError::Action(error) => {
            let error = error.as_service_error();
            return RemoteScheduleError {
                code: error.code.as_str(),
                message: error.message,
                status: error.status,
                retryable: error.retryable,
            };
        }
        LedgerError::Contract(code) | LedgerError::Replayed(code) => code,
    };
    let (message, status, retryable) = match code {
        ContractCode::IdempotencyConflict => {
            ("This scheduled-task request reused an idempotency key for a different operation.", 409, false)
        }
        ContractCode::IdempotencyInFlight => ("This scheduled-task request is still being reconciled.", 409, true),
        ContractCode::IdempotencyCapacity => {
            ("Aiden is handling too many scheduled-task requests. Try again shortly.", 429, true)
        }
        ContractCode::RevisionConflict => ("This scheduled task changed. Refresh it before trying again.", 409, false),
        ContractCode::CapabilityDenied => {
            ("Schedule access changed. Refresh the connection before trying again.", 403, false)
        }
        ContractCode::InternalError => ("Aiden could not safely complete this scheduled-task request.", 500, false),
    };
    RemoteScheduleError { code: code.as_str(), message: message.to_owned(), status, retryable }
}

/// `AidenRemoteServiceError` from the schedule service's mapped error.
fn host_error(error: RemoteScheduleError) -> HostError {
    let code =
        ErrorCode::ALL.iter().copied().find(|code| code.as_str() == error.code).unwrap_or(ErrorCode::InternalError);
    let mut service = ServiceError::new(code, error.message, error.status);
    service.retryable = error.retryable;
    HostError::Service(service)
}

/// A serde value on the router's JSON.
fn wire(value: &impl serde::Serialize) -> HostResult<JsonValue> {
    let text = serde_json::to_string(value).map_err(|error| HostError::msg(error.to_string()))?;
    aiden_json::parse(&text).map_err(|error| HostError::msg(error.to_string()))
}

fn to_serde(value: &JsonValue) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(Value::Null)
}

/// `{ revision, ...remoteScheduledSettings(value) }`.
fn settings_body(revision: String, view: &impl serde::Serialize) -> HostResult<JsonValue> {
    let mut body = Object::new();
    body.insert("revision", revision.as_str().into());
    if let JsonValue::Object(fields) = wire(view)? {
        for (key, value) in fields.iter() {
            body.insert(key.as_str(), value.clone());
        }
    }
    Ok(JsonValue::Object(body))
}

fn keyed(key: &str, value: JsonValue) -> JsonValue {
    let mut body = Object::new();
    body.insert(key, value);
    JsonValue::Object(body)
}

impl SchedulesPort for ScheduleServicePort {
    fn list(&self, _device_id: &str) -> HostResult<JsonValue> {
        Err(unavailable())
    }

    fn scripts(&self, _device_id: &str, _workspace_id: Option<&str>) -> HostResult<JsonValue> {
        Err(unavailable())
    }

    fn mcp_servers(&self) -> HostResult<JsonValue> {
        Err(unavailable())
    }

    fn runs(&self, _task_id: &str) -> HostResult<JsonValue> {
        Err(unavailable())
    }

    fn list_async<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move { Ok(keyed("tasks", wire(&self.service.list(device_id).await.map_err(host_error)?)?)) })
    }

    fn scripts_async<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            let scripts = self.service.scripts(device_id, workspace_id).await.map_err(host_error)?;
            Ok(keyed("scripts", wire(&scripts)?))
        })
    }

    fn mcp_servers_async(&self) -> BoxFut<'_, HostResult<JsonValue>> {
        Box::pin(async move { Ok(keyed("servers", wire(&self.service.mcp_servers().await.map_err(host_error)?)?)) })
    }

    fn runs_async<'a>(&'a self, task_id: &'a str) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move { Ok(keyed("runs", wire(&self.service.runs(task_id).await.map_err(host_error)?)?)) })
    }

    fn notifications_async<'a>(&'a self, since: &'a str) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            let since = since.parse::<i64>().ok();
            let (items, now) = self.service.notifications(since).await.map_err(host_error)?;
            let mut body = Object::new();
            body.insert("notifications", wire(&items)?);
            body.insert("now", JsonValue::from(now as f64));
            Ok(JsonValue::Object(body))
        })
    }

    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a JsonValue,
    ) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move { wire(&self.service.create(device_id, key, &to_serde(body)).await.map_err(host_error)?) })
    }

    fn action<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        action: &'a str,
        revision: &'a str,
        key: &'a str,
        _body: Option<&'a JsonValue>,
    ) -> BoxFut<'a, HostResult<ActionOutcome>> {
        Box::pin(async move {
            let body = match action {
                "run" => wire(&self.service.run(device_id, task_id, revision, key).await.map_err(host_error)?)?,
                "pause" => wire(&self.service.pause(device_id, task_id, revision, key).await.map_err(host_error)?)?,
                "resume" => wire(&self.service.resume(device_id, task_id, revision, key).await.map_err(host_error)?)?,
                _ => return Err(unavailable()),
            };
            Ok(ActionOutcome::Body(body))
        })
    }

    fn preview(&self, body: &JsonValue) -> HostResult<JsonValue> {
        Ok(keyed("dates", wire(&self.service.preview(&to_serde(body)).map_err(host_error)?)?))
    }

    fn get<'a>(&'a self, device_id: &'a str, task_id: &'a str) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move { wire(&self.service.get(device_id, task_id).await.map_err(host_error)?) })
    }

    fn update<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        revision: &'a str,
        body: &'a JsonValue,
    ) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            wire(&self.service.update(device_id, task_id, revision, &to_serde(body)).await.map_err(host_error)?)
        })
    }

    fn remove<'a>(&'a self, task_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<()>> {
        Box::pin(async move { self.service.remove(task_id, revision).await.map_err(host_error) })
    }

    fn settings(&self) -> BoxFut<'_, HostResult<JsonValue>> {
        Box::pin(async move {
            let (revision, view) = self.service.settings().await.map_err(host_error)?;
            settings_body(revision, &view)
        })
    }

    fn update_settings<'a>(&'a self, revision: &'a str, body: &'a JsonValue) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            let (revision, view) = self.service.update_settings(revision, &to_serde(body)).await.map_err(host_error)?;
            settings_body(revision, &view)
        })
    }

    fn supports_keep_awake(&self) -> bool {
        self.service.supports_keep_awake()
    }

    fn keep_awake(&self) -> BoxFut<'_, HostResult<JsonValue>> {
        Box::pin(async move { wire(&self.service.keep_awake().await.map_err(host_error)?) })
    }

    fn update_keep_awake<'a>(&'a self, revision: &'a str, body: &'a JsonValue) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(
            async move { wire(&self.service.update_keep_awake(revision, &to_serde(body)).await.map_err(host_error)?) },
        )
    }

    fn list_with_options<'a>(
        &'a self,
        device_id: &'a str,
        include_triggers: bool,
    ) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            let opts = AidenRemoteScheduleQueryOptions { include_triggers };
            Ok(keyed("tasks", wire(&self.service.list_with_options(device_id, opts).await.map_err(host_error)?)?))
        })
    }

    fn get_with_options<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        include_triggers: bool,
    ) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            let opts = AidenRemoteScheduleQueryOptions { include_triggers };
            wire(&self.service.get_with_options(device_id, task_id, opts).await.map_err(host_error)?)
        })
    }

    fn runs_with_options<'a>(&'a self, task_id: &'a str, include_triggers: bool) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move {
            let opts = AidenRemoteScheduleQueryOptions { include_triggers };
            Ok(keyed("runs", wire(&self.service.runs_with_options(task_id, opts).await.map_err(host_error)?)?))
        })
    }

    fn remove_with_options<'a>(
        &'a self,
        task_id: &'a str,
        revision: &'a str,
        include_triggers: bool,
    ) -> BoxFut<'a, HostResult<()>> {
        Box::pin(async move {
            let opts = AidenRemoteScheduleQueryOptions { include_triggers };
            self.service.remove_with_options(task_id, revision, opts).await.map_err(host_error)
        })
    }

    fn action_with_options<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        action: &'a str,
        revision: &'a str,
        key: &'a str,
        include_triggers: bool,
    ) -> BoxFut<'a, HostResult<ActionOutcome>> {
        Box::pin(async move {
            let opts = AidenRemoteScheduleQueryOptions { include_triggers };
            let body = match action {
                "run" => wire(
                    &self
                        .service
                        .run_with_options(device_id, task_id, revision, key, opts)
                        .await
                        .map_err(host_error)?,
                )?,
                "pause" => wire(
                    &self
                        .service
                        .pause_with_options(device_id, task_id, revision, key, opts)
                        .await
                        .map_err(host_error)?,
                )?,
                "resume" => wire(
                    &self
                        .service
                        .resume_with_options(device_id, task_id, revision, key, opts)
                        .await
                        .map_err(host_error)?,
                )?,
                _ => return Err(unavailable()),
            };
            Ok(ActionOutcome::Body(body))
        })
    }

    fn test_check<'a>(&'a self, device_id: &'a str, task_id: &'a str) -> BoxFut<'a, HostResult<JsonValue>> {
        Box::pin(async move { wire(&self.service.test_check(device_id, task_id).await.map_err(host_error)?) })
    }
}

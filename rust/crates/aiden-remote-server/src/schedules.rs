//! The Remote `/scheduled-tasks*` and `/server/keep-awake` port over TS
//! `AidenRemoteScheduleService` (`aiden_schedule::remote_schedules`): the router's
//! [`SchedulesPort`] with TS's response shapes (`{ tasks }`, `{ runs }`, `{ notifications, now }`,
//! `{ dates }`, `{ scripts }`, `{ servers }`, `{ revision, ...settings }`) and its mapped errors.

use aiden_json::{Object, Value as JsonValue};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::ports::{ActionOutcome, SchedulesPort, unavailable};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_schedule::remote_schedules::{AidenRemoteScheduleService, RemoteScheduleError};
use serde_json::Value;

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
}

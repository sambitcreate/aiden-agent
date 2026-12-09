//! A chat's background jobs (`GET /chats/{chatId}/jobs`, contract revision 49) and the
//! revision-63 `chat-settled` stop reason. Ported from `parseAidenRemoteBackgroundJobs`,
//! `parseBackgroundJobsFixture` and `parseBackgroundJobsChatSettledFixture` in
//! `main/services/aiden-remote-protocol.ts`.

use aiden_json::{Object, Value};

use crate::contract::parse_error_envelope;
use crate::dto::ErrorEnvelope;
use crate::error::{ProtoError, fail};
use crate::text::bounded_js_text;
use crate::time::parse_rfc3339;

/// `AIDEN_REMOTE_BACKGROUND_JOB_STATES`.
pub const BACKGROUND_JOB_STATES: [&str; 4] = ["running", "exited", "failed", "stopped"];
/// `AIDEN_REMOTE_BACKGROUND_JOB_END_REASONS`.
pub const BACKGROUND_JOB_END_REASONS: [&str; 7] =
    ["agent", "person", "output-limit", "chat-deleted", "access-changed", "app-quit", "chat-settled"];
/// `AIDEN_REMOTE_MAX_BACKGROUND_JOBS`.
pub const MAX_BACKGROUND_JOBS: usize = 40;
/// `AIDEN_REMOTE_MAX_BACKGROUND_JOB_LABEL`.
pub const MAX_BACKGROUND_JOB_LABEL: usize = 200;
/// `AIDEN_REMOTE_MAX_BACKGROUND_JOB_PORTS`.
pub const MAX_BACKGROUND_JOB_PORTS: usize = 5;

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = record.keys().find(|key| !allowed.contains(&key.as_str())) {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    Ok(())
}

fn job_time(record: &Object, key: &str) -> Result<String, ProtoError> {
    let text = bounded_js_text(record.get(key), &format!("Background job {key}"), 80, false)?.to_owned();
    parse_rfc3339(&text, &format!("Background job {key}"))
        .map_err(|_| ProtoError::new(format!("Background job {key} must be a time.")))?;
    Ok(text)
}

/// One of a chat's background jobs as a phone sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundJob {
    /// `job_` and eight hex digits.
    pub id: String,
    /// The agent's short label, else the command.
    pub label: String,
    /// `running`, `exited`, `failed` or `stopped`.
    pub state: String,
    /// When it started.
    pub started_at: String,
    /// When it ended.
    pub ended_at: Option<String>,
    /// How a job that ended by itself exited.
    pub exit_code: Option<i64>,
    /// Why a stopped job was stopped.
    pub end_reason: Option<String>,
    /// A `run_command` call left it running.
    pub from_command: bool,
    /// TCP ports it listens on while it runs.
    pub ports: Vec<i64>,
}

impl BackgroundJob {
    /// The wire object, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("id", self.id.as_str().into());
        out.insert("label", self.label.as_str().into());
        out.insert("state", self.state.as_str().into());
        out.insert("startedAt", self.started_at.as_str().into());
        if let Some(ended_at) = &self.ended_at {
            out.insert("endedAt", ended_at.as_str().into());
        }
        if let Some(exit_code) = self.exit_code {
            out.insert("exitCode", exit_code.into());
        }
        if let Some(reason) = &self.end_reason {
            out.insert("endReason", reason.as_str().into());
        }
        if self.from_command {
            out.insert("fromCommand", true.into());
        }
        out.insert("ports", Value::Array(self.ports.iter().map(|port| (*port).into()).collect()));
        Value::Object(out)
    }
}

/// `AidenRemoteBackgroundJobs`: a short, newest-first list.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundJobs {
    /// The jobs.
    pub jobs: Vec<BackgroundJob>,
}

impl BackgroundJobs {
    /// The wire object, in TS key order.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("jobs", Value::Array(self.jobs.iter().map(BackgroundJob::to_value).collect()));
        Value::Object(out)
    }
}

/// `parseAidenRemoteBackgroundJobs`.
pub fn parse_background_jobs(value: &Value) -> Result<BackgroundJobs, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Background jobs must be an object.");
    };
    exact_keys(record, &["jobs"], "Background jobs")?;
    let Some(items) = record.get("jobs").and_then(Value::as_array).filter(|items| items.len() <= MAX_BACKGROUND_JOBS)
    else {
        return fail("Background jobs must be a short list.");
    };
    let mut ids = std::collections::HashSet::new();
    let mut jobs = Vec::with_capacity(items.len());
    for item in items {
        let Some(record) = item.as_object() else {
            return fail("A background job must be an object.");
        };
        exact_keys(
            record,
            &["id", "label", "state", "startedAt", "endedAt", "exitCode", "endReason", "fromCommand", "ports"],
            "Background job",
        )?;
        let id = bounded_js_text(record.get("id"), "Background job id", 128, false)?;
        let job_id_ok = id.strip_prefix("job_").is_some_and(|digits| {
            digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        });
        if !job_id_ok || !ids.insert(id.to_owned()) {
            return fail("A background job id is invalid or repeated.");
        }
        let label = bounded_js_text(record.get("label"), "Background job label", MAX_BACKGROUND_JOB_LABEL, false)?;
        let state = match record.get("state").and_then(Value::as_str) {
            Some(state) if BACKGROUND_JOB_STATES.contains(&state) => state.to_owned(),
            _ => return fail("Background job state is invalid."),
        };
        let running = state == "running";
        if running == record.contains_key("endedAt") {
            return fail("Only an ended background job has endedAt.");
        }
        let exit_code = match record.get("exitCode") {
            None => None,
            Some(value) => {
                let exit = value
                    .as_f64()
                    .filter(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= crate::MAX_SAFE_INTEGER as f64);
                let Some(exit) = exit.filter(|_| state != "running" && state != "stopped") else {
                    return fail("Only a job that exited by itself carries its exit code.");
                };
                Some(exit as i64)
            }
        };
        if record.contains_key("endReason") != (state == "stopped") {
            return fail("Only a stopped background job has an end reason.");
        }
        if record.get("fromCommand").is_some_and(|value| value.as_bool() != Some(true)) {
            return fail("fromCommand is true when present.");
        }
        let from_command = record.get("fromCommand").and_then(Value::as_bool) == Some(true);
        if from_command && state == "failed" {
            return fail("A job a command left running has no exit code to fail on.");
        }
        let Some(ports) = record.get("ports").and_then(Value::as_array) else {
            return fail("Background job ports must be a few TCP ports, only while it runs.");
        };
        let valid_ports = ports
            .iter()
            .all(|port| port.as_f64().is_some_and(|port| port.fract() == 0.0 && (1.0..=65_535.0).contains(&port)));
        if ports.len() > MAX_BACKGROUND_JOB_PORTS || !valid_ports || (!running && !ports.is_empty()) {
            return fail("Background job ports must be a few TCP ports, only while it runs.");
        }
        let end_reason = match record.get("endReason") {
            None => None,
            Some(value) => match value.as_str() {
                Some(reason) if BACKGROUND_JOB_END_REASONS.contains(&reason) => Some(reason.to_owned()),
                _ => return fail("Background job end reason is invalid."),
            },
        };
        jobs.push(BackgroundJob {
            id: id.to_owned(),
            label: label.to_owned(),
            state,
            started_at: job_time(record, "startedAt")?,
            ended_at: match record.get("endedAt") {
                Some(_) => Some(job_time(record, "endedAt")?),
                None => None,
            },
            exit_code,
            end_reason,
            from_command,
            ports: ports.iter().filter_map(|port| port.as_f64().map(|port| port as i64)).collect(),
        });
    }
    Ok(BackgroundJobs { jobs })
}

/// `AidenRemoteBackgroundJobsFixture` (contract revision 49).
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundJobsFixture {
    /// The chat's jobs.
    pub list: BackgroundJobs,
    /// The job the stop fixture stops.
    pub stop_job_id: String,
    /// The list after the stop.
    pub stop_response: BackgroundJobs,
    /// An unknown job.
    pub not_found: ErrorEnvelope,
}

/// `parseBackgroundJobsFixture`.
pub fn parse_background_jobs_fixture(value: &Value) -> Result<BackgroundJobsFixture, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Background jobs fixture must be an object.");
    };
    exact_keys(record, &["list", "stop", "notFound"], "Background jobs fixture")?;
    let Some(stop) = record.get("stop").and_then(Value::as_object) else {
        return fail("Background job stop fixture must be an object.");
    };
    exact_keys(stop, &["jobId", "request", "response"], "Background job stop fixture")?;
    let job_id = bounded_js_text(stop.get("jobId"), "Background job stop jobId", 128, false)?.to_owned();
    if stop.get("request").and_then(Value::as_object).is_none_or(|request| !request.is_empty()) {
        return fail("Stop takes an empty object.");
    }
    let list = parse_background_jobs(record.get("list").unwrap_or(&Value::Null))?;
    let stop_response = parse_background_jobs(stop.get("response").unwrap_or(&Value::Null))?;
    let not_found = parse_error_envelope(record.get("notFound"), "Background job not found")?;
    if !list.jobs.iter().any(|job| job.id == job_id && job.state == "running") {
        return fail("The stop fixture stops a running job from the list.");
    }
    if stop_response.jobs.iter().find(|job| job.id == job_id).is_none_or(|job| job.state != "stopped") {
        return fail("After a stop the job is stopped.");
    }
    if not_found.error.code != crate::tokens::ErrorCode::NotFound {
        return fail("An unknown job is not_found.");
    }
    Ok(BackgroundJobsFixture { list, stop_job_id: job_id, stop_response, not_found })
}

/// `parseBackgroundJobsChatSettledFixture` (contract revision 63): a list with a job stopped
/// after the chat went quiet.
pub fn parse_background_jobs_chat_settled_fixture(value: &Value) -> Result<BackgroundJobs, ProtoError> {
    let Some(record) = value.as_object() else {
        return fail("Chat-settled background jobs fixture must be an object.");
    };
    exact_keys(record, &["list"], "Chat-settled background jobs fixture")?;
    let list = parse_background_jobs(record.get("list").unwrap_or(&Value::Null))?;
    if !list.jobs.iter().any(|job| job.end_reason.as_deref() == Some("chat-settled")) {
        return fail("Chat-settled background jobs fixture must include a job stopped after the chat went quiet.");
    }
    Ok(list)
}

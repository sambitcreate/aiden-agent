//! Explicit Settings Calendar read check and its private diagnostic file
//! (`main/services/bot-routine-events/composio-settings-calendar-check.ts`).

use std::sync::{Arc, LazyLock};

use aiden_json::Object;

use crate::composio_calendar_read_check::{
    CheckOptions, ComposioCalendarReadCheckPort, ComposioCalendarReadCheckPublicResult,
    ComposioCalendarReadCheckResult, check_composio_calendar_read, public_composio_calendar_read_check_result,
};
use crate::composio_inspection_file::{PrivateRecord, RecordRules, StorageDiagnosticError, proof_json, record_text};
use crate::composio_settings_action::{ConfiguredServer, SettingsAction, WithSettingsClient};
use crate::runtime_scope::{CheckFn, ForegroundLifetime, run_check};
use crate::util::{BoxFuture, KeyedSerial};

/// `COMPOSIO_CALENDAR_READ_CHECK_FILE`.
pub const COMPOSIO_CALENDAR_READ_CHECK_FILE: &str = "composio-calendar-read-check.json";

const UNFINISHED: &str = "The Calendar read check could not finish. Review the existing connection and try again.";

static SERIAL: LazyLock<KeyedSerial> = LazyLock::new(KeyedSerial::new);

const CALENDAR_RECORD: RecordRules = RecordRules {
    canonical: false,
    folder_unavailable: "Calendar check storage is unavailable.",
    folder_changed: "Calendar check storage changed.",
    target_unsafe: "Calendar check storage is unavailable.",
    target_too_large: "Calendar check storage is unavailable.",
    saved_invalid: "Calendar check storage is unavailable.",
    saved_at: saved_check_at,
};

fn public_view(
    checked_at: i64,
    status: impl Into<String>,
    code: impl Into<String>,
) -> ComposioCalendarReadCheckPublicResult {
    public_composio_calendar_read_check_result(&ComposioCalendarReadCheckPublicResult {
        available: false,
        checked_at,
        status: status.into(),
        code: code.into(),
        message: String::new(),
    })
}

fn saved_check_at(record: &Object) -> Option<i64> {
    if record.get("version")?.as_i64()? != 1 {
        return None;
    }
    let checked_at = record.get("checkedAt")?.as_i64()?;
    let (status, code) = (record.get("status")?.as_str()?, record.get("code")?.as_str()?);
    let view = public_view(checked_at, status, code);
    (view.checked_at == checked_at && view.status == status && view.code == code).then_some(checked_at)
}

/// `saveComposioCalendarReadCheck`: bounded private diagnostics only. No account identities or
/// runtime authority.
pub async fn save_composio_calendar_read_check(
    profile_dir: &str,
    result: &ComposioCalendarReadCheckResult,
    current: &CheckFn,
) -> Result<(), StorageDiagnosticError> {
    let directory = tokio::fs::canonicalize(profile_dir).await?;
    let view = public_view(result.checked_at, result.status.clone(), result.code.clone());
    let proof = proof_json(&result.private_proof)?;
    let key = directory.to_string_lossy().into_owned();
    let save = async {
        run_check(current).await.map_err(StorageDiagnosticError::message)?;
        let text =
            record_text(view.checked_at, &view.status, &view.code, Some(proof), "Calendar check storage is full.")?;
        let record = PrivateRecord {
            directory,
            name: COMPOSIO_CALENDAR_READ_CHECK_FILE,
            text,
            checked_at: result.checked_at,
            rules: &CALENDAR_RECORD,
        };
        record.publish(current.clone()).await
    };
    SERIAL.run(&key, save).await
}

/// Ports for [`ComposioSettingsCalendarReadCheck`].
pub struct SettingsCalendarReadCheckPorts {
    pub configured: ConfiguredServer,
    pub with_client: WithSettingsClient,
    pub publish:
        Arc<dyn Fn(ComposioCalendarReadCheckResult, CheckFn) -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub timeout_ms: Option<u64>,
}

/// Result of one explicit Settings Calendar check.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SettingsCalendarCheckOutput {
    pub message: String,
}

/// `createComposioSettingsCalendarReadCheck`: a separate explicit Settings action with metadata, an
/// invalid-account refusal and bounded reads.
pub struct ComposioSettingsCalendarReadCheck {
    ports: Arc<SettingsCalendarReadCheckPorts>,
}

pub fn create_composio_settings_calendar_read_check(
    ports: SettingsCalendarReadCheckPorts,
) -> ComposioSettingsCalendarReadCheck {
    ComposioSettingsCalendarReadCheck { ports: Arc::new(ports) }
}

impl ComposioSettingsCalendarReadCheck {
    pub async fn run(&self, lifetime: ForegroundLifetime) -> Result<SettingsCalendarCheckOutput, String> {
        let timeout_ms = self.ports.timeout_ms.unwrap_or(15_000);
        if !(1..=15_000).contains(&timeout_ms) {
            return Err("Invalid Calendar check deadline.".to_owned());
        }
        let action = SettingsAction {
            configured: self.ports.configured.clone(),
            with_client: self.ports.with_client.clone(),
            lifetime,
            timeout_ms,
        };
        let ports = self.ports.clone();
        let checked = action.run(move |session| {
            Box::pin(async move {
                let current = session.current;
                let (list, call, read) = (session.raw.clone(), session.raw.clone(), session.raw);
                let port = ComposioCalendarReadCheckPort {
                    list: Arc::new(move || {
                        let raw = list.clone();
                        Box::pin(async move { raw.list().await })
                    }),
                    call: Arc::new(move |tool, args| {
                        let raw = call.clone();
                        Box::pin(async move { raw.call(&tool, args).await })
                    }),
                    read_calendar: Some(Arc::new(move |request, session_id| {
                        let raw = read.clone();
                        Box::pin(async move { raw.read_calendar(&request, session_id.as_deref()).await })
                    })),
                };
                let options = CheckOptions {
                    signal: session.signal,
                    current: current.clone(),
                    now: ports.now.as_ref().map(|now| now()),
                    timeout_ms: Some(timeout_ms),
                };
                let result = check_composio_calendar_read(&port, options).await;
                run_check(&current).await?;
                let message = public_view(result.checked_at, "", result.code.clone()).message;
                (ports.publish)(result, current.clone()).await?;
                run_check(&current).await?;
                Ok(SettingsCalendarCheckOutput { message })
            })
        });
        Ok(checked.await.unwrap_or_else(|_| SettingsCalendarCheckOutput { message: UNFINISHED.to_owned() }))
    }
}

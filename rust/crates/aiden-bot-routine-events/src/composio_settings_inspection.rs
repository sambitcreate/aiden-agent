//! Explicit Settings watch-schema inspection and its private diagnostic file
//! (`main/services/bot-routine-events/composio-settings-inspection.ts`).

use std::sync::{Arc, LazyLock};

use aiden_core::Clock;
use aiden_json::Value;
use async_trait::async_trait;

use crate::composio_inspection_file::{
    PrivateRecord, RecordRules, StorageDiagnosticError, proof_json, record_text, saved_probe_at,
};
use crate::composio_settings_action::{ConfiguredServer, SettingsAction, SettingsActionFailure, WithSettingsClient};
use crate::connector_watch_composio_probe::{
    ComposioWatchProbeKind, ComposioWatchProbePage, ComposioWatchProbePort, ComposioWatchProbePublicResult,
    ComposioWatchProbeResult, ComposioWatchProbeTool, InspectComposioWatchOptions, inspect_composio_watch_schemas,
    public_composio_watch_probe_result,
};
use crate::foreground_composio_settings_client::ForegroundComposioSettingsClientPort;
use crate::runtime_scope::{CheckFn, ForegroundLifetime, run_check};
use crate::util::{AbortSignal, BoxFuture, KeyedSerial};

/// `COMPOSIO_SETTINGS_INSPECTION_FILE`.
pub const COMPOSIO_SETTINGS_INSPECTION_FILE: &str = "composio-watch-inspection.json";

static SERIAL: LazyLock<KeyedSerial> = LazyLock::new(KeyedSerial::new);

const SETTINGS_RECORD: RecordRules = RecordRules {
    canonical: false,
    folder_unavailable: "Inspection storage is unavailable.",
    folder_changed: "Inspection storage changed.",
    target_unsafe: "Inspection storage is unavailable.",
    target_too_large: "Inspection storage is unavailable.",
    saved_invalid: "Inspection storage is unavailable.",
    saved_at: saved_probe_at,
};

fn now_ms() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

/// `saveComposioSettingsInspection`: Settings-owned evidence never writes a Bot's definition, access
/// binding or session.
pub async fn save_composio_settings_inspection(
    profile_dir: &str,
    result: &ComposioWatchProbeResult,
    current: &CheckFn,
) -> Result<(), StorageDiagnosticError> {
    let directory = tokio::fs::canonicalize(profile_dir).await?;
    let proof = result.private_proof.as_ref().map(proof_json).transpose()?;
    let key = directory.to_string_lossy().into_owned();
    let save = async {
        run_check(current).await.map_err(StorageDiagnosticError::message)?;
        let text = record_text(result.checked_at, &result.status, &result.code, proof, "Inspection storage is full.")?;
        let record = PrivateRecord {
            directory,
            name: COMPOSIO_SETTINGS_INSPECTION_FILE,
            text,
            checked_at: result.checked_at,
            rules: &SETTINGS_RECORD,
        };
        record.publish(current.clone()).await
    };
    SERIAL.run(&key, save).await
}

/// Ports for [`ComposioSettingsInspection`].
pub struct SettingsInspectionPorts {
    pub configured: ConfiguredServer,
    pub with_client: WithSettingsClient,
    pub publish: Arc<dyn Fn(ComposioWatchProbeResult, CheckFn) -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub timeout_ms: Option<u64>,
}

/// `createComposioSettingsInspection`: an explicit Settings action uses the person's service
/// allowance, without editing Bot grants.
pub struct ComposioSettingsInspection {
    ports: Arc<SettingsInspectionPorts>,
}

pub fn create_composio_settings_inspection(ports: SettingsInspectionPorts) -> ComposioSettingsInspection {
    ComposioSettingsInspection { ports: Arc::new(ports) }
}

struct ProbePortAdapter {
    raw: Arc<dyn ForegroundComposioSettingsClientPort>,
    connected_current: CheckFn,
}

#[async_trait]
impl ComposioWatchProbePort for ProbePortAdapter {
    fn foreground(&self) -> bool {
        true
    }

    async fn assert_current(&self, _signal: &AbortSignal) -> Result<(), String> {
        (self.connected_current)().await
    }

    async fn list_tools(&self, cursor: Option<&str>, _signal: &AbortSignal) -> Result<ComposioWatchProbePage, String> {
        if cursor.is_some() {
            return Err("Incomplete tool metadata.".to_owned());
        }
        (self.connected_current)().await?;
        let tools = self.raw.list().await?;
        (self.connected_current)().await?;
        let tools = tools.iter().map(aiden_json::to_value).collect::<Result<Vec<Value>, _>>();
        Ok(ComposioWatchProbePage { tools: tools.map_err(|error| error.to_string())?, next_cursor: None })
    }

    async fn call(&self, tool: ComposioWatchProbeTool, args: &Value, _signal: &AbortSignal) -> Result<Value, String> {
        let name = tool.as_str();
        if name != "COMPOSIO_SEARCH_TOOLS" && name != "COMPOSIO_GET_TOOL_SCHEMAS" {
            return Err("Unsupported inspection operation.".to_owned());
        }
        (self.connected_current)().await?;
        self.raw.call(name, args.clone()).await
    }
}

impl ComposioSettingsInspection {
    pub async fn run(&self, lifetime: ForegroundLifetime) -> Result<ComposioWatchProbePublicResult, String> {
        let now = self.ports.now.clone().unwrap_or_else(|| Arc::new(now_ms));
        let checked_at = now();
        let timeout_ms = self.ports.timeout_ms.unwrap_or(15_000);
        if !(1..=15_000).contains(&timeout_ms) {
            return Err("Invalid inspection deadline.".to_owned());
        }
        let action = SettingsAction {
            configured: self.ports.configured.clone(),
            with_client: self.ports.with_client.clone(),
            lifetime,
            timeout_ms,
        };
        let ports = self.ports.clone();
        let inspected = action.run(move |session| {
            Box::pin(async move {
                let current = session.current;
                let adapter = ProbePortAdapter { raw: session.raw, connected_current: current.clone() };
                let options = InspectComposioWatchOptions {
                    kind: ComposioWatchProbeKind::Both,
                    signal: Some(session.signal),
                    timeout_ms: None,
                    now: Some(now),
                };
                let result = inspect_composio_watch_schemas(&adapter, options).await;
                run_check(&current).await?;
                let public = public_composio_watch_probe_result(&result);
                (ports.publish)(result, current.clone()).await?;
                run_check(&current).await?;
                Ok(public)
            })
        });
        Ok(inspected.await.unwrap_or_else(|failure| {
            let code = match failure {
                SettingsActionFailure::Cancelled => "cancelled",
                SettingsActionFailure::TimedOut => "timed_out",
                SettingsActionFailure::Failed => "inspection_failed",
            };
            public_composio_watch_probe_result(&ComposioWatchProbeResult {
                available: false,
                checked_at,
                status: "unavailable".to_owned(),
                code: code.to_owned(),
                private_proof: None,
            })
        }))
    }
}

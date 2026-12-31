//! port-of: main/services/bot-routine-events/composio-settings-calendar-check.test.ts

use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::composio_calendar_call_diagnostics::CalendarCallError;
use aiden_bot_routine_events::composio_calendar_read_check::ComposioCalendarReadCheckResult;
use aiden_bot_routine_events::composio_settings_calendar_check::{
    COMPOSIO_CALENDAR_READ_CHECK_FILE, ComposioSettingsCalendarReadCheck, SettingsCalendarReadCheckPorts,
    create_composio_settings_calendar_read_check, save_composio_calendar_read_check,
};
use aiden_bot_routine_events::connector_watch_composio::ComposioCalendarRead;
use aiden_bot_routine_events::foreground_composio_settings_client::ForegroundComposioSettingsClientPort;
use aiden_bot_routine_events::runtime_scope::{
    CheckFn, ForegroundLifetime, bot_connector_foreground_lifetime, bot_connector_inventory_server, check_ok,
    check_sync,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Value, json};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::server::McpServer;

use crate::support::{
    synthetic_calendar_executor, synthetic_calendar_metadata, synthetic_calendar_schemas, synthetic_calendar_search,
};

const NOW: i64 = 1_793_793_600_000; // 2026-11-04T12:00:00Z
const ACTUAL_ACCOUNT: &str = "ca_syntheticactive00001";

fn lifetime() -> ForegroundLifetime {
    ForegroundLifetime::new(AbortSignal::new(), check_ok())
}

struct FakeClientPort {
    reads: Arc<Mutex<usize>>,
    executor_failure: Arc<Mutex<Option<CalendarCallError>>>,
}

#[async_trait::async_trait]
impl ForegroundComposioSettingsClientPort for FakeClientPort {
    async fn assert_current(&self) -> Result<(), String> {
        Ok(())
    }
    async fn list(&self) -> Result<Vec<BotMcpRemoteTool>, String> {
        Ok(synthetic_calendar_metadata())
    }
    async fn call(&self, tool: &str, _args: Value) -> Result<Value, String> {
        if tool == "COMPOSIO_SEARCH_TOOLS" {
            Ok(synthetic_calendar_search(&[ACTUAL_ACCOUNT]))
        } else {
            Ok(synthetic_calendar_schemas())
        }
    }
    async fn read_calendar(
        &self,
        read: &ComposioCalendarRead,
        _session_id: Option<&str>,
    ) -> Result<Value, CalendarCallError> {
        *self.reads.lock().unwrap() += 1;
        if let Some(err) = self.executor_failure.lock().unwrap().clone() {
            return Err(err);
        }
        let account_id = match read {
            ComposioCalendarRead::ListCalendars { account_id, .. }
            | ComposioCalendarRead::ListEvents { account_id, .. }
            | ComposioCalendarRead::GetEvent { account_id, .. } => account_id.as_str(),
        };
        if account_id != ACTUAL_ACCOUNT {
            return Ok(synthetic_calendar_executor(read, Value::Null, Some("Connected account not found")));
        }
        let event = json!({
            "id": "private-event-id",
            "status": "confirmed",
            "summary": "Private meeting title",
            "start": { "dateTime": "2026-11-04T12:30:00Z" },
            "end": { "dateTime": "2026-11-04T12:45:00Z" }
        });
        let resp = match read {
            ComposioCalendarRead::ListCalendars { .. } => json!({
                "items": [{ "id": "explicit-calendar@example.test", "accessRole": "reader", "summary": "Private calendar label" }]
            }),
            ComposioCalendarRead::ListEvents { .. } => json!({ "items": [event] }),
            ComposioCalendarRead::GetEvent { .. } => event,
        };
        Ok(synthetic_calendar_executor(read, resp, None))
    }
}

struct SettingsFixture {
    _tmp: tempfile::TempDir,
    directory: String,
    server: Arc<Mutex<McpServer>>,
    check: ComposioSettingsCalendarReadCheck,
    clients: Arc<Mutex<usize>>,
    reads: Arc<Mutex<usize>>,
    published: Arc<Mutex<Option<ComposioCalendarReadCheckResult>>>,
    executor_failure: Arc<Mutex<Option<CalendarCallError>>>,
    before_publish: Arc<Mutex<Option<Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>>>>,
}

fn fixture() -> SettingsFixture {
    let tmp = tempfile::tempdir().unwrap();
    let directory = std::fs::canonicalize(tmp.path()).unwrap().to_string_lossy().into_owned();
    let server = Arc::new(Mutex::new(
        server_from_preset(&get_mcp_preset("composio").unwrap(), None, &McpPresetHost::current()).unwrap(),
    ));
    let clients = Arc::new(Mutex::new(0usize));
    let reads = Arc::new(Mutex::new(0usize));
    let published = Arc::new(Mutex::new(None));
    let executor_failure = Arc::new(Mutex::new(None));
    let before_publish: Arc<Mutex<Option<Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>>>> =
        Arc::new(Mutex::new(None));

    let srv = server.clone();
    let cl = clients.clone();
    let rd = reads.clone();
    let ef = executor_failure.clone();
    let dir = directory.clone();
    let pub_slot = published.clone();
    let bp = before_publish.clone();

    let check = create_composio_settings_calendar_read_check(SettingsCalendarReadCheckPorts {
        configured: Arc::new(move || {
            let srv = srv.clone();
            Box::pin(async move { Ok(Some(srv.lock().unwrap().clone())) })
        }),
        with_client: Arc::new(move |configured, _signal, action| {
            let cl = cl.clone();
            let rd = rd.clone();
            let ef = ef.clone();
            Box::pin(async move {
                *cl.lock().unwrap() += 1;
                assert_eq!(configured.id, "preset-composio");
                assert_eq!(bot_connector_inventory_server().as_deref(), Some(configured.id.as_str()));
                assert!(bot_connector_foreground_lifetime().is_some());
                let raw: Arc<dyn ForegroundComposioSettingsClientPort> =
                    Arc::new(FakeClientPort { reads: rd, executor_failure: ef });
                action(raw).await
            })
        }),
        publish: Arc::new(move |result, current: CheckFn| {
            let dir = dir.clone();
            let pub_slot = pub_slot.clone();
            let bp = bp.clone();
            Box::pin(async move {
                let hook = bp.lock().unwrap().clone();
                if let Some(hook) = hook {
                    hook().await?;
                }
                save_composio_calendar_read_check(&dir, &result, &current).await.map_err(|e| e.to_string())?;
                *pub_slot.lock().unwrap() = Some(result);
                Ok(())
            })
        }),
        now: Some(Arc::new(|| NOW)),
        timeout_ms: None,
    });

    SettingsFixture { _tmp: tmp, directory, server, check, clients, reads, published, executor_failure, before_publish }
}

/// ts: explicit Settings Calendar check preserves service settings and publishes only private structural proof
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_settings_calendar_check_preserves_service_settings_and_publishes_only_private_structural_proof() {
    let f = fixture();
    let before = f.server.lock().unwrap().clone();
    let result = f.check.run(lifetime()).await.unwrap();
    assert_eq!(f.published.lock().unwrap().as_ref().unwrap().status, "verified");
    assert_eq!(*f.clients.lock().unwrap(), 1);
    assert_eq!(*f.reads.lock().unwrap(), 4);
    assert_eq!(*f.server.lock().unwrap(), before);
    let result_val = aiden_json::to_value(&result).unwrap();
    let keys: Vec<String> = result_val.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, vec!["message".to_owned()]);
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_CALENDAR_READ_CHECK_FILE);
    let retained = std::fs::read_to_string(&file).unwrap();
    let result_json = serde_json::to_string(&result).unwrap();
    for secret in [
        ACTUAL_ACCOUNT,
        "explicit-calendar@example.test",
        "Private calendar label",
        "Private meeting title",
        "private-event-id",
        "secret-owner@example.test",
        "synthetic-private-session",
    ] {
        assert!(!retained.contains(secret));
        assert!(!result_json.contains(secret));
    }
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
}

/// ts: Settings privately persists closed RPC failure facts without error payloads or public diagnostics
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_privately_persists_closed_rpc_failure_facts_without_error_payloads_or_public_diagnostics() {
    let f = fixture();
    let marker = "private-rpc-message-account-credential-and-data";
    *f.executor_failure.lock().unwrap() =
        Some(CalendarCallError::mcp_with_data(-32033, format!("Account {marker} not found")));
    let result = f.check.run(lifetime()).await.unwrap();
    assert_eq!(*f.reads.lock().unwrap(), 1);
    assert!(!f.published.lock().unwrap().as_ref().unwrap().private_proof.invalid_account_rejected);
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_CALENDAR_READ_CHECK_FILE);
    let retained = std::fs::read_to_string(&file).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&retained).unwrap();
    let proof = &parsed["privateProof"];
    assert_eq!(proof["readFailure"]["stage"], serde_json::json!("send"));
    assert_eq!(
        proof["readFailure"]["error"],
        serde_json::json!({
            "category": "rpc",
            "rpcCode": "server_error",
            "rpcErrorDataPresent": true,
            "textCategory": "account_not_found"
        })
    );
    assert!(!retained.contains(marker));
    assert!(!retained.contains("-32033"));
    assert!(retained.len() < 32 * 1024);
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let result_val = aiden_json::to_value(&result).unwrap();
    let keys: Vec<String> = result_val.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, vec!["message".to_owned()]);
    assert!(!serde_json::to_string(&result).unwrap().contains("readFailure"));
}

/// ts: disabled and restricted Composio never constructs the Calendar read client
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_and_restricted_composio_never_constructs_the_calendar_read_client() {
    for mode in ["disabled", "off-model", "hidden", "legacy"] {
        let f = fixture();
        {
            let mut srv = f.server.lock().unwrap();
            match mode {
                "disabled" => srv.enabled = false,
                "off-model" => srv.exposure = McpExposure::Hidden,
                "hidden" => srv.hidden_tools = vec!["composio".to_owned()],
                "legacy" => srv.hidden_tools = vec!["COMPOSIO_SEARCH_TOOLS".to_owned()],
                _ => unreachable!(),
            }
        }
        let _ = f.check.run(lifetime()).await.unwrap();
        assert_eq!(*f.clients.lock().unwrap(), 0, "{mode}");
        assert_eq!(*f.reads.lock().unwrap(), 0, "{mode}");
        assert!(f.published.lock().unwrap().is_none(), "{mode}");
        assert_eq!(std::fs::read_dir(&f.directory).unwrap().count(), 0, "{mode}");
    }
}

/// ts: revocation after Calendar responses prevents proof publication
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revocation_after_calendar_responses_prevents_proof_publication() {
    let f = fixture();
    let srv = f.server.clone();
    *f.before_publish.lock().unwrap() = Some(Arc::new(move || {
        let srv = srv.clone();
        Box::pin(async move {
            srv.lock().unwrap().hidden_tools = vec!["composio".to_owned()];
            Ok(())
        })
    }));
    let _ = f.check.run(lifetime()).await.unwrap();
    assert!(f.published.lock().unwrap().is_none());
    assert_eq!(std::fs::read_dir(&f.directory).unwrap().count(), 0);
}

/// ts: Calendar proof publication rechecks owner after the final filesystem await and preserves prior evidence
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calendar_proof_publication_rechecks_owner_after_the_final_filesystem_await_and_preserves_prior_evidence() {
    let f = fixture();
    let _ = f.check.run(lifetime()).await.unwrap();
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_CALENDAR_READ_CHECK_FILE);
    let previous = std::fs::read_to_string(&file).unwrap();
    let mut updated = f.published.lock().unwrap().clone().unwrap();
    updated.checked_at += 1;

    // The owner ends during the final look at the folder, after that look's own check passed.
    let (owner, directory) = (AbortSignal::new(), f.directory.clone());
    let ended = owner.clone();
    let current = check_sync(move || {
        ended.check()?;
        let staged = std::fs::read_dir(&directory)
            .unwrap()
            .any(|entry| entry.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
        if staged {
            ended.abort("This operation was aborted");
        }
        Ok(())
    });
    assert!(save_composio_calendar_read_check(&f.directory, &updated, &current).await.is_err());
    assert!(owner.check().is_err(), "the owner ended while the record was staged");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), previous);
    let entries: Vec<String> = std::fs::read_dir(&f.directory)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec![COMPOSIO_CALENDAR_READ_CHECK_FILE.to_owned()]);
}

/// `ALLOWED_KEYS` in main/services/bot-routine-events/composio-diagnostic-storage.ts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_calendar_record_of_a_newer_version_is_left_as_it_is() {
    let f = fixture();
    let _ = f.check.run(lifetime()).await.unwrap();
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_CALENDAR_READ_CHECK_FILE);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mut later = f.published.lock().unwrap().clone().unwrap();
    later.checked_at += 1;
    for (key, value) in [("account", serde_json::json!("a")), ("privateProof", serde_json::json!([]))] {
        let mut newer = saved.clone();
        newer[key] = value;
        std::fs::write(&file, newer.to_string()).unwrap();
        assert!(save_composio_calendar_read_check(&f.directory, &later, &check_ok()).await.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer.to_string());
    }
}

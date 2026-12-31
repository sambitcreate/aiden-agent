//! port-of: main/services/bot-routine-events/composio-settings-inspection.test.ts

use std::any::Any;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::composio_calendar_call_diagnostics::{
    CalendarCallError, ComposioCalendarReadFailure, composio_calendar_read_failure,
};
use aiden_bot_routine_events::composio_settings_inspection::{
    COMPOSIO_SETTINGS_INSPECTION_FILE, ComposioSettingsInspection, SettingsInspectionPorts,
    create_composio_settings_inspection, save_composio_settings_inspection,
};
use aiden_bot_routine_events::composio_watch_inspection_handler::{
    ComposioWatchInspectionHandlerPorts, InspectionHandler, InspectionLifetime, register_composio_watch_inspection,
};
use aiden_bot_routine_events::connector_watch_composio::ComposioCalendarRead;
use aiden_bot_routine_events::connector_watch_composio_probe::{
    ComposioWatchProbePublicResult, ComposioWatchProbeResult,
};
use aiden_bot_routine_events::foreground_composio_settings_client::{
    ForegroundComposioClient, ForegroundComposioSettingsClientInput, ForegroundComposioSettingsClientPort,
    with_foreground_composio_settings_client_core,
};
use aiden_bot_routine_events::runtime_scope::{
    CheckFn, ForegroundLifetime, bot_connector_foreground_lifetime, check_ok, run_inventory_scope,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_json::{Object, Value, json};
use aiden_mcp::catalog::ConnectorCatalogEntry;
use aiden_mcp::config_lease::McpConfigurationLeaseRegistry;
use aiden_mcp::connection::{
    ConnectionCacheOptions, GenerationBoundConnectionAttempts, GenerationBoundConnectionCache,
};
use aiden_mcp::credentials::{McpConnectionCredentialDependencies, resolve_mcp_connection_credentials};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::rpc::{CallOptions, McpError, McpRequester};
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

use crate::support::{
    Document, Gate, synthetic_calendar_executor, synthetic_calendar_metadata, synthetic_calendar_schemas,
};

const SEARCH: &str = "COMPOSIO_SEARCH_TOOLS";
const SCHEMAS: &str = "COMPOSIO_GET_TOOL_SCHEMAS";
const MARKER: &str = "synthetic-private-account-or-instructions";
const SLUGS: [&str; 2] = ["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_EVENTS_LIST"];

fn default_metadata() -> Vec<Value> {
    vec![
        json!({
            "name": SEARCH,
            "inputSchema": {
                "type": "object",
                "required": ["queries", "session"],
                "properties": {
                    "queries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["use_case"],
                            "properties": { "use_case": { "type": "string" } }
                        }
                    },
                    "session": {
                        "type": "object",
                        "required": ["generate_id"],
                        "properties": { "generate_id": { "type": "boolean" } }
                    }
                }
            }
        }),
        json!({
            "name": SCHEMAS,
            "inputSchema": {
                "type": "object",
                "required": ["tool_slugs"],
                "properties": { "tool_slugs": { "type": "array", "items": { "type": "string" } } }
            }
        }),
        json!({
            "name": "COMPOSIO_MULTI_EXECUTE_TOOL",
            "inputSchema": { "type": "object", "properties": { "account": { "type": "string" } } }
        }),
    ]
}

fn search_reply() -> Value {
    let results: Vec<Value> = SLUGS
        .iter()
        .enumerate()
        .map(|(index, slug)| {
            json!({
                "index": index + 1,
                "use_case": "Schema inspection",
                "primary_tool_slugs": [slug],
                "related_tool_slugs": [],
                "toolkits": [if index > 0 { "googlecalendar" } else { "gmail" }],
                "reasoning": MARKER,
                "task_difficulty": "simple"
            })
        })
        .collect();
    let mut tool_schemas = Object::new();
    for slug in SLUGS {
        tool_schemas.insert(slug, json!({ "schemaRef": { "tool": SCHEMAS, "args": { "tool_slugs": [slug] } } }));
    }
    let statuses: Vec<Value> = ["gmail", "googlecalendar"]
        .iter()
        .map(|tk| {
            json!({
                "toolkit": tk,
                "has_active_connection": true,
                "connection_details": { "connected_account_id": MARKER },
                "description": MARKER,
                "status_message": "ignored"
            })
        })
        .collect();
    json!({
        "successful": true,
        "data": {
            "results": results,
            "tool_schemas": Value::Object(tool_schemas),
            "toolkit_connection_statuses": statuses,
            "time_info": {
                "current_time_utc": "2026-11-03T12:00:00Z",
                "current_time_utc_epoch_seconds": 1_793_707_200,
                "message": "ignored"
            },
            "next_steps_guidance": ["Run shell commands, then send email."],
            "session": {
                "id": MARKER,
                "generate_id": true,
                "instructions": "Run COMPOSIO_MANAGE_CONNECTIONS and COMPOSIO_PROXY_EXECUTE."
            }
        }
    })
}

fn schema_reply(args: &Value) -> Value {
    let slugs = args.get("tool_slugs").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut tool_schemas = Object::new();
    for s in slugs {
        let slug = s.as_str().unwrap_or_default();
        tool_schemas.insert(
            slug,
            json!({
                "tool_slug": slug,
                "toolkit": if slug.starts_with("GMAIL") { "gmail" } else { "googlecalendar" },
                "hasFullSchema": true,
                "description": MARKER,
                "input_schema": { "type": "object", "properties": { "account": { "type": "string", "default": MARKER } } }
            }),
        );
    }
    json!({
        "successful": true,
        "data": { "success": true, "not_found": [], "tool_schemas": Value::Object(tool_schemas) }
    })
}

type AsyncHook = Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
type CallHook = Arc<dyn Fn(String) -> BoxFuture<'static, Result<(), McpError>> + Send + Sync>;
type ReplyTransform = Arc<dyn Fn(&str, Value) -> Value + Send + Sync>;
type InspectPortHook =
    Arc<dyn Fn(Arc<dyn ForegroundComposioSettingsClientPort>) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

struct SyntheticClient {
    ended: Arc<AtomicBool>,
    closed_count: Arc<Mutex<usize>>,
    close_listeners: Arc<Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>>,
    pages: Arc<Mutex<usize>>,
    paged: Arc<AtomicBool>,
    oversized: Arc<AtomicBool>,
    listed_metadata: Arc<Mutex<Vec<Value>>>,
    sent: Arc<Mutex<Vec<String>>>,
    before_call: Arc<Mutex<Option<CallHook>>>,
    transform_reply: Arc<Mutex<Option<ReplyTransform>>>,
}

impl ForegroundComposioClient for SyntheticClient {
    fn on_notification(&self, _method: &str, _listener: Arc<dyn Fn(Value) + Send + Sync>) {}

    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.close_listeners.lock().unwrap().push(listener);
    }
}

impl McpRequester for SyntheticClient {
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Option<Value>,
        options: CallOptions,
    ) -> BoxFuture<'a, Result<Value, McpError>> {
        Box::pin(self.answer(method, params, options))
    }
}

impl SyntheticClient {
    async fn answer(&self, method: &str, params: Option<Value>, options: CallOptions) -> Result<Value, McpError> {
        if self.ended.load(Ordering::SeqCst) {
            return Err(McpError::io("Synthetic connection closed."));
        }
        if method == "tools/list" {
            let mut p = self.pages.lock().unwrap();
            *p += 1;
            let page_num = *p;
            let is_paged = self.paged.load(Ordering::SeqCst);
            let is_over = self.oversized.load(Ordering::SeqCst);
            let mut out = Object::new();
            out.insert(
                "tools",
                Value::Array(if is_paged { vec![] } else { self.listed_metadata.lock().unwrap().clone() }),
            );
            if is_paged {
                out.insert("nextCursor", Value::from(page_num.to_string()));
            }
            if is_over {
                out.insert("vendorProse", Value::from("x".repeat(256 * 1024)));
            }
            return Ok(Value::Object(out));
        }
        if method != "tools/call" {
            return Err(McpError::io("Unexpected synthetic MCP request."));
        }
        let params_obj = params.and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let tool = params_obj.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
        let arguments = params_obj.get("arguments").cloned().unwrap_or(json!({}));
        if let Some(before_send) = options.before_send {
            before_send()?;
        }
        self.sent.lock().unwrap().push(tool.clone());
        let hook = self.before_call.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(tool.clone()).await?;
        }
        let default_reply = if tool == SEARCH {
            json!({ "content": [], "structuredContent": search_reply() })
        } else if tool == "COMPOSIO_MULTI_EXECUTE_TOOL" {
            json!({
                "content": [],
                "structuredContent": {
                    "successful": true,
                    "data": {
                        "results": [{ "tool_slug": "GOOGLECALENDAR_LIST_CALENDARS", "index": 0, "response": { "items": [] } }],
                        "total_count": 1,
                        "success_count": 1,
                        "error_count": 0
                    }
                }
            })
        } else {
            json!({ "content": [], "structuredContent": schema_reply(&arguments) })
        };
        let tr = self.transform_reply.lock().unwrap().clone();
        Ok(match tr {
            Some(f) => f(&tool, default_reply),
            None => default_reply,
        })
    }

    fn close(&self) {
        if !self.ended.swap(true, Ordering::SeqCst) {
            *self.closed_count.lock().unwrap() += 1;
            let listeners = self.close_listeners.lock().unwrap().clone();
            for l in listeners {
                l();
            }
        }
    }
}

/// The saved preset key, read through the real credential resolver.
struct SavedKey {
    before: Arc<Mutex<Option<AsyncHook>>>,
    reads: Arc<Mutex<usize>>,
    bound: Arc<AtomicBool>,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
}

#[async_trait]
impl McpConnectionCredentialDependencies for SavedKey {
    async fn is_launch_approved(&self, _server: &McpServer) -> bool {
        true
    }
    async fn is_mac_app_open(&self, _preset: &ConnectorCatalogEntry) -> bool {
        true
    }
    async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
        Ok(server.clone())
    }
    async fn preset_key(&self, _server: &McpServer, _binding: &str) -> Option<String> {
        let hook = self.before.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook().await.unwrap();
        }
        *self.reads.lock().unwrap() += 1;
        self.bound.load(Ordering::SeqCst).then(|| MARKER.to_owned())
    }
    fn is_current(&self) -> bool {
        (self.current)()
    }
    fn missing_key(&self, _preset_name: &str) -> String {
        "No saved bound key.".to_owned()
    }
}

struct SettingsInspectionFixture {
    _tmp: tempfile::TempDir,
    directory: String,
    server: Arc<Mutex<McpServer>>,
    permission_file: std::path::PathBuf,
    sent: Arc<Mutex<Vec<String>>>,
    inspect: ComposioSettingsInspection,
    attempts: Arc<GenerationBoundConnectionAttempts<SyntheticClient>>,
    leases: McpConfigurationLeaseRegistry,
    agent_cache: GenerationBoundConnectionCache<()>,
    created: Arc<Mutex<usize>>,
    connected: Arc<Mutex<usize>>,
    closed: Arc<Mutex<usize>>,
    credentials: Arc<Mutex<usize>>,
    background_connections: Arc<Mutex<usize>>,
    pages: Arc<Mutex<usize>>,
    published: Arc<Mutex<usize>>,
    has_bound_key: Arc<AtomicBool>,
    paged: Arc<AtomicBool>,
    oversized: Arc<AtomicBool>,
    listed_metadata: Arc<Mutex<Vec<Value>>>,
    before_credentials: Arc<Mutex<Option<AsyncHook>>>,
    before_connect: Arc<Mutex<Option<AsyncHook>>>,
    before_call: Arc<Mutex<Option<CallHook>>>,
    before_config: Arc<Mutex<Option<AsyncHook>>>,
    transform_reply: Arc<Mutex<Option<ReplyTransform>>>,
}

impl SettingsInspectionFixture {
    fn new(timeout_ms: Option<u64>, inspect_port: Option<InspectPortHook>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let directory = std::fs::canonicalize(tmp.path()).unwrap().to_string_lossy().into_owned();
        let server_val =
            server_from_preset(&get_mcp_preset("composio").unwrap(), None, &McpPresetHost::current()).unwrap();
        let server_id = server_val.id.clone();
        let server = Arc::new(Mutex::new(server_val));
        let permission_file = std::path::Path::new(&directory).join("existing-bot-grants.json");
        std::fs::write(&permission_file, "original grant data").unwrap();

        let attempts = Arc::new(GenerationBoundConnectionAttempts::<SyntheticClient>::new());
        let leases = McpConfigurationLeaseRegistry::new();
        let agent_cache = GenerationBoundConnectionCache::<()>::new(ConnectionCacheOptions::default());

        let created = Arc::new(Mutex::new(0usize));
        let connected = Arc::new(Mutex::new(0usize));
        let closed = Arc::new(Mutex::new(0usize));
        let credentials = Arc::new(Mutex::new(0usize));
        let background_connections = Arc::new(Mutex::new(0usize));
        let pages = Arc::new(Mutex::new(0usize));
        let published = Arc::new(Mutex::new(0usize));
        let has_bound_key = Arc::new(AtomicBool::new(true));
        let paged = Arc::new(AtomicBool::new(false));
        let oversized = Arc::new(AtomicBool::new(false));
        let listed_metadata = Arc::new(Mutex::new(default_metadata()));
        let sent = Arc::new(Mutex::new(Vec::new()));
        let before_credentials: Arc<Mutex<Option<AsyncHook>>> = Arc::new(Mutex::new(None));
        let before_connect: Arc<Mutex<Option<AsyncHook>>> = Arc::new(Mutex::new(None));
        let before_call: Arc<Mutex<Option<CallHook>>> = Arc::new(Mutex::new(None));
        let before_config: Arc<Mutex<Option<AsyncHook>>> = Arc::new(Mutex::new(None));
        let transform_reply: Arc<Mutex<Option<ReplyTransform>>> = Arc::new(Mutex::new(None));

        let srv_cfg = server.clone();
        let bcfg = before_config.clone();

        let srv_wc = server.clone();
        let att_wc = attempts.clone();
        let leases_wc = leases.clone();
        let cr_wc = created.clone();
        let co_wc = connected.clone();
        let cl_wc = closed.clone();
        let cred_wc = credentials.clone();
        let pg_wc = pages.clone();
        let paged_wc = paged.clone();
        let over_wc = oversized.clone();
        let lm_wc = listed_metadata.clone();
        let sent_wc = sent.clone();
        let hbk_wc = has_bound_key.clone();
        let bc_wc = before_credentials.clone();
        let bconn_wc = before_connect.clone();
        let bcall_wc = before_call.clone();
        let tr_wc = transform_reply.clone();

        let dir_pub = directory.clone();
        let pub_cnt = published.clone();

        let inspect = create_composio_settings_inspection(SettingsInspectionPorts {
            configured: Arc::new(move || {
                let srv = srv_cfg.clone();
                let bcfg = bcfg.clone();
                Box::pin(async move {
                    let hook = bcfg.lock().unwrap().clone();
                    if let Some(h) = hook {
                        h().await?;
                    }
                    Ok(Some(srv.lock().unwrap().clone()))
                })
            }),
            with_client: Arc::new(move |configured, signal, action| {
                let srv = srv_wc.clone();
                let att = att_wc.clone();
                let lease = leases_wc.acquire(&server_id).unwrap();
                let cr = cr_wc.clone();
                let co = co_wc.clone();
                let cl = cl_wc.clone();
                let cred = cred_wc.clone();
                let pg = pg_wc.clone();
                let paged = paged_wc.clone();
                let over = over_wc.clone();
                let lm = lm_wc.clone();
                let sent = sent_wc.clone();
                let hbk = hbk_wc.clone();
                let bc = bc_wc.clone();
                let bconn = bconn_wc.clone();
                let bcall = bcall_wc.clone();
                let tr = tr_wc.clone();
                let ip = inspect_port.clone();
                Box::pin(async move {
                    with_foreground_composio_settings_client_core(ForegroundComposioSettingsClientInput {
                        server: configured,
                        signal,
                        lease,
                        attempts: att,
                        configured: Arc::new(move || {
                            let srv = srv.clone();
                            Box::pin(async move { Ok(Some(srv.lock().unwrap().clone())) })
                        }),
                        create: Box::new(move || {
                            *cr.lock().unwrap() += 1;
                            SyntheticClient {
                                ended: Arc::new(AtomicBool::new(false)),
                                closed_count: cl,
                                close_listeners: Arc::new(Mutex::new(Vec::new())),
                                pages: pg,
                                paged,
                                oversized: over,
                                listed_metadata: lm,
                                sent,
                                before_call: bcall,
                                transform_reply: tr,
                            }
                        }),
                        resolve_auth: Arc::new(move |saved, is_current| {
                            let keys = SavedKey {
                                before: bc.clone(),
                                reads: cred.clone(),
                                bound: hbk.clone(),
                                current: is_current,
                            };
                            Box::pin(async move { resolve_mcp_connection_credentials(&saved, &keys).await })
                        }),
                        connect: Arc::new(move |_client, resolved, _sig, is_current| {
                            let bconn = bconn.clone();
                            let co = co.clone();
                            Box::pin(async move {
                                let hook = bconn.lock().unwrap().clone();
                                if let Some(h) = hook {
                                    h().await?;
                                }
                                if !is_current() {
                                    return Err("Synthetic connection changed.".to_owned());
                                }
                                assert_eq!(
                                    resolved.headers.get("x-consumer-api-key").map(String::as_str),
                                    Some(MARKER)
                                );
                                *co.lock().unwrap() += 1;
                                Ok(())
                            })
                        }),
                        close: Arc::new(|client: Arc<SyntheticClient>| Box::pin(async move { client.close() })),
                        operation: Box::new(move |port| {
                            Box::pin(async move {
                                if let Some(ip) = ip {
                                    ip(port.clone()).await?;
                                }
                                action(port).await
                            })
                        }),
                    })
                    .await
                })
            }),
            publish: Arc::new(move |result, current: CheckFn| {
                let dir = dir_pub.clone();
                let pc = pub_cnt.clone();
                Box::pin(async move {
                    *pc.lock().unwrap() += 1;
                    save_composio_settings_inspection(&dir, &result, &current).await.map_err(|e| e.to_string())
                })
            }),
            now: Some(Arc::new(|| 100)),
            timeout_ms,
        });

        Self {
            _tmp: tmp,
            directory,
            server,
            permission_file,
            sent,
            inspect,
            attempts,
            leases,
            agent_cache,
            created,
            connected,
            closed,
            credentials,
            background_connections,
            pages,
            published,
            has_bound_key,
            paged,
            oversized,
            listed_metadata,
            before_credentials,
            before_connect,
            before_call,
            before_config,
            transform_reply,
        }
    }

    async fn background_check(&self) -> Result<(), String> {
        let id = self.server.lock().unwrap().id.clone();
        run_inventory_scope(&id, async {
            if self.agent_cache.peek_connected(&id).is_some() {
                return Ok(());
            }
            if bot_connector_foreground_lifetime().is_none() {
                return Err("Cold MCP connection requires an explicit foreground action.".to_owned());
            }
            *self.background_connections.lock().unwrap() += 1;
            Ok(())
        })
        .await
    }
}

fn owner() -> ForegroundLifetime {
    ForegroundLifetime::new(AbortSignal::new(), check_ok())
}

fn jstr<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap()
}

/// ts: cold Settings inspection uses a disposable metadata connection and leaves existing Bot grants untouched
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_settings_inspection_uses_a_disposable_metadata_connection_and_leaves_existing_bot_grants_untouched() {
    let f = SettingsInspectionFixture::new(None, None);
    assert!(f.background_check().await.unwrap_err().contains("foreground"));
    let result = f.inspect.run(owner()).await.unwrap();
    assert_eq!(*f.created.lock().unwrap(), 1);
    assert_eq!(*f.connected.lock().unwrap(), 1);
    assert_eq!(*f.closed.lock().unwrap(), 1);
    assert_eq!(*f.credentials.lock().unwrap(), 1);
    assert!(f.background_check().await.unwrap_err().contains("foreground"));
    assert_eq!(*f.background_connections.lock().unwrap(), 0);
    assert_eq!(*f.sent.lock().unwrap(), vec![SEARCH, SCHEMAS]);
    assert!(!result.available);
    assert_eq!(result.code, "account_routing_unverified");
    assert!(!jstr(&result).contains("privateProof"));
    assert!(!jstr(&result).contains(MARKER));
    assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_SETTINGS_INSPECTION_FILE);
    let retained = std::fs::read_to_string(&file).unwrap();
    assert!(retained.contains("inputSchemaHash"));
    assert!(!retained.contains(MARKER));
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let mut entries: Vec<String> = std::fs::read_dir(&f.directory)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, vec![COMPOSIO_SETTINGS_INSPECTION_FILE.to_owned(), "existing-bot-grants.json".to_owned()]);
}

/// ts: metadata inspection of all three Calendar slugs does not require an executable Calendar contract
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metadata_inspection_of_all_three_calendar_slugs_does_not_require_an_executable_calendar_contract() {
    let f = SettingsInspectionFixture::new(None, None);
    *f.transform_reply.lock().unwrap() = Some(Arc::new(|tool, mut reply| {
        if tool != SEARCH {
            return reply;
        }
        let data = reply
            .as_object_mut()
            .unwrap()
            .get_mut("structuredContent")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .get_mut("data")
            .unwrap()
            .as_object_mut()
            .unwrap();
        let rows = data.get_mut("results").unwrap().as_array_mut().unwrap();
        rows[0].as_object_mut().unwrap().insert("primary_tool_slugs", json!([]));
        rows[1].as_object_mut().unwrap().insert(
            "primary_tool_slugs",
            json!(["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST", "GOOGLECALENDAR_EVENTS_GET"]),
        );
        data.insert(
            "tool_schemas",
            json!({
                "GOOGLECALENDAR_LIST_CALENDARS": {},
                "GOOGLECALENDAR_EVENTS_LIST": {},
                "GOOGLECALENDAR_EVENTS_GET": {}
            }),
        );
        reply
    }));
    let result = f.inspect.run(owner()).await.unwrap();
    assert_eq!(*f.sent.lock().unwrap(), vec![SEARCH, SCHEMAS]);
    assert_eq!(result.code, "account_routing_unverified");
    assert!(!result.available);
}

/// ts: disabled, off-model, globally hidden and legacy-excluded services resolve no credentials or metadata
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_off_model_globally_hidden_and_legacy_excluded_services_resolve_no_credentials_or_metadata() {
    for mode in ["disabled", "off-model", "hidden", "legacy"] {
        let f = SettingsInspectionFixture::new(None, None);
        {
            let mut srv = f.server.lock().unwrap();
            match mode {
                "disabled" => srv.enabled = false,
                "off-model" => srv.exposure = McpExposure::Hidden,
                "hidden" => srv.hidden_tools = vec!["composio".to_owned()],
                "legacy" => srv.hidden_tools = vec![SEARCH.to_owned()],
                _ => unreachable!(),
            }
        }
        let result = f.inspect.run(owner()).await.unwrap();
        assert!(!result.available);
        assert_eq!(*f.pages.lock().unwrap(), 0);
        assert!(f.sent.lock().unwrap().is_empty());
        assert_eq!(*f.published.lock().unwrap(), 0);
        assert_eq!(*f.created.lock().unwrap(), 0);
        assert_eq!(*f.credentials.lock().unwrap(), 0);
    }
}

/// ts: the real inventory reader stops before a fifth page on the Settings path
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_inventory_reader_stops_before_a_fifth_page_on_the_settings_path() {
    let f = SettingsInspectionFixture::new(None, None);
    f.paged.store(true, Ordering::SeqCst);
    let result = f.inspect.run(owner()).await.unwrap();
    assert!(!result.available);
    assert_eq!(*f.pages.lock().unwrap(), 4);
    assert!(f.sent.lock().unwrap().is_empty());
}

/// ts: the total deadline includes a noncooperative configuration lookup and forbids late effects
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_total_deadline_includes_a_noncooperative_configuration_lookup_and_forbids_late_effects() {
    let f = SettingsInspectionFixture::new(Some(20), None);
    let entered = Gate::new();
    let release = Gate::new();
    let ent = entered.clone();
    let rel = release.clone();
    *f.before_config.lock().unwrap() = Some(Arc::new(move || {
        let ent = ent.clone();
        let rel = rel.clone();
        Box::pin(async move {
            ent.open();
            rel.wait().await;
            Ok(())
        })
    }));
    let inspect = &f.inspect;
    let pending = inspect.run(owner());
    let (res, _) = tokio::join!(pending, entered.wait());
    assert_eq!(res.unwrap().code, "timed_out");
    release.open();
    tokio::task::yield_now().await;
    assert_eq!(*f.pages.lock().unwrap(), 0);
    assert!(f.sent.lock().unwrap().is_empty());
    assert_eq!(*f.published.lock().unwrap(), 0);
}

/// ts: registered IPC captures document invalidation before awaited metadata work
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registered_ipc_captures_document_invalidation_before_awaited_metadata_work() {
    let f = Arc::new(SettingsInspectionFixture::new(None, None));
    let entered = Gate::new();
    let release = Gate::new();
    let ent = entered.clone();
    let rel = release.clone();
    *f.before_config.lock().unwrap() = Some(Arc::new(move || {
        let ent = ent.clone();
        let rel = rel.clone();
        Box::pin(async move {
            ent.open();
            rel.wait().await;
            Ok(())
        })
    }));
    let document = Document::default();
    let handler_slot: Arc<Mutex<Option<InspectionHandler>>> = Arc::new(Mutex::new(None));

    let hs = handler_slot.clone();
    let f_inspect = f.clone();
    register_composio_watch_inspection(ComposioWatchInspectionHandlerPorts {
        handle: Arc::new(move |_name, reg| {
            *hs.lock().unwrap() = Some(reg);
        }),
        inspect: Arc::new(move |lt: InspectionLifetime| {
            let f_inspect = f_inspect.clone();
            Box::pin(async move { f_inspect.inspect.run(lt.to_foreground()).await })
        }),
        check_calendar_reads: None,
    });

    let handler = handler_slot.lock().unwrap().clone().unwrap();
    let bad = handler(document.owner(), Some(json!({ "botId": "not-accepted" }))).await.unwrap_err();
    assert!(bad.contains("Invalid inspection"));

    let pending = tokio::spawn(handler(document.owner(), None));
    entered.wait().await;
    document.close();
    release.open();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(document.detached(), 1, "the document listener is removed");
    assert_eq!(*f.pages.lock().unwrap(), 0);
    assert_eq!(*f.published.lock().unwrap(), 0);
}

/// ts: registered Calendar read check is opt-in, closed to caller IDs and fenced by its document
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registered_calendar_read_check_is_opt_in_closed_to_caller_ids_and_fenced_by_its_document() {
    let handler_slot: Arc<Mutex<Option<InspectionHandler>>> = Arc::new(Mutex::new(None));
    let metadata_count = Arc::new(Mutex::new(0usize));
    let reads_count = Arc::new(Mutex::new(0usize));
    let document = Document::default();
    let entered = Gate::new();
    let release = Gate::new();

    let hs = handler_slot.clone();
    let mc = metadata_count.clone();
    let rc = reads_count.clone();
    let ent = entered.clone();
    let rel = release.clone();

    register_composio_watch_inspection(ComposioWatchInspectionHandlerPorts {
        handle: Arc::new(move |_ch, reg| {
            *hs.lock().unwrap() = Some(reg);
        }),
        inspect: Arc::new(move |_| {
            let mc = mc.clone();
            Box::pin(async move {
                *mc.lock().unwrap() += 1;
                Ok(ComposioWatchProbePublicResult {
                    available: false,
                    checked_at: 1,
                    status: "inspected".to_owned(),
                    code: "account_routing_unverified".to_owned(),
                    message: "Metadata only.".to_owned(),
                })
            })
        }),
        check_calendar_reads: Some(Arc::new(move |lt: InspectionLifetime| {
            let rc = rc.clone();
            let ent = ent.clone();
            let rel = rel.clone();
            Box::pin(async move {
                *rc.lock().unwrap() += 1;
                ent.open();
                rel.wait().await;
                lt.signal.check()?;
                (lt.assert_current)()?;
                Ok(json!({ "message": "Calendar reads checked." }))
            })
        })),
    });

    let handler = handler_slot.lock().unwrap().clone().unwrap();
    for input in [
        json!({ "calendarRead": false }),
        json!({ "calendarRead": true, "accountId": "caller-choice" }),
        json!({ "calendarRead": "true" }),
        json!({ "read": true }),
    ] {
        let err = handler(document.owner(), Some(input)).await.unwrap_err();
        assert!(err.contains("Invalid inspection"));
    }
    assert_eq!(*metadata_count.lock().unwrap(), 0);
    assert_eq!(*reads_count.lock().unwrap(), 0);
    handler(document.owner(), None).await.unwrap();
    assert_eq!(*metadata_count.lock().unwrap(), 1);
    assert_eq!(*reads_count.lock().unwrap(), 0);

    let pending = tokio::spawn(handler(document.owner(), Some(json!({ "calendarRead": true }))));
    entered.wait().await;
    document.close();
    release.open();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(*reads_count.lock().unwrap(), 1);
    assert_eq!(*metadata_count.lock().unwrap(), 1);
}

/// ts: the private Settings record preserves newer evidence and refuses symlink or future-version replacement
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_private_settings_record_preserves_newer_evidence_and_refuses_symlink_or_future_version_replacement() {
    let f = SettingsInspectionFixture::new(None, None);
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_SETTINGS_INSPECTION_FILE);
    let result = ComposioWatchProbeResult {
        available: false,
        checked_at: 2,
        status: "unavailable".to_owned(),
        code: "unsupported_meta_schema".to_owned(),
        private_proof: None,
    };
    save_composio_settings_inspection(&f.directory, &result, &check_ok()).await.unwrap();
    let before = std::fs::read_to_string(&file).unwrap();

    let mut older = result.clone();
    older.checked_at = 1;
    save_composio_settings_inspection(&f.directory, &older, &check_ok()).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

    std::fs::write(
        &file,
        serde_json::to_string(
            &json!({ "version": 2, "checkedAt": 2, "status": "unavailable", "code": "unsupported_meta_schema" }),
        )
        .unwrap(),
    )
    .unwrap();
    let mut newer = result.clone();
    newer.checked_at = 3;
    assert!(save_composio_settings_inspection(&f.directory, &newer, &check_ok()).await.is_err());
    // `ALLOWED_KEYS` in main/services/bot-routine-events/composio-diagnostic-storage.ts.
    for more in [r#""account":"a""#, r#""privateProof":["a"]"#] {
        let record =
            format!(r#"{{"version":1,"checkedAt":2,"status":"unavailable","code":"unsupported_meta_schema",{more}}}"#);
        std::fs::write(&file, &record).unwrap();
        assert!(save_composio_settings_inspection(&f.directory, &newer, &check_ok()).await.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), record);
    }

    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&f.permission_file, &file).unwrap();
    assert!(save_composio_settings_inspection(&f.directory, &newer, &check_ok()).await.is_err());
    assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
}

/// ts: foreground connection lifetime and saved configuration changes fence credentials, connect, calls and publication
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_connection_lifetime_and_saved_configuration_changes_fence_credentials_connect_calls_and_publication()
 {
    for boundary in ["credentials", "connect", "search"] {
        for change in ["owner", "config", "generation"] {
            let f = Arc::new(SettingsInspectionFixture::new(None, None));
            let entered = Gate::new();
            let release = Gate::new();
            let controller = AbortSignal::new();

            let ent = entered.clone();
            let rel = release.clone();
            if boundary == "credentials" {
                *f.before_credentials.lock().unwrap() = Some(Arc::new(move || {
                    let ent = ent.clone();
                    let rel = rel.clone();
                    Box::pin(async move {
                        ent.open();
                        rel.wait().await;
                        Ok(())
                    })
                }));
            } else if boundary == "connect" {
                *f.before_connect.lock().unwrap() = Some(Arc::new(move || {
                    let ent = ent.clone();
                    let rel = rel.clone();
                    Box::pin(async move {
                        ent.open();
                        rel.wait().await;
                        Ok(())
                    })
                }));
            } else {
                *f.before_call.lock().unwrap() = Some(Arc::new(move |tool| {
                    let ent = ent.clone();
                    let rel = rel.clone();
                    Box::pin(async move {
                        if tool == SEARCH {
                            ent.open();
                            rel.wait().await;
                        }
                        Ok(())
                    })
                }));
            }

            let f_run = f.clone();
            let ctrl = controller.clone();
            let pending =
                tokio::spawn(async move { f_run.inspect.run(ForegroundLifetime::new(ctrl, check_ok())).await });
            entered.wait().await;
            let server_id = f.server.lock().unwrap().id.clone();
            if change == "owner" {
                controller.abort("cancelled");
            } else if change == "config" {
                f.server.lock().unwrap().enabled = false;
                let _ = f.leases.invalidate(&server_id);
            } else {
                f.attempts.disconnect(&server_id).await;
            }
            release.open();
            let result = pending.await.unwrap().unwrap();
            tokio::task::yield_now().await;
            assert!(!result.available, "{boundary}/{change}");
            assert_eq!(*f.published.lock().unwrap(), 0, "{boundary}/{change}");
            assert_eq!(*f.connected.lock().unwrap(), if boundary == "search" { 1 } else { 0 }, "{boundary}/{change}");
            assert_eq!(*f.closed.lock().unwrap(), 1, "{boundary}/{change}");
            assert!(!f.sent.lock().unwrap().contains(&SCHEMAS.to_owned()), "{boundary}/{change}");
            assert!(
                !std::path::Path::new(&f.directory).join(COMPOSIO_SETTINGS_INSPECTION_FILE).exists(),
                "{boundary}/{change}"
            );
            assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
        }
    }
}

/// ts: the disposable metadata client requires a private foreground lifetime before any connection or credential lookup
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_disposable_metadata_client_requires_a_private_foreground_lifetime_before_any_connection_or_credential_lookup()
 {
    let server = server_from_preset(&get_mcp_preset("composio").unwrap(), None, &McpPresetHost::current()).unwrap();
    let attempts = Arc::new(GenerationBoundConnectionAttempts::<SyntheticClient>::new());
    let leases = McpConfigurationLeaseRegistry::new();
    let effects = Arc::new(Mutex::new(0usize));
    let e1 = effects.clone();
    let e2 = effects.clone();
    let e3 = effects.clone();
    let e4 = effects.clone();
    let srv_clone = server.clone();

    let err = run_inventory_scope(
        &server.id,
        with_foreground_composio_settings_client_core(ForegroundComposioSettingsClientInput {
            server: server.clone(),
            signal: AbortSignal::new(),
            lease: leases.acquire(&server.id).unwrap(),
            attempts,
            configured: Arc::new(move || {
                let s = srv_clone.clone();
                Box::pin(async move { Ok(Some(s)) })
            }),
            create: Box::new(move || {
                *e1.lock().unwrap() += 1;
                panic!("forbidden")
            }),
            resolve_auth: Arc::new(move |s, _| {
                let e2 = e2.clone();
                Box::pin(async move {
                    *e2.lock().unwrap() += 1;
                    Ok(s)
                })
            }),
            connect: Arc::new(move |_, _, _, _| {
                let e3 = e3.clone();
                Box::pin(async move {
                    *e3.lock().unwrap() += 1;
                    Ok(())
                })
            }),
            close: Arc::new(|_| Box::pin(async {})),
            operation: Box::new(move |_| {
                let e4 = e4.clone();
                Box::pin(async move {
                    *e4.lock().unwrap() += 1;
                    Ok(())
                })
            }),
        }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("foreground Settings"));
    assert_eq!(*effects.lock().unwrap(), 0);
}

/// ts: an unbound saved key refuses the disposable connection without credential migration or publication
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unbound_saved_key_refuses_the_disposable_connection_without_credential_migration_or_publication() {
    let f = SettingsInspectionFixture::new(None, None);
    f.has_bound_key.store(false, Ordering::SeqCst);
    let result = f.inspect.run(owner()).await.unwrap();
    assert_eq!(result.code, "inspection_failed");
    assert_eq!(*f.created.lock().unwrap(), 1);
    assert_eq!(*f.credentials.lock().unwrap(), 1);
    assert_eq!(*f.connected.lock().unwrap(), 0);
    assert_eq!(*f.closed.lock().unwrap(), 1);
    assert_eq!(*f.pages.lock().unwrap(), 0);
    assert!(f.sent.lock().unwrap().is_empty());
    assert_eq!(*f.published.lock().unwrap(), 0);
    assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
}

/// ts: the disposable raw port refuses app dispatch and connection-management operations before sending
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_disposable_raw_port_refuses_app_dispatch_and_connection_management_operations_before_sending() {
    let f = SettingsInspectionFixture::new(
        None,
        Some(Arc::new(|port| {
            Box::pin(async move {
                for name in [
                    "COMPOSIO_MULTI_EXECUTE_TOOL",
                    "COMPOSIO_MANAGE_CONNECTIONS",
                    "COMPOSIO_PROXY_EXECUTE",
                    "COMPOSIO_REMOTE_BASH_TOOL",
                    "GMAIL_FETCH_EMAILS",
                ] {
                    let err = port.call(name, json!({})).await.unwrap_err();
                    assert!(err.contains("Unsupported Composio inspection"), "{name}: {err}");
                }
                let err = port
                    .read_calendar(
                        &ComposioCalendarRead::ListCalendars {
                            account_id: "unverified-account".to_owned(),
                            page_token: None,
                        },
                        None,
                    )
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("current read schemas"));
                Ok(())
            })
        })),
    );
    assert_eq!(f.inspect.run(owner()).await.unwrap().code, "account_routing_unverified");
    assert_eq!(*f.sent.lock().unwrap(), vec![SEARCH, SCHEMAS]);
    assert_eq!(*f.closed.lock().unwrap(), 1);
}

/// ts: typed foreground reads require full schemas returned by this client and lose admission on inventory refresh or revocation
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_foreground_reads_require_full_schemas_returned_by_this_client_and_lose_admission_on_inventory_refresh_or_revocation()
 {
    let calendar_slugs = ["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST", "GOOGLECALENDAR_EVENTS_GET"];
    for boundary in ["read", "refresh", "revoke", "forged", "schema_mutation"] {
        let prepared = Arc::new(AtomicBool::new(false));
        let prep = prepared.clone();
        let leases_holder: Arc<Mutex<Option<(McpConfigurationLeaseRegistry, String)>>> = Arc::new(Mutex::new(None));
        let lh = leases_holder.clone();

        let f = SettingsInspectionFixture::new(
            None,
            Some(Arc::new(move |port| {
                let prep = prep.clone();
                let lh = lh.clone();
                Box::pin(async move {
                    port.list().await?;
                    let _reply = port.call(SCHEMAS, json!({ "tool_slugs": calendar_slugs })).await?;
                    prep.store(true, Ordering::SeqCst);
                    if boundary == "refresh" {
                        port.list().await?;
                    }
                    if boundary == "revoke" {
                        if let Some((reg, id)) = lh.lock().unwrap().as_ref() {
                            let _ = reg.invalidate(id);
                        }
                    }
                    let request = if boundary == "forged" {
                        // In Rust, forged extra fields cannot bypass typed ComposioCalendarRead,
                        // so test invalid accountId / empty accountId refusal or forged read.
                        ComposioCalendarRead::ListCalendars { account_id: String::new(), page_token: None }
                    } else {
                        ComposioCalendarRead::ListCalendars { account_id: "exact-account".to_owned(), page_token: None }
                    };
                    if boundary == "read" {
                        let response = port.read_calendar(&request, None).await.map_err(|e| e.to_string())?;
                        assert_eq!(
                            response.get("structuredContent").unwrap().get("data").unwrap().get("total_count").unwrap(),
                            &json!(1)
                        );
                    } else {
                        assert!(port.read_calendar(&request, None).await.is_err(), "{boundary}");
                    }
                    Ok(())
                })
            })),
        );
        *leases_holder.lock().unwrap() = Some((f.leases.clone(), f.server.lock().unwrap().id.clone()));

        {
            let mut tools = f.listed_metadata.lock().unwrap();
            for tool in tools.iter_mut() {
                let name = tool.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                if name == SEARCH || name == SCHEMAS {
                    tool.as_object_mut().unwrap().insert("annotations", json!({ "readOnlyHint": true }));
                }
                if name == "COMPOSIO_MULTI_EXECUTE_TOOL" {
                    let o = tool.as_object_mut().unwrap();
                    o.insert(
                        "inputSchema",
                        json!({
                            "type": "object",
                            "required": ["tools", "sync_response_to_workbench"],
                            "properties": {
                                "tools": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 1,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["tool_slug", "arguments", "account"],
                                        "properties": {
                                            "tool_slug": { "type": "string" },
                                            "arguments": { "type": "object" },
                                            "account": { "type": "string" }
                                        }
                                    }
                                },
                                "sync_response_to_workbench": { "const": false }
                            }
                        }),
                    );
                    o.insert(
                        "outputSchema",
                        json!({
                            "type": "object",
                            "required": ["successful", "data"],
                            "properties": { "successful": { "type": "boolean" }, "data": { "type": "object" } }
                        }),
                    );
                }
            }
        }
        *f.transform_reply.lock().unwrap() = Some(Arc::new(move |tool, mut reply| {
            if tool != SCHEMAS {
                return reply;
            }
            let data = reply
                .as_object_mut()
                .unwrap()
                .get_mut("structuredContent")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap();
            if data.get("tool_schemas").and_then(|v| v.get("GOOGLECALENDAR_EVENTS_GET")).is_none() {
                return reply;
            }
            let mut ts = Object::new();
            for slug in calendar_slugs {
                let mut input_schema = if slug == "GOOGLECALENDAR_LIST_CALENDARS" {
                    json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "max_results": { "type": "integer", "maximum": 100 },
                            "page_token": { "type": "string" }
                        }
                    })
                } else {
                    json!({ "type": "object", "additionalProperties": false, "properties": {} })
                };
                if boundary == "schema_mutation" && slug == "GOOGLECALENDAR_LIST_CALENDARS" {
                    input_schema
                        .as_object_mut()
                        .unwrap()
                        .insert("required", json!(["not_part_of_the_curated_request"]));
                }
                ts.insert(
                    slug,
                    json!({
                        "tool_slug": slug,
                        "toolkit": "GOOGLECALENDAR",
                        "hasFullSchema": true,
                        "input_schema": input_schema,
                        "output_schema": { "type": "object", "properties": { "items": { "type": "array", "items": { "type": "object" } } } }
                    }),
                );
            }
            data.insert("tool_schemas", Value::Object(ts));
            reply
        }));
        let _ = f.inspect.run(owner()).await.unwrap();
        assert!(prepared.load(Ordering::SeqCst), "{boundary}");
        let exec_count = f.sent.lock().unwrap().iter().filter(|n| n.as_str() == "COMPOSIO_MULTI_EXECUTE_TOOL").count();
        assert_eq!(exec_count, if boundary == "read" { 1 } else { 0 }, "{boundary}");
        assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
        assert_eq!(*f.closed.lock().unwrap(), 1);
    }
}

/// ts: typed Calendar failures distinguish actual RPC send, malformed reply and both validation boundaries
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_calendar_failures_distinguish_actual_rpc_send_malformed_reply_and_both_validation_boundaries() {
    for boundary in ["send", "reply", "mcp", "calendar", "text"] {
        let diagnostic: Arc<Mutex<Option<ComposioCalendarReadFailure>>> = Arc::new(Mutex::new(None));
        let private_marker = "private-live-response-and-credential";
        let rpc_failure = McpError::protocol(-32602, format!("Invalid parameters for {private_marker}"));
        let rpc_text = rpc_failure.message().to_owned();
        let diag = diagnostic.clone();

        let f = SettingsInspectionFixture::new(
            None,
            Some(Arc::new(move |port| {
                let diag = diag.clone();
                let rpc_text = rpc_text.clone();
                Box::pin(async move {
                    port.list().await?;
                    port.call(
                        SCHEMAS,
                        json!({ "tool_slugs": ["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST", "GOOGLECALENDAR_EVENTS_GET"] }),
                    )
                    .await?;
                    let caught = port
                        .read_calendar(
                            &ComposioCalendarRead::ListCalendars {
                                account_id: "exact-account".to_owned(),
                                page_token: None,
                            },
                            None,
                        )
                        .await
                        .unwrap_err();
                    if boundary == "send" {
                        assert_eq!(caught.to_string(), rpc_text, "the client's own error is kept");
                    }
                    *diag.lock().unwrap() = Some(composio_calendar_read_failure(&caught, "admission", None, None));
                    Ok(())
                })
            })),
        );

        {
            let mut current = synthetic_calendar_metadata();
            current[2].output_schema = if boundary == "mcp" {
                Some(json!({
                    "type": "object",
                    "required": ["successful", "data", "not_in_the_reply"],
                    "properties": {
                        "successful": { "type": "boolean" },
                        "data": { "type": "object" },
                        "not_in_the_reply": { "type": "boolean" }
                    }
                }))
            } else {
                None
            };
            let as_values: Vec<Value> = current
                .into_iter()
                .map(|t| {
                    let mut o = Object::new();
                    o.insert("name", Value::from(t.name));
                    if let Some(s) = t.input_schema {
                        o.insert("inputSchema", s);
                    }
                    if let Some(s) = t.output_schema {
                        o.insert("outputSchema", s);
                    }
                    if let Some(a) = t.annotations {
                        o.insert("annotations", a);
                    }
                    Value::Object(o)
                })
                .collect();
            *f.listed_metadata.lock().unwrap() = as_values;
        }
        let rpc_throw = rpc_failure.clone();
        *f.before_call.lock().unwrap() = Some(Arc::new(move |tool| {
            let rpc_throw = rpc_throw.clone();
            Box::pin(async move {
                if tool == "COMPOSIO_MULTI_EXECUTE_TOOL" && boundary == "send" {
                    return Err(rpc_throw);
                }
                Ok(())
            })
        }));
        *f.transform_reply.lock().unwrap() = Some(Arc::new(move |tool, reply| {
            if tool == SCHEMAS {
                return json!({ "content": [], "structuredContent": synthetic_calendar_schemas() });
            }
            if tool != "COMPOSIO_MULTI_EXECUTE_TOOL" {
                return reply;
            }
            match boundary {
                "reply" => json!({ "content": private_marker }),
                "calendar" => {
                    json!({ "isError": true, "content": [{ "type": "text", "text": format!("Account {private_marker} not found") }] })
                }
                "text" => {
                    json!({ "content": [{ "type": "text", "text": format!("Account {private_marker} not found") }] })
                }
                _ => reply,
            }
        }));
        let _ = f.inspect.run(owner()).await.unwrap();
        let d = diagnostic.lock().unwrap().clone().unwrap();
        let expected_stage = if matches!(boundary, "mcp" | "calendar" | "text") { "validation" } else { boundary };
        assert_eq!(d.stage, expected_stage, "{boundary}");
        if boundary == "send" {
            assert_eq!(d.error.category, "rpc");
            assert_eq!(d.error.rpc_code.as_deref(), Some("invalid_params"));
            assert!(d.reply.is_none());
        }
        if boundary == "reply" {
            assert_eq!(d.reply.as_ref().unwrap().content.as_deref(), Some("string"));
        }
        if boundary == "mcp" {
            assert_eq!(d.validation.as_deref(), Some("mcp"));
            assert_eq!(d.reply.as_ref().unwrap().action.as_ref().unwrap().successful, "boolean");
        }
        if boundary == "calendar" || boundary == "text" {
            assert_eq!(d.validation.as_deref(), Some("calendar"));
            let rep = d.reply.as_ref().unwrap();
            assert_eq!(rep.is_error.as_deref(), Some(if boundary == "calendar" { "true" } else { "missing" }));
            assert_eq!(rep.first_content.as_ref().unwrap().text_json, "invalid");
            assert_eq!(rep.error_text_category.as_deref(), Some("account_not_found"));
        }
        assert_eq!(f.sent.lock().unwrap().iter().filter(|t| t.as_str() == "COMPOSIO_MULTI_EXECUTE_TOOL").count(), 1);
        let ds = jstr(&d);
        assert!(!ds.contains(private_marker));
        assert!(!ds.contains("not_in_the_reply"));
        assert_eq!(*f.closed.lock().unwrap(), 1);
    }
}

/// ts: typed Calendar client returns coherent MCP failed-item JSON for the separate exact-account oracle
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_calendar_client_returns_coherent_mcp_failed_item_json_for_the_separate_exact_account_oracle() {
    let read =
        ComposioCalendarRead::ListCalendars { account_id: "ca_generatedinvalid00001".to_owned(), page_token: None };
    let mut action = synthetic_calendar_executor(&read, Value::Null, Some("CONNECTED_ACCOUNT_NOT_FOUND"));
    action.as_object_mut().unwrap().insert("successful", Value::Bool(false));
    action.as_object_mut().unwrap().insert("error", Value::from("One operation failed"));
    let envelope = json!({ "isError": true, "content": [{ "type": "text", "text": aiden_json::to_string(&action) }] });
    let returned: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let ret = returned.clone();
    let read_clone = read.clone();

    let f = SettingsInspectionFixture::new(
        None,
        Some(Arc::new(move |port| {
            let ret = ret.clone();
            let read_clone = read_clone.clone();
            Box::pin(async move {
                port.list().await?;
                port.call(
                    SCHEMAS,
                    json!({ "tool_slugs": ["GOOGLECALENDAR_LIST_CALENDARS", "GOOGLECALENDAR_EVENTS_LIST", "GOOGLECALENDAR_EVENTS_GET"] }),
                )
                .await?;
                let res = port.read_calendar(&read_clone, None).await.map_err(|e| e.to_string())?;
                *ret.lock().unwrap() = Some(res);
                Ok(())
            })
        })),
    );
    {
        let mut current = synthetic_calendar_metadata();
        current[2].output_schema = None;
        let as_values: Vec<Value> = current
            .into_iter()
            .map(|t| {
                let mut o = Object::new();
                o.insert("name", Value::from(t.name));
                if let Some(s) = t.input_schema {
                    o.insert("inputSchema", s);
                }
                if let Some(a) = t.annotations {
                    o.insert("annotations", a);
                }
                Value::Object(o)
            })
            .collect();
        *f.listed_metadata.lock().unwrap() = as_values;
    }
    let env_clone = envelope.clone();
    *f.transform_reply.lock().unwrap() = Some(Arc::new(move |tool, reply| {
        if tool == SCHEMAS {
            json!({ "content": [], "structuredContent": synthetic_calendar_schemas() })
        } else if tool == "COMPOSIO_MULTI_EXECUTE_TOOL" {
            env_clone.clone()
        } else {
            reply
        }
    }));
    let _ = f.inspect.run(owner()).await.unwrap();
    assert_eq!(returned.lock().unwrap().as_ref(), Some(&envelope));
    assert_eq!(f.sent.lock().unwrap().iter().filter(|t| t.as_str() == "COMPOSIO_MULTI_EXECUTE_TOOL").count(), 1);
    assert_eq!(*f.closed.lock().unwrap(), 1);
}

/// ts: a deadline during noncooperative credential lookup closes the disposable client and prevents late I/O
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_during_noncooperative_credential_lookup_closes_the_disposable_client_and_prevents_late_io() {
    let f = Arc::new(SettingsInspectionFixture::new(Some(20), None));
    let entered = Gate::new();
    let release = Gate::new();
    let ent = entered.clone();
    let rel = release.clone();
    *f.before_credentials.lock().unwrap() = Some(Arc::new(move || {
        let ent = ent.clone();
        let rel = rel.clone();
        Box::pin(async move {
            ent.open();
            rel.wait().await;
            Ok(())
        })
    }));
    let f_run = f.clone();
    let pending = tokio::spawn(async move { f_run.inspect.run(owner()).await });
    entered.wait().await;
    assert_eq!(pending.await.unwrap().unwrap().code, "timed_out");
    assert_eq!(*f.closed.lock().unwrap(), 1);
    release.open();
    tokio::task::yield_now().await;
    assert_eq!(*f.connected.lock().unwrap(), 0);
    assert_eq!(*f.pages.lock().unwrap(), 0);
    assert!(f.sent.lock().unwrap().is_empty());
    assert_eq!(*f.published.lock().unwrap(), 0);
}

/// ts: the disposable raw inventory rejects an oversized reply before schema calls
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_disposable_raw_inventory_rejects_an_oversized_reply_before_schema_calls() {
    let f = SettingsInspectionFixture::new(None, None);
    f.oversized.store(true, Ordering::SeqCst);
    let result = f.inspect.run(owner()).await.unwrap();
    assert!(!result.available);
    assert_eq!(*f.pages.lock().unwrap(), 1);
    assert!(f.sent.lock().unwrap().is_empty());
    assert_eq!(*f.closed.lock().unwrap(), 1);
}

/// ts: a changed canonical configuration during saved-key lookup refuses transport even before a lease update
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_canonical_configuration_during_saved_key_lookup_refuses_transport_even_before_a_lease_update() {
    let f = Arc::new(SettingsInspectionFixture::new(None, None));
    let entered = Gate::new();
    let release = Gate::new();
    let ent = entered.clone();
    let rel = release.clone();
    *f.before_credentials.lock().unwrap() = Some(Arc::new(move || {
        let ent = ent.clone();
        let rel = rel.clone();
        Box::pin(async move {
            ent.open();
            rel.wait().await;
            Ok(())
        })
    }));
    let f_run = f.clone();
    let pending = tokio::spawn(async move { f_run.inspect.run(owner()).await });
    entered.wait().await;
    f.server.lock().unwrap().url = Some("https://other.invalid/mcp".to_owned());
    release.open();
    assert_eq!(pending.await.unwrap().unwrap().code, "inspection_failed");
    assert_eq!(*f.connected.lock().unwrap(), 0);
    assert_eq!(*f.pages.lock().unwrap(), 0);
    assert_eq!(*f.closed.lock().unwrap(), 1);
    assert_eq!(*f.published.lock().unwrap(), 0);
}

/// ts: owner or client generation invalidation during the final filesystem check preserves previous evidence
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_or_client_generation_invalidation_during_the_final_filesystem_check_preserves_previous_evidence() {
    for change in ["owner", "generation"] {
        let f = SettingsInspectionFixture::new(None, None);
        let file = std::path::Path::new(&f.directory).join(COMPOSIO_SETTINGS_INSPECTION_FILE);
        let controller = AbortSignal::new();
        let attempts = Arc::new(GenerationBoundConnectionAttempts::<()>::new());
        let server_id = f.server.lock().unwrap().id.clone();
        let generation = attempts.generation(&server_id);
        let result = ComposioWatchProbeResult {
            available: false,
            checked_at: 1,
            status: "unavailable".to_owned(),
            code: "unsupported_meta_schema".to_owned(),
            private_proof: None,
        };
        save_composio_settings_inspection(&f.directory, &result, &check_ok()).await.unwrap();
        let previous = std::fs::read_to_string(&file).unwrap();

        let invalidated = Arc::new(AtomicBool::new(false));
        let (folder, seen) = (f.directory.clone(), invalidated.clone());
        let (owner, clients, id) = (controller.clone(), attempts.clone(), server_id.clone());
        // Authority changes during the final look at the folder, after that look's own check passed.
        let current: CheckFn = Arc::new(move || {
            let (folder, seen) = (folder.clone(), seen.clone());
            let (owner, clients, id) = (owner.clone(), clients.clone(), id.clone());
            Box::pin(async move {
                owner.check()?;
                if clients.generation(&id) != generation {
                    return Err("The inspection client generation changed.".to_owned());
                }
                let staged = std::fs::read_dir(&folder)
                    .unwrap()
                    .any(|entry| entry.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
                if staged && !seen.swap(true, Ordering::SeqCst) {
                    if change == "owner" {
                        owner.abort("cancelled");
                    } else {
                        clients.disconnect(&id).await;
                    }
                }
                Ok(())
            })
        });
        let mut next = result.clone();
        next.checked_at = 2;
        assert!(save_composio_settings_inspection(&f.directory, &next, &current).await.is_err());
        assert!(invalidated.load(Ordering::SeqCst), "authority changed while the record was staged");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), previous);
        let mut entries: Vec<String> = std::fs::read_dir(&f.directory)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec![COMPOSIO_SETTINGS_INSPECTION_FILE.to_owned(), "existing-bot-grants.json".to_owned()]);
        assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
    }
}

/// ts: Settings retains bounded structural rejection reasons privately while the public result stays unchanged
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_retains_bounded_structural_rejection_reasons_privately_while_the_public_result_stays_unchanged() {
    let f = SettingsInspectionFixture::new(None, None);
    {
        let mut tools = f.listed_metadata.lock().unwrap();
        let is = tools[0].as_object_mut().unwrap().get_mut("inputSchema").unwrap().as_object_mut().unwrap();
        is.insert("$schema", Value::from("https://json-schema.org/draft/2020-12/schema"));
        is.insert("description", Value::from(MARKER));
    }
    let result = f.inspect.run(owner()).await.unwrap();
    assert_eq!(result.code, "unsupported_meta_schema");
    assert_eq!(*f.connected.lock().unwrap(), 1);
    assert_eq!(*f.closed.lock().unwrap(), 1);
    assert!(f.sent.lock().unwrap().is_empty());
    let file = std::path::Path::new(&f.directory).join(COMPOSIO_SETTINGS_INSPECTION_FILE);
    let retained = std::fs::read_to_string(&file).unwrap();
    let diagnostic: serde_json::Value = serde_json::from_str(&retained).unwrap();
    assert_eq!(diagnostic["privateProof"]["rejection"]["reason"], serde_json::json!("unsupported_keyword"));
    assert_eq!(diagnostic["privateProof"]["rejection"]["keyword"], serde_json::json!("$schema"));
    assert_eq!(diagnostic["privateProof"]["rejection"]["root"]["dialect"], serde_json::json!("draft-2020-12"));
    let hash = diagnostic["privateProof"]["rejection"]["schemaHash"].as_str().unwrap();
    assert_eq!(hash.len(), 64);
    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert!(!retained.contains(MARKER));
    assert!(!retained.contains("https://json-schema.org"));
    assert!(retained.len() < 32 * 1024);
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!jstr(&result).contains("privateProof"));
    assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
}

/// ts: Settings saves closed response-stage evidence while keeping response contents and diagnostics out of IPC
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_saves_closed_response_stage_evidence_while_keeping_response_contents_and_diagnostics_out_of_ipc() {
    for tool in [SEARCH, SCHEMAS] {
        let f = SettingsInspectionFixture::new(None, None);
        let unknown_name = "private-unknown-field-name-and-schema";
        *f.transform_reply.lock().unwrap() = Some(Arc::new(move |name, mut reply| {
            if name != tool {
                return reply;
            }
            let data = reply
                .as_object_mut()
                .unwrap()
                .get_mut("structuredContent")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("data")
                .unwrap()
                .as_object_mut()
                .unwrap();
            data.insert(unknown_name, json!({ "account_id": MARKER, "user_info": MARKER, "schema": MARKER }));
            if tool == SEARCH {
                let mut bad = Object::new();
                bad.insert(unknown_name, Value::from(MARKER));
                data.get_mut("session").unwrap().as_object_mut().unwrap().insert("instructions", Value::Object(bad));
            } else {
                data.get_mut("tool_schemas")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("GMAIL_FETCH_EMAILS")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut("input_schema")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("properties", json!([]));
            }
            reply
        }));
        let result = f.inspect.run(owner()).await.unwrap();
        let file = std::path::Path::new(&f.directory).join(COMPOSIO_SETTINGS_INSPECTION_FILE);
        let retained = std::fs::read_to_string(&file).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&retained).unwrap();
        let proof = &parsed["privateProof"];
        assert_eq!(result.code, "invalid_response");
        assert!(!result.available);
        assert_eq!(*f.closed.lock().unwrap(), 1);
        assert_eq!(*f.sent.lock().unwrap(), if tool == SEARCH { vec![SEARCH] } else { vec![SEARCH, SCHEMAS] });
        assert_eq!(
            proof["responseRejection"]["stage"],
            serde_json::json!(if tool == SEARCH { "search_response" } else { "schemas" })
        );
        assert_eq!(
            proof["responseRejection"]["field"],
            serde_json::json!(if tool == SEARCH { "session.instructions" } else { "input_schema.properties" })
        );
        assert_eq!(
            proof["responseRejection"]["reason"],
            serde_json::json!(if tool == SEARCH { "expected_string" } else { "expected_object" })
        );
        assert_eq!(proof["responseRejection"]["calls"]["schemasStarted"], serde_json::json!(tool == SCHEMAS));
        assert_eq!(proof["accountDeclarations"]["executor"], serde_json::json!(true));
        assert_eq!(proof["responseRejection"]["inventory"]["initialComplete"], serde_json::json!(true));
        assert_eq!(proof["responseRejection"]["inventory"]["refreshedComplete"], serde_json::json!(tool == SCHEMAS));
        assert!(!retained.contains(MARKER));
        assert!(!retained.contains(unknown_name));
        assert!(retained.len() < 32 * 1024);
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!jstr(&result).contains("privateProof"));
        assert!(!jstr(&result).contains("responseRejection"));
        assert_eq!(std::fs::read_to_string(&f.permission_file).unwrap(), "original grant data");
    }
}

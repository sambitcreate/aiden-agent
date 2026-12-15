//! Disposable foreground Composio settings client boundary
//! (`main/services/foreground-composio-settings-client.ts`).

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Object, Value};
use aiden_mcp::config_lease::{McpConfigurationLease, mcp_runtime_connection_snapshot, same_mcp_runtime_connection};
use aiden_mcp::connection::{Current, GenerationBoundConnectionAttempts};
use aiden_mcp::inventory::{
    MCP_TOOL_LIST_CHANGED, McpOutputSchemaMode, McpToolCallGuard, create_mcp_tool_call_guard,
    parse_mcp_call_tool_result,
};
use aiden_mcp::rpc::{CallOptions, McpClient, McpError, McpRequester};
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

use crate::composio_calendar_call_diagnostics::{CalendarCallError, record_composio_calendar_read_failure};
use crate::composio_calendar_contract::{
    CALENDAR_SCHEMA_SLUGS, VerifiedCalendarContract, bounded_calendar_contract_json, verify_calendar_contract,
};
use crate::composio_settings_action::service_allowed as eligible;
use crate::connector_watch_composio::ComposioCalendarRead;
use crate::mcp_inventory::{ConnectionCheck, list_composio_watch_inventory};
use crate::runtime_scope::{CheckFn, bot_connector_foreground_lifetime, bot_connector_inventory_server, run_check};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture};

const CALL_TIMEOUT_MS: u64 = 10_000;
const EXECUTE: &str = "COMPOSIO_MULTI_EXECUTE_TOOL";
const SCHEMAS_UNVERIFIED: &str = "Calendar's current read schemas have not been verified.";
const METADATA_CHANGED: &str = "Composio inspection metadata changed.";
const CONNECTION_CHANGED: &str = "Composio inspection connection changed.";

/// `ForegroundComposioSettingsClientPort`.
#[async_trait]
pub trait ForegroundComposioSettingsClientPort: Send + Sync {
    async fn assert_current(&self) -> Result<(), String>;
    async fn list(&self) -> Result<Vec<BotMcpRemoteTool>, String>;
    async fn call(&self, tool: &str, args: Value) -> Result<Value, String>;
    async fn read_calendar(
        &self,
        read: &ComposioCalendarRead,
        session_id: Option<&str>,
    ) -> Result<Value, CalendarCallError> {
        let _ = (read, session_id);
        Err(CalendarCallError::plain(SCHEMAS_UNVERIFIED))
    }
}

/// An action run while the disposable foreground client is alive. The result is type-erased so
/// the host boundary stays object-safe across the crate.
pub type ForegroundClientAction = Box<
    dyn FnOnce(Arc<dyn ForegroundComposioSettingsClientPort>) -> BoxFuture<'static, Result<Box<dyn Any + Send>, String>>
        + Send
        + 'static,
>;

/// The client one disposable foreground connection uses: the real JSON-RPC requester, and its
/// notifications and end.
pub trait ForegroundComposioClient: McpRequester + 'static {
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>);
    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>);
}

impl ForegroundComposioClient for McpClient {
    fn on_notification(&self, method: &str, listener: Arc<dyn Fn(Value) + Send + Sync>) {
        McpClient::on_notification(self, method, listener);
    }

    fn on_close(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        McpClient::on_close(self, listener);
    }
}

/// Inputs to [`with_foreground_composio_settings_client_core`].
pub struct ForegroundComposioSettingsClientInput<Client: ForegroundComposioClient, T: Send + 'static> {
    pub server: McpServer,
    pub signal: AbortSignal,
    pub lease: McpConfigurationLease,
    pub attempts: Arc<GenerationBoundConnectionAttempts<Client>>,
    pub configured: Arc<dyn Fn() -> BoxFuture<'static, Result<Option<McpServer>, String>> + Send + Sync>,
    pub create: Box<dyn FnOnce() -> Client + Send>,
    pub resolve_auth: Arc<
        dyn Fn(McpServer, Arc<dyn Fn() -> bool + Send + Sync>) -> BoxFuture<'static, Result<McpServer, String>>
            + Send
            + Sync,
    >,
    pub connect: Arc<
        dyn Fn(
                Arc<Client>,
                McpServer,
                AbortSignal,
                Arc<dyn Fn() -> bool + Send + Sync>,
            ) -> BoxFuture<'static, Result<(), String>>
            + Send
            + Sync,
    >,
    pub close: Arc<dyn Fn(Arc<Client>) -> BoxFuture<'static, ()> + Send + Sync>,
    pub operation:
        Box<dyn FnOnce(Arc<dyn ForegroundComposioSettingsClientPort>) -> BoxFuture<'static, Result<T, String>> + Send>,
}

#[derive(Default)]
struct LivePortState {
    guard: Option<McpToolCallGuard>,
    listed: Vec<Value>,
    metadata: Vec<BotMcpRemoteTool>,
    calendar: Option<Arc<VerifiedCalendarContract>>,
    calendar_schemas: Option<Value>,
    /// Moves with every listing and metadata call, so it names one set of checked schemas.
    calendar_epoch: u64,
}

struct DisposableSettingsPort<Client: ForegroundComposioClient> {
    client: Arc<Client>,
    signal: AbortSignal,
    current: CheckFn,
    active: ConnectionCheck,
    inventory_version: Arc<AtomicU64>,
    state: Arc<Mutex<LivePortState>>,
}

fn locked(state: &Mutex<LivePortState>) -> MutexGuard<'_, LivePortState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text(error: McpError) -> String {
    error.message().to_owned()
}

/// `parseMcpCallToolResult`, keeping every field of the reply.
fn checked_call_result(reply: Value) -> Result<Value, McpError> {
    parse_mcp_call_tool_result(&reply)?;
    Ok(match reply {
        Value::Object(mut fields) => {
            if !fields.contains_key("content") {
                fields.insert("content", Value::Array(Vec::new()));
            }
            Value::Object(fields)
        }
        other => other,
    })
}

impl<Client: ForegroundComposioClient> DisposableSettingsPort<Client> {
    async fn check(&self) -> Result<(), String> {
        run_check(&self.current).await?;
        (self.active)().map_err(text)
    }

    /// One `tools/call` request behind `guard`, checked again as it is sent.
    async fn request(&self, guard: &McpToolCallGuard, name: &str, arguments: Value) -> Result<Value, McpError> {
        let mut params = Object::new();
        params.insert("name", Value::from(name));
        params.insert("arguments", arguments);
        let (sending, tool) = (guard.clone(), name.to_owned());
        let abort = self.signal.for_mcp();
        let options = CallOptions {
            timeout_ms: Some(CALL_TIMEOUT_MS),
            signal: Some(abort.signal.clone()),
            on_progress: None,
            before_send: Some(Arc::new(move || sending.assert_callable(&tool))),
        };
        self.client.request("tools/call", Some(Value::Object(params)), options).await
    }

    /// The guard for one Calendar read: the metadata, schemas and connection it was admitted with.
    fn read_guard(
        &self,
        listed: &[Value],
        call_guard: McpToolCallGuard,
        epoch: u64,
    ) -> Result<McpToolCallGuard, McpError> {
        let (active, state) = (self.active.clone(), self.state.clone());
        let current: ConnectionCheck = Arc::new(move || {
            active()?;
            if locked(&state).calendar_epoch != epoch {
                return Err(McpError::io("Calendar's current read schemas changed."));
            }
            call_guard.assert_callable(EXECUTE)
        });
        create_mcp_tool_call_guard(listed, Some(current))
    }

    async fn read_calendar_observed(
        &self,
        read: &ComposioCalendarRead,
        session_id: Option<&str>,
        observed: &mut ObservedRead,
    ) -> Result<Value, CalendarCallError> {
        self.check().await.map_err(CalendarCallError::plain)?;
        let (calendar, call_guard, listed, epoch) = {
            let mut state = locked(&self.state);
            let (Some(guard), Some(schemas)) = (state.guard.clone(), state.calendar_schemas.as_ref()) else {
                return Err(CalendarCallError::plain(SCHEMAS_UNVERIFIED));
            };
            // Compiled only for the explicit typed read, from schemas this same client returned. A
            // caller cannot supply a schema or a saved proof.
            let calendar = match &state.calendar {
                Some(calendar) => calendar.clone(),
                None => Arc::new(
                    verify_calendar_contract(&state.metadata, schemas, None).map_err(CalendarCallError::contract)?,
                ),
            };
            state.calendar = Some(calendar.clone());
            (calendar, guard, state.listed.clone(), state.calendar_epoch)
        };
        let arguments = calendar.request(read, session_id).map_err(CalendarCallError::contract)?;
        let guard = self.read_guard(&listed, call_guard, epoch)?;
        self.check().await.map_err(CalendarCallError::plain)?;
        guard.assert_callable(EXECUTE)?;

        observed.stage = "send";
        let reply = self.request(&guard, EXECUTE, arguments).await?;
        observed.stage = "reply";
        observed.reply = Some(reply.clone());
        let result = checked_call_result(reply)?;

        observed.stage = "validation";
        observed.validation = Some("mcp");
        guard.validate_result(EXECUTE, &result, McpOutputSchemaMode::Strict)?;
        run_check(&self.current).await.map_err(CalendarCallError::plain)?;
        guard.assert_callable(EXECUTE)?;
        observed.validation = Some("calendar");
        calendar.executor_response(&result).map_err(CalendarCallError::contract)?;
        Ok(result)
    }
}

/// How far one Calendar read got, for its private failure facts.
struct ObservedRead {
    stage: &'static str,
    reply: Option<Value>,
    validation: Option<&'static str>,
}

fn names_calendar_schemas(args: &Value) -> bool {
    args.get("tool_slugs").and_then(Value::as_array).is_some_and(|slugs| {
        slugs.len() == CALENDAR_SCHEMA_SLUGS.len()
            && CALENDAR_SCHEMA_SLUGS.iter().all(|slug| slugs.iter().any(|named| named.as_str() == Some(*slug)))
    })
}

#[async_trait]
impl<Client: ForegroundComposioClient> ForegroundComposioSettingsClientPort for DisposableSettingsPort<Client> {
    async fn assert_current(&self) -> Result<(), String> {
        self.check().await
    }

    async fn list(&self) -> Result<Vec<BotMcpRemoteTool>, String> {
        self.check().await?;
        {
            let mut state = locked(&self.state);
            *state = LivePortState { calendar_epoch: state.calendar_epoch + 1, ..LivePortState::default() };
        }
        let version = self.inventory_version.load(Ordering::SeqCst);
        let (active, versions) = (self.active.clone(), self.inventory_version.clone());
        let inventory_current: ConnectionCheck = Arc::new(move || {
            active()?;
            if versions.load(Ordering::SeqCst) != version {
                return Err(McpError::io(METADATA_CHANGED));
            }
            Ok(())
        });
        let listed = list_composio_watch_inventory(self.client.as_ref(), &self.signal, inventory_current.clone()).await;
        let listed = listed.map_err(text)?;
        run_check(&self.current).await?;
        inventory_current().map_err(text)?;
        let guard = create_mcp_tool_call_guard(&listed, Some(inventory_current)).map_err(text)?;
        let tools = listed.iter().map(|tool| aiden_json::from_value(tool.clone())).collect::<Result<Vec<_>, _>>();
        let tools: Vec<BotMcpRemoteTool> = tools.map_err(|error| error.to_string())?;
        let mut state = locked(&self.state);
        state.guard = Some(guard);
        state.metadata.clone_from(&tools);
        state.listed = listed;
        Ok(tools)
    }

    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        if name != "COMPOSIO_SEARCH_TOOLS" && name != "COMPOSIO_GET_TOOL_SCHEMAS" {
            return Err("Unsupported Composio inspection operation.".to_owned());
        }
        let epoch = {
            let mut state = locked(&self.state);
            state.calendar = None;
            state.calendar_schemas = None;
            state.calendar_epoch += 1;
            state.calendar_epoch
        };
        self.check().await?;
        let guard = locked(&self.state).guard.clone();
        let guard = guard.ok_or_else(|| "Composio inspection metadata was not checked.".to_owned())?;
        guard.assert_callable(name).map_err(text)?;
        let reply = self.request(&guard, name, args.clone()).await.map_err(text)?;
        let result = checked_call_result(reply).map_err(text)?;
        guard.validate_result(name, &result, McpOutputSchemaMode::Strict).map_err(text)?;
        self.check().await?;
        let mut state = locked(&self.state);
        if state.calendar_epoch != epoch {
            return Err(METADATA_CHANGED.to_owned());
        }
        if name == "COMPOSIO_GET_TOOL_SCHEMAS" && names_calendar_schemas(&args) {
            // Retain only this actual reply; metadata inspection itself must not require an
            // executable Calendar contract.
            state.calendar_schemas = bounded_calendar_contract_json(&result).ok();
        }
        Ok(result)
    }

    async fn read_calendar(
        &self,
        read: &ComposioCalendarRead,
        session_id: Option<&str>,
    ) -> Result<Value, CalendarCallError> {
        let mut observed = ObservedRead { stage: "admission", reply: None, validation: None };
        self.read_calendar_observed(read, session_id, &mut observed).await.map_err(|error| {
            record_composio_calendar_read_failure(&error, observed.stage, observed.reply.as_ref(), observed.validation)
        })
    }
}

/// `withForegroundComposioSettingsClientCore`.
pub async fn with_foreground_composio_settings_client_core<Client, T>(
    input: ForegroundComposioSettingsClientInput<Client, T>,
) -> Result<T, String>
where
    Client: ForegroundComposioClient,
    T: Send + 'static,
{
    let Some(lifetime) = bot_connector_foreground_lifetime() else {
        return Err("Composio inspection needs its explicit foreground Settings allowance.".to_owned());
    };
    if bot_connector_inventory_server().as_deref() != Some(input.server.id.as_str()) || !eligible(&input.server) {
        return Err("Composio inspection needs its explicit foreground Settings allowance.".to_owned());
    }
    let server = input.server.clone();
    let expected = mcp_runtime_connection_snapshot(&server);
    let generation = input.attempts.generation(&server.id);

    let lease_abort = AbortSignal::new();
    {
        let la = lease_abort.clone();
        input.lease.signal.on_abort(move || la.abort("MCP server configuration changed."));
    }
    let signal = AbortSignal::any(&[input.signal.clone(), lifetime.signal.clone(), lease_abort]);

    let sync_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync> = {
        let signal = signal.clone();
        let lease = input.lease.clone();
        let attempts = input.attempts.clone();
        let server_id = server.id.clone();
        Arc::new(move || {
            signal.check()?;
            lease.assert_current()?;
            if attempts.generation(&server_id) != generation {
                return Err(CONNECTION_CHANGED.to_owned());
            }
            Ok(())
        })
    };

    let current_async: CheckFn = {
        let sync_current = sync_current.clone();
        let lifetime = lifetime.clone();
        let configured = input.configured.clone();
        Arc::new(move || {
            let sync_current = sync_current.clone();
            let lifetime = lifetime.clone();
            let configured = configured.clone();
            let expected = expected.clone();
            Box::pin(async move {
                sync_current()?;
                run_check(&lifetime.assert_current).await?;
                sync_current()?;
                let saved = configured().await?;
                sync_current()?;
                let unchanged = saved.is_some_and(|saved| {
                    eligible(&saved)
                        && same_mcp_runtime_connection(Some(&expected), Some(&mcp_runtime_connection_snapshot(&saved)))
                });
                if !unchanged {
                    return Err("The saved Composio service allowance changed.".to_owned());
                }
                run_check(&lifetime.assert_current).await?;
                sync_current()
            })
        })
    };

    (current_async)().await?;

    let active_client: Arc<Mutex<Option<Arc<Client>>>> = Arc::new(Mutex::new(None));
    let closed_flag = Arc::new(AtomicBool::new(false));
    let inventory_version = Arc::new(AtomicU64::new(0));

    // Spawn abort watcher that closes the active client immediately on signal abort
    let abort_watcher = {
        let signal = signal.clone();
        let active_client = active_client.clone();
        let close_fn = input.close.clone();
        tokio::spawn(async move {
            signal.cancelled().await;
            let client = active_client.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(client) = client {
                close_fn(client).await;
            }
        })
    };
    // Dropping this run stops the watcher too; the attempt closes its client by itself.
    let _watching = Defer::new(move || abort_watcher.abort());

    let create_fn = input.create;
    let resolve_auth = input.resolve_auth;
    let connect_fn = input.connect;
    let close_fn = input.close;
    let operation = input.operation;

    let closed_for_create = closed_flag.clone();
    let inv_for_create = inventory_version.clone();
    let active_for_connect = active_client.clone();

    let server_for_connect = server.clone();
    let current_for_connect = current_async.clone();
    let sync_for_connect = sync_current.clone();
    let signal_for_connect = signal.clone();

    let current_for_use = current_async.clone();
    let sync_for_use = sync_current.clone();
    let closed_for_use = closed_flag.clone();
    let inv_for_use = inventory_version.clone();
    let signal_for_use = signal.clone();

    input
        .attempts
        .run::<T, String>(
            &server.id,
            generation,
            move || {
                let client = create_fn();
                let cf = closed_for_create.clone();
                client.on_close(Arc::new(move || {
                    cf.store(true, Ordering::SeqCst);
                }));
                let iv = inv_for_create.clone();
                client.on_notification(
                    MCP_TOOL_LIST_CHANGED,
                    Arc::new(move |_| {
                        iv.fetch_add(1, Ordering::SeqCst);
                    }),
                );
                client
            },
            move |client: Arc<Client>, connection_current: Current| {
                *active_for_connect.lock().unwrap_or_else(PoisonError::into_inner) = Some(client.clone());
                Box::pin(async move {
                    (current_for_connect)().await?;
                    if !connection_current() {
                        return Err(CONNECTION_CHANGED.to_owned());
                    }
                    let active_bool: Arc<dyn Fn() -> bool + Send + Sync> = {
                        let sync_c = sync_for_connect.clone();
                        let conn_c = connection_current.clone();
                        Arc::new(move || sync_c().is_ok() && conn_c())
                    };
                    let resolved = resolve_auth(server_for_connect, active_bool.clone()).await?;
                    (current_for_connect)().await?;
                    if !active_bool() || !eligible(&resolved) {
                        return Err(CONNECTION_CHANGED.to_owned());
                    }
                    connect_fn(client, resolved, signal_for_connect, active_bool.clone()).await?;
                    (current_for_connect)().await?;
                    if !active_bool() {
                        return Err(CONNECTION_CHANGED.to_owned());
                    }
                    Ok(())
                })
            },
            move |client: Arc<Client>, connection_current: Current| {
                Box::pin(async move {
                    let active: ConnectionCheck = Arc::new(move || {
                        sync_for_use().map_err(McpError::io)?;
                        if closed_for_use.load(Ordering::SeqCst) || !connection_current() {
                            return Err(McpError::io("Composio inspection connection ended."));
                        }
                        Ok(())
                    });
                    run_check(&current_for_use).await?;
                    active().map_err(text)?;
                    let port: Arc<dyn ForegroundComposioSettingsClientPort> = Arc::new(DisposableSettingsPort {
                        client,
                        signal: signal_for_use,
                        current: current_for_use.clone(),
                        active: active.clone(),
                        inventory_version: inv_for_use,
                        state: Arc::default(),
                    });
                    let out = operation(port).await?;
                    (current_for_use)().await?;
                    active().map_err(text)?;
                    Ok(out)
                })
            },
            move |client| close_fn(client),
        )
        .await
}

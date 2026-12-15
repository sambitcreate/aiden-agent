//! Existing-live-client host boundary for Composio Calendar
//! (`main/services/bot-routine-events/composio-calendar-host.ts`).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_bots::mcp_inventory::{BotMcpRemoteTool, bot_composio_service_descriptor};
use aiden_bots::runtime_authority::{BotRuntimeConnectionAuthority, BotRuntimeMcpToolAuthority};
use aiden_bots::tool_authority::bot_mcp_live_tool_matches_grant;
use aiden_composio::service_tool::COMPOSIO_SERVICE_TOOL_NAME;
use aiden_json::Value;
use aiden_mcp::server::McpServer;
use async_trait::async_trait;
use tokio::sync::OnceCell;

use crate::composio_calendar_contract::{
    VerifiedCalendarContract, build_calendar_schemas_request, build_calendar_search_request, verify_calendar_contract,
};
use crate::composio_calendar_host_port::{ComposioCalendarHostTransport, ComposioCalendarTransportContext};
use crate::connector_operation::{
    AdmittedSource, BotConnectorMcpClientPort, ClientAction, ClientOutput, GuardSlot, HostCheck, HostResult,
    OwnedLease, authorize_source, bot_active, client_output, plain_check, run_connector_operation,
};
use crate::connector_source_admission::{BotConnectorSourceAdmission, BotRuntimeAuthorityAdmission};
use crate::connector_types::{
    BotConnectorWatchError, ComposioCalendarContract, ComposioCalendarWatchBinding, Refusals,
    valid_composio_calendar_contract,
};
use crate::connector_watch_composio::{
    ComposioCalendarDiscoveryPort, ComposioCalendarRead, ComposioCalendarReadPort,
    build_composio_calendar_executor_request, discover_composio_calendar_sources,
};
use crate::connector_watch_imcp::js_iso_string;
use crate::runtime_scope::{CheckFn, MetadataRenewal, run_check, run_metadata_renewal};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoundedBounds, BoxFuture, copy_bounded, json_bytes};

const OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
const REPLY_BOUNDS: BoundedBounds = BoundedBounds::new(20_000, 20, 256 * 1024);
const TOTAL_BYTES: i64 = 1024 * 1024;

/// Ports behind [`ComposioCalendarHost`].
pub trait ComposioCalendarHostPorts: Send + Sync + 'static {
    fn transport(&self) -> Option<Arc<dyn ComposioCalendarHostTransport>>;
    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>>;
    fn preflight(&self, bot_id: String, server: McpServer, signal: AbortSignal) -> BoxFuture<'static, HostResult<()>>;
    fn admit(&self, bot_id: String, server_id: String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>>;
    fn connection(
        &self,
        admission: BotConnectorSourceAdmission,
        server_id: String,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        foreground: bool,
    ) -> BoxFuture<'static, HostResult<BotRuntimeConnectionAuthority>>;
    fn with_client(
        &self,
        server: McpServer,
        signal: AbortSignal,
        foreground: bool,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>>;
    fn is_paused(&self, bot_id: String) -> BoxFuture<'static, HostResult<bool>>;
    fn now(&self) -> i64;
}

/// `createComposioCalendarHost`.
pub fn create_composio_calendar_host<P: ComposioCalendarHostPorts>(ports: P) -> ComposioCalendarHost<P> {
    ComposioCalendarHost { ports: Arc::new(ports) }
}

/// The existing-live-client host boundary.
pub struct ComposioCalendarHost<P: ComposioCalendarHostPorts> {
    ports: Arc<P>,
}

impl<P: ComposioCalendarHostPorts> Clone for ComposioCalendarHost<P> {
    fn clone(&self) -> Self {
        Self { ports: self.ports.clone() }
    }
}

/// An admission the caller owns and keeps.
enum ExistingAdmission {
    Task(BotRuntimeAuthorityAdmission),
    Source(BotConnectorSourceAdmission),
}

/// One operation's request.
struct OperationInput {
    bot_id: String,
    server_id: String,
    binding: Option<ComposioCalendarWatchBinding>,
    signal: AbortSignal,
    foreground: Option<CheckFn>,
    existing: Option<ExistingAdmission>,
    capture: Option<GuardSlot>,
}

impl OperationInput {
    fn watch(bot_id: &str, binding: &ComposioCalendarWatchBinding, signal: AbortSignal) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            server_id: binding.server_id.clone(),
            binding: Some(binding.clone()),
            signal,
            foreground: None,
            existing: None,
            capture: None,
        }
    }
}

/// What an operation's action works with.
struct CalendarSession {
    port: Arc<dyn ComposioCalendarReadPort>,
    context: ComposioCalendarTransportContext,
    grant: BotRuntimeConnectionAuthority,
    service: BotRuntimeMcpToolAuthority,
    contract: ComposioCalendarContract,
}

fn fail<T>(message: &str) -> HostResult<T> {
    Err(BotConnectorWatchError::unavailable(message))
}

/// A task's own lease as a source admission. The task still releases it.
fn borrowed(task: &BotRuntimeAuthorityAdmission, server_id: &str) -> HostResult<BotConnectorSourceAdmission> {
    let Some(selected) = task.connections.iter().find(|row| row.source_id == server_id).cloned() else {
        return fail("This task has no current allowance for its accepted Calendar connection.");
    };
    let revalidate = task.clone();
    Ok(BotConnectorSourceAdmission::new(task.signal.clone()).with_connection(Some(selected)).with_revalidate(
        move || {
            let task = revalidate.clone();
            Box::pin(async move { task.revalidate_before_effect().await })
        },
    ))
}

impl<P: ComposioCalendarHostPorts> ComposioCalendarHost<P> {
    /// Whether the trusted host transport is installed.
    pub fn available(&self) -> bool {
        self.ports.transport().is_some()
    }

    async fn operation<T: Send + 'static>(
        &self,
        input: OperationInput,
        action: impl FnOnce(CalendarSession) -> BoxFuture<'static, Result<T, String>> + Send + 'static,
    ) -> HostResult<T> {
        let Some(transport) = self.ports.transport() else {
            return fail("Calendar watches await the verified exact-account Composio read transport.");
        };
        let OperationInput { bot_id, server_id, binding, signal, foreground, existing, capture } = input;
        let whole = AbortSignal::any(&[signal, AbortSignal::timeout(OPERATION_TIMEOUT)]);
        let lease = OwnedLease::default();
        let refusals = Refusals::default();
        let is_foreground = foreground.is_some();
        let active = {
            let (ports, bot_id) = (self.ports.clone(), bot_id.clone());
            bot_active(whole.clone(), move || ports.is_paused(bot_id.clone()), foreground)
        };
        let scope = is_foreground.then(|| active.clone());
        let work = {
            let (ports, lease, whole, server_id) =
                (self.ports.clone(), lease.clone(), whole.clone(), server_id.clone());
            let kept = refusals.clone();
            async move {
                active().await?;
                let server = ports.server(server_id.clone()).await?;
                active().await?;
                ports.preflight(bot_id.clone(), server.clone(), whole.clone()).await?;
                active().await?;
                let held = match existing {
                    Some(ExistingAdmission::Task(task)) => borrowed(&task, &server_id)?,
                    Some(ExistingAdmission::Source(source)) => source,
                    None => {
                        let admitted = ports.admit(bot_id.clone(), server_id.clone()).await?;
                        lease.hold(&admitted);
                        admitted
                    }
                };
                let combined = AbortSignal::any(&[whole, held.signal.clone()]);
                let recheck: HostCheck = {
                    let (ports, server_id, server) = (ports.clone(), server_id.clone(), server.clone());
                    let combined = combined.clone();
                    Arc::new(move || {
                        let saved = ports.server(server_id.clone());
                        let (ports, bot_id) = (ports.clone(), bot_id.clone());
                        let (server, combined) = (server.clone(), combined.clone());
                        Box::pin(async move {
                            saved.await?;
                            ports.preflight(bot_id, server, combined).await
                        })
                    })
                };
                let source = AdmittedSource { signal: combined.clone(), held, active, recheck, refusals: kept };
                source.current().await?;
                let client_ports = ports.clone();
                let use_client: ClientAction = Box::new(move |raw| {
                    Box::pin(async move {
                        let opened = Opened { source, raw, server_id, binding, foreground: is_foreground };
                        let session = opened.session(client_ports.as_ref(), transport, capture).await?;
                        let value = action(session).await?;
                        Ok(Box::new(value) as ClientOutput)
                    })
                });
                client_output(ports.with_client(server, combined, is_foreground, use_client).await?)
            }
        };
        run_connector_operation(&server_id, &whole, scope, &lease, &refusals, work).await
    }

    /// `withPort`.
    pub async fn with_port<T: Send + 'static>(
        &self,
        bot_id: &str,
        binding: &ComposioCalendarWatchBinding,
        signal: AbortSignal,
        action: Box<dyn FnOnce(Arc<dyn ComposioCalendarReadPort>) -> BoxFuture<'static, Result<T, String>> + Send>,
    ) -> HostResult<T> {
        self.operation(OperationInput::watch(bot_id, binding, signal), move |session| action(session.port)).await
    }

    /// `discover`.
    pub async fn discover(
        &self,
        bot_id: &str,
        server_id: &str,
        signal: AbortSignal,
        assert_active: CheckFn,
    ) -> HostResult<Vec<ComposioCalendarWatchBinding>> {
        let input = OperationInput {
            bot_id: bot_id.to_owned(),
            server_id: server_id.to_owned(),
            binding: None,
            signal,
            foreground: Some(assert_active),
            existing: None,
            capture: None,
        };
        let server_id = server_id.to_owned();
        let discover = move |session: CalendarSession| -> BoxFuture<'static, Result<Vec<_>, String>> {
            Box::pin(async move {
                let CalendarSession { port, context, grant, service, contract } = session;
                let signal = context.signal.clone();
                let discovery = DiscoveryPort { port, context };
                let sources = discover_composio_calendar_sources(&discovery, &signal, None).await?;
                let bindings = sources.into_iter().map(|source| ComposioCalendarWatchBinding {
                    adapter: "composio-calendar-v1".to_owned(),
                    server_id: server_id.clone(),
                    connection: grant.clone(),
                    tools: vec![service.clone()],
                    labels: source.labels,
                    account_id: source.account_id,
                    calendar_id: source.calendar_id,
                    contract: contract.clone(),
                });
                Ok(bindings.collect())
            })
        };
        self.operation(input, discover).await
    }

    /// `authorize`.
    pub async fn authorize(
        &self,
        bot_id: &str,
        binding: &ComposioCalendarWatchBinding,
        signal: AbortSignal,
    ) -> HostResult<BotConnectorSourceAdmission> {
        let admit = self.ports.admit(bot_id.to_owned(), binding.server_id.clone());
        let (host, bot_id, binding) = (self.clone(), bot_id.to_owned(), binding.clone());
        let validate = Arc::new(move |held, slot| -> BoxFuture<'static, HostResult<()>> {
            let host = host.clone();
            let input = OperationInput {
                existing: Some(ExistingAdmission::Source(held)),
                capture: Some(slot),
                ..OperationInput::watch(&bot_id, &binding, signal.clone())
            };
            Box::pin(async move { host.operation(input, |_session| Box::pin(std::future::ready(Ok(())))).await })
        });
        authorize_source(admit, validate).await
    }

    /// `validate`.
    pub async fn validate(
        &self,
        bot_id: &str,
        binding: &ComposioCalendarWatchBinding,
        signal: AbortSignal,
        existing: Option<BotRuntimeAuthorityAdmission>,
    ) -> HostResult<()> {
        let now = self.ports.now();
        let read = ComposioCalendarRead::ListEvents {
            account_id: binding.account_id.clone(),
            calendar_id: binding.calendar_id.clone(),
            time_min: js_iso_string(now),
            time_max: js_iso_string(now + 15 * 60_000),
            timezone: "UTC".to_owned(),
            page_token: None,
        };
        let input = OperationInput {
            existing: existing.map(ExistingAdmission::Task),
            ..OperationInput::watch(bot_id, binding, signal.clone())
        };
        let check = move |session: CalendarSession| -> BoxFuture<'static, Result<(), String>> {
            Box::pin(async move { session.port.assert_current(&read, &signal).await })
        };
        self.operation(input, check).await
    }
}

/// An admitted source and its live client.
struct Opened {
    source: AdmittedSource,
    raw: Arc<dyn BotConnectorMcpClientPort>,
    server_id: String,
    binding: Option<ComposioCalendarWatchBinding>,
    foreground: bool,
}

impl Opened {
    async fn session(
        self,
        ports: &impl ComposioCalendarHostPorts,
        transport: Arc<dyn ComposioCalendarHostTransport>,
        capture: Option<GuardSlot>,
    ) -> HostResult<CalendarSession> {
        let Self { source, raw, server_id, binding, foreground } = self;
        source.current().await?;
        let grant = ports.connection(source.held.clone(), server_id.clone(), raw.clone(), foreground).await?;
        let descriptor = bot_composio_service_descriptor();
        let service = grant.tools.iter().find(|tool| tool.name == COMPOSIO_SERVICE_TOOL_NAME).cloned();
        let service = service.filter(|service| bot_mcp_live_tool_matches_grant(service, Some(&descriptor)));
        let Some(service) = service.filter(|_| binding.as_ref().is_none_or(|binding| binding.connection == grant))
        else {
            return fail("This Calendar source's Composio allowance changed. Choose its source again.");
        };
        let current = source.current_check();
        let renewal = MetadataRenewal::new(server_id, source.signal.clone(), plain_check(&current, &source.refusals));
        let metadata = run_metadata_renewal(renewal, async { raw.list(None).await }).await?;
        source.current().await?;
        let expected = binding.as_ref().map(|binding| binding.contract.clone());
        let reads = Arc::new(AdmittedReads {
            source: source.clone(),
            raw: raw.clone(),
            metadata,
            expected: expected.clone(),
            foreground,
            total: Mutex::default(),
            accounts: OnceCell::new(),
            state: Mutex::default(),
        });
        let context = reads.context();
        let prepared = transport.prepare(&context, expected.as_ref()).await?;
        source.current().await?;
        if !valid_composio_calendar_contract(&prepared.contract)
            || expected.is_some_and(|expected| expected != prepared.contract)
        {
            return fail("The verified Calendar schemas changed. Choose its source again.");
        }
        if let Some(slot) = capture {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(source.guard(raw));
        }
        let port = Arc::new(HostReadPort { prepared: prepared.port, reads, binding });
        Ok(CalendarSession { port, context, grant, service, contract: prepared.contract })
    }
}

/// The one read an operation has admitted at a time, and the schemas it was checked with.
#[derive(Default)]
struct ReadState {
    active: Option<ComposioCalendarRead>,
    consumed: bool,
    verified: Option<VerifiedCalendarContract>,
}

/// The fixed metadata, schema and read calls the transport can make on one admitted client.
struct AdmittedReads {
    source: AdmittedSource,
    raw: Arc<dyn BotConnectorMcpClientPort>,
    metadata: Vec<BotMcpRemoteTool>,
    expected: Option<ComposioCalendarContract>,
    foreground: bool,
    total: Mutex<i64>,
    accounts: OnceCell<Result<Value, String>>,
    state: Mutex<ReadState>,
}

impl AdmittedReads {
    fn state(&self) -> MutexGuard<'_, ReadState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn current(&self) -> Result<(), String> {
        self.source.assert_current().await
    }

    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        self.current().await?;
        let result = self.raw.call(name, args).await?;
        self.current().await?;
        let Some(safe) = copy_bounded(&result, REPLY_BOUNDS) else {
            return self.source.refuse("The Calendar response exceeded its supported bound.");
        };
        let mut total = self.total.lock().unwrap_or_else(PoisonError::into_inner);
        *total += json_bytes(&safe);
        if *total > TOTAL_BYTES {
            return self.source.refuse("The Calendar check exceeded its response budget.");
        }
        Ok(safe)
    }

    async fn schemas(&self, session_id: Option<&str>) -> Result<Value, String> {
        let args = build_calendar_schemas_request(&self.metadata, session_id).map_err(|error| error.to_string())?;
        let result = self.call("COMPOSIO_GET_TOOL_SCHEMAS", args).await?;
        let verified = verify_calendar_contract(&self.metadata, &result, self.expected.as_ref());
        self.state().verified = Some(verified.map_err(|error| error.to_string())?);
        Ok(result)
    }

    async fn current_accounts(&self) -> Result<Value, String> {
        if !self.foreground {
            return self.source.refuse("Calendar account discovery is foreground-only.");
        }
        let search = || async {
            let args = build_calendar_search_request(&self.metadata).map_err(|error| error.to_string())?;
            self.call("COMPOSIO_SEARCH_TOOLS", args).await
        };
        self.accounts.get_or_init(search).await.clone()
    }

    async fn execute(&self, read: &ComposioCalendarRead, session_id: Option<&str>) -> Result<Value, String> {
        let args = {
            let mut state = self.state();
            if state.active.as_ref() != Some(read) || state.consumed {
                return self.source.refuse("This Calendar operation has no current one-read admission.");
            }
            let Some(verified) = &state.verified else {
                return self.source.refuse("This Calendar read has no current compiled schema contract.");
            };
            let args = verified.request(read, session_id).map_err(|error| error.to_string())?;
            state.consumed = true;
            args
        };
        self.call("COMPOSIO_MULTI_EXECUTE_TOOL", args).await
    }

    fn context(self: &Arc<Self>) -> ComposioCalendarTransportContext {
        let (schemas, execute, accounts) = (self.clone(), self.clone(), self.clone());
        let metadata = self.metadata.clone();
        ComposioCalendarTransportContext {
            phase: if self.foreground { "foreground" } else { "background" }.to_owned(),
            metadata: Arc::new(move || metadata.clone()),
            signal: self.source.signal.clone(),
            assert_current: plain_check(&self.source.current_check(), &self.source.refusals),
            get_schemas: Arc::new(move |session_id| {
                let reads = schemas.clone();
                Box::pin(async move { reads.schemas(session_id.as_deref()).await })
            }),
            execute: Arc::new(move |read, session_id| {
                let reads = execute.clone();
                Box::pin(async move { reads.execute(&read, session_id.as_deref()).await })
            }),
            current_accounts: Arc::new(move || {
                let reads = accounts.clone();
                Box::pin(async move { reads.current_accounts().await })
            }),
        }
    }
}

struct HostReadPort {
    prepared: Arc<dyn ComposioCalendarReadPort>,
    reads: Arc<AdmittedReads>,
    binding: Option<ComposioCalendarWatchBinding>,
}

impl HostReadPort {
    /// A bound watch reads its one accepted account and calendar.
    fn allowed(&self, read: &ComposioCalendarRead) -> Result<(), String> {
        build_composio_calendar_executor_request(read)?;
        let Some(binding) = &self.binding else { return Ok(()) };
        let accepted = match read {
            ComposioCalendarRead::ListCalendars { .. } => false,
            ComposioCalendarRead::ListEvents { account_id, calendar_id, .. }
            | ComposioCalendarRead::GetEvent { account_id, calendar_id, .. } => {
                *account_id == binding.account_id && *calendar_id == binding.calendar_id
            }
        };
        if accepted {
            Ok(())
        } else {
            self.reads.source.refuse("This Calendar watch cannot change its accepted account or calendar.")
        }
    }
}

#[async_trait]
impl ComposioCalendarReadPort for HostReadPort {
    async fn assert_current(&self, read: &ComposioCalendarRead, call_signal: &AbortSignal) -> Result<(), String> {
        self.allowed(read)?;
        call_signal.check()?;
        self.reads.current().await?;
        self.prepared.assert_current(read, call_signal).await?;
        self.reads.current().await
    }

    async fn read(&self, read: &ComposioCalendarRead, call_signal: &AbortSignal) -> Result<Value, String> {
        self.allowed(read)?;
        call_signal.check()?;
        self.reads.current().await?;
        {
            let mut state = self.reads.state();
            if state.active.is_some() {
                return self.reads.source.refuse("Concurrent Calendar operations are unavailable.");
            }
            state.active = Some(read.clone());
            state.consumed = false;
        }
        let reads = self.reads.clone();
        let _finished = Defer::new(move || {
            let mut state = reads.state();
            state.active = None;
            state.consumed = false;
        });
        let result = self.prepared.read(read, call_signal).await?;
        if !self.reads.state().consumed {
            return self.reads.source.refuse("The Calendar transport did not perform its admitted read.");
        }
        self.reads.current().await?;
        Ok(result)
    }
}

struct DiscoveryPort {
    port: Arc<dyn ComposioCalendarReadPort>,
    context: ComposioCalendarTransportContext,
}

#[async_trait]
impl ComposioCalendarReadPort for DiscoveryPort {
    async fn assert_current(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<(), String> {
        self.port.assert_current(read, signal).await
    }

    async fn read(&self, read: &ComposioCalendarRead, signal: &AbortSignal) -> Result<Value, String> {
        self.port.read(read, signal).await
    }
}

#[async_trait]
impl ComposioCalendarDiscoveryPort for DiscoveryPort {
    async fn assert_discovery_current(&self, _signal: &AbortSignal) -> Result<(), String> {
        run_check(&self.context.assert_current).await
    }

    async fn current_accounts(&self, _signal: &AbortSignal) -> Result<Value, String> {
        (self.context.current_accounts)().await
    }
}

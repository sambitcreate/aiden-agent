//! Tasks that watch a Google Calendar (`scheduled-task-connector-main.ts`).
//!
//! The same host as a Bot's Calendar watch reads it: the trusted Composio connector, over a
//! connection the person already opened. Nothing here connects, signs in or reconnects.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bot_routine_events::composio_calendar_host::{
    ComposioCalendarHost, ComposioCalendarHostPorts, create_composio_calendar_host,
};
use aiden_bot_routine_events::composio_calendar_host_port::{
    ComposioCalendarHostTransport, composio_calendar_host_transport,
};
use aiden_bot_routine_events::composio_source_inspection::{
    BotConnectorMcpClientPort, ClientAction, ClientOutput, HostResult,
};
use aiden_bot_routine_events::connector_source_admission::{BotConnectorSourceAdmission, composio_source_connection};
use aiden_bot_routine_events::connector_types::{
    BotConnectorWatchError as HostError, ComposioCalendarWatchBinding, ConnectorWatchErrorKind,
};
use aiden_bot_routine_events::connector_watch_composio::{
    ComposioCalendarCondition, ComposioCalendarItem, ComposioCalendarSource, parse_composio_calendar_baseline,
    read_composio_calendar_watch,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_bots::runtime_authority::BotRuntimeConnectionAuthority;
use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::Clock;
use aiden_mcp::config_lease::McpConfigurationLease;
use aiden_mcp::server::McpServer;
use aiden_schedule::ScheduleStore;
use aiden_schedule::connector_discovery::ConnectorDiscoveryError;
use aiden_schedule::connector_trigger::{
    BotConnectorWatchError, CONNECTOR_READ_FAILED, CalendarWatchBaseline, ConnectorRead, ConnectorWatchBinding,
    TaskConnectorBaseline,
};
use aiden_schedule::service::ScheduleServiceCore;
use aiden_schedule::trigger::{ConnectorWatchCondition, ScheduledTaskTrigger};

use crate::bots::routine_events::{OpenConnectors, SchedulesEnabled, trusted_calendar_server};

/// The connections a calendar task reads through.
pub(super) struct CalendarConnections {
    pub(super) open: OpenConnectors,
    /// Off only where a loopback server stands in for Composio.
    pub(super) validate_preset: bool,
}

/// What a task's Calendar reads need of the app.
pub(super) struct TaskCalendarPorts {
    connections: Arc<Mutex<CalendarConnections>>,
    mcp: Arc<McpManager>,
    schedules_enabled: SchedulesEnabled,
    core: Arc<ScheduleServiceCore>,
    store: Arc<ScheduleStore>,
    clock: Arc<dyn Clock>,
    /// One signal for each connector's current configuration, however often it is read.
    configurations: Mutex<HashMap<String, (McpConfigurationLease, AbortSignal)>>,
}

impl TaskCalendarPorts {
    pub(super) fn new(
        connections: Arc<Mutex<CalendarConnections>>,
        mcp: Arc<McpManager>,
        schedules_enabled: SchedulesEnabled,
        core: Arc<ScheduleServiceCore>,
        store: Arc<ScheduleStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { connections, mcp, schedules_enabled, core, store, clock, configurations: Mutex::default() }
    }

    fn configuration(&self, server_id: &str) -> HostResult<(McpConfigurationLease, AbortSignal)> {
        let mut held = self.configurations.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(current) = held.get(server_id).filter(|(lease, _)| lease.assert_current().is_ok()) {
            return Ok(current.clone());
        }
        let lease = self.mcp.configuration_lease(server_id).map_err(HostError::unavailable)?;
        let signal = AbortSignal::new();
        let ended = signal.clone();
        lease.signal.on_abort(move || ended.abort("MCP server configuration changed."));
        held.insert(server_id.to_owned(), (lease.clone(), signal.clone()));
        Ok((lease, signal))
    }

    /// `taskMayRead`: Schedules on and, for a check, its task still on.
    async fn may_read(&self, owner: &Owner) -> HostResult<()> {
        if !(self.schedules_enabled)().await? {
            return Err(HostError::unavailable("Turn on Schedules first."));
        }
        let Owner::Task(id) = owner else { return Ok(()) };
        let task = self.store.get(id).await;
        if !task
            .is_some_and(|task| task.enabled && matches!(task.trigger, Some(ScheduledTaskTrigger::Connector { .. })))
        {
            return Err(HostError::unavailable("This task is off or no longer watches a connected app."));
        }
        Ok(())
    }
}

/// Who a read is for. The shared host carries it as text.
enum Owner {
    /// The person's Find sources step.
    Find,
    /// A task's background check.
    Task(String),
}

const FIND: &str = "find";

impl Owner {
    fn of(text: &str) -> Self {
        text.strip_prefix("task:").map_or(Self::Find, |id| Self::Task(id.to_owned()))
    }
}

/// [`TaskCalendarPorts`] as the shared host asks for them.
struct HostPorts(Arc<TaskCalendarPorts>);

impl ComposioCalendarHostPorts for HostPorts {
    fn transport(&self) -> Option<Arc<dyn ComposioCalendarHostTransport>> {
        composio_calendar_host_transport()
    }

    fn server(&self, server_id: String) -> BoxFuture<'static, HostResult<McpServer>> {
        let (open, validate_preset) = {
            let connections = self.0.connections.lock().unwrap_or_else(PoisonError::into_inner);
            (connections.open.clone(), connections.validate_preset)
        };
        let server =
            trusted_calendar_server(&open.configured_servers, &open.existing_connector, validate_preset, &server_id);
        Box::pin(std::future::ready(server))
    }

    fn preflight(&self, _owner: String, server: McpServer, signal: AbortSignal) -> BoxFuture<'static, HostResult<()>> {
        let (ports, trusted) = (Arc::clone(&self.0), self.server(server.id));
        Box::pin(async move {
            signal.check()?;
            trusted.await?;
            ports.may_read(&Owner::Find).await?;
            signal.check()?;
            Ok(())
        })
    }

    fn admit(&self, owner: String, server_id: String) -> BoxFuture<'static, HostResult<BotConnectorSourceAdmission>> {
        let ports = Arc::clone(&self.0);
        Box::pin(async move {
            let (lease, signal) = ports.configuration(&server_id)?;
            let current = {
                let (ports, lease) = (Arc::clone(&ports), lease.clone());
                move || -> BoxFuture<'static, HostResult<()>> {
                    let (ports, lease, owner) = (Arc::clone(&ports), lease.clone(), Owner::of(&owner));
                    Box::pin(async move {
                        lease.assert_current().map_err(HostError::unavailable)?;
                        ports.may_read(&owner).await?;
                        lease.assert_current().map_err(HostError::unavailable)
                    })
                }
            };
            current().await?;
            Ok(BotConnectorSourceAdmission::new(signal)
                .with_assert_current(move || lease.assert_current())
                .with_revalidate(move || {
                    let current = current();
                    Box::pin(async move { current.await.map_err(|error| error.message) })
                }))
        })
    }

    fn connection(
        &self,
        admission: BotConnectorSourceAdmission,
        server_id: String,
        raw: Arc<dyn BotConnectorMcpClientPort>,
        _foreground: bool,
    ) -> BoxFuture<'static, HostResult<BotRuntimeConnectionAuthority>> {
        Box::pin(async move {
            let fingerprint = raw.connection_fingerprint().ok_or_else(|| {
                HostError::unavailable("Find this source in the foreground to verify its current approved connection.")
            })?;
            let connection =
                composio_source_connection(&server_id, &fingerprint).map_err(HostError::capability_denied)?;
            admission.revalidate_before_effect().await.map_err(HostError::unavailable)?;
            Ok(connection)
        })
    }

    fn with_client(
        &self,
        server: McpServer,
        signal: AbortSignal,
        foreground: bool,
        action: ClientAction,
    ) -> BoxFuture<'static, HostResult<ClientOutput>> {
        let with_client = {
            let connections = self.0.connections.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(&connections.open.with_client)
        };
        with_client(server, signal, foreground, action)
    }

    /// The shared host would say "This Bot is paused."; a task says why in its own words instead.
    fn is_paused(&self, owner: String) -> BoxFuture<'static, HostResult<bool>> {
        let ports = Arc::clone(&self.0);
        Box::pin(async move {
            let Owner::Task(id) = Owner::of(&owner) else { return Ok(false) };
            if !ports.core.try_is_active() {
                return Err(HostError::unavailable("Scheduled tasks are paused."));
            }
            if !ports.store.get(&id).await.is_some_and(|task| task.enabled) {
                return Err(HostError::unavailable("This task is off."));
            }
            Ok(false)
        })
    }

    fn now(&self) -> i64 {
        self.0.clock.now_ms()
    }
}

/// The calendars a task can watch.
#[derive(Clone)]
pub(super) struct TaskCalendar {
    host: ComposioCalendarHost<HostPorts>,
    clock: Arc<dyn Clock>,
}

impl TaskCalendar {
    pub(super) fn new(ports: TaskCalendarPorts) -> Self {
        let clock = Arc::clone(&ports.clock);
        Self { host: create_composio_calendar_host(HostPorts(Arc::new(ports))), clock }
    }

    /// Whether the verified Calendar reads are installed (with the Bots, at launch).
    pub(super) fn available(&self) -> bool {
        self.host.available()
    }

    /// Find sources on one Composio connector.
    pub(super) async fn discover(
        &self,
        server_id: &str,
    ) -> Result<Vec<ConnectorWatchBinding>, ConnectorDiscoveryError> {
        let search = StopOnDrop::default();
        let still_asked = Arc::new(|| Box::pin(std::future::ready(Ok(()))) as BoxFuture<'static, _>);
        let found = self.host.discover(FIND, server_id, search.0.clone(), still_asked).await.map_err(|error| {
            if error.kind == ConnectorWatchErrorKind::Other {
                ConnectorDiscoveryError::Other
            } else {
                ConnectorDiscoveryError::Refused(BotConnectorWatchError(error.message))
            }
        })?;
        found.iter().map(|binding| same_json(binding).ok_or(ConnectorDiscoveryError::Other)).collect()
    }

    /// One background check of a task's calendar.
    pub(super) async fn read(
        &self,
        task_id: &str,
        binding: &ConnectorWatchBinding,
        condition: &ConnectorWatchCondition,
        baseline: Option<&TaskConnectorBaseline>,
    ) -> Result<ConnectorRead, BotConnectorWatchError> {
        let fail = |message: &str| Err(BotConnectorWatchError(message.to_owned()));
        let ConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } = condition else {
            return fail("This task's source doesn't match what it watches.");
        };
        if !self.available() {
            return fail("Calendar checks aren't available on this computer yet.");
        }
        let Some(exact) = same_json::<ComposioCalendarWatchBinding>(binding) else {
            return fail("This task's source doesn't match what it watches.");
        };
        // A history that can't be read starts a new one, as it does when main loads its book.
        let previous = match baseline {
            Some(TaskConnectorBaseline::Mail(_)) => {
                return fail("This task's saved Calendar history is invalid. Find its source again.");
            }
            Some(TaskConnectorBaseline::Calendar(saved)) => aiden_json::to_value(saved)
                .ok()
                .and_then(|saved| parse_composio_calendar_baseline(&saved))
                .filter(|saved| saved.account_id == exact.account_id && saved.calendar_id == exact.calendar_id),
            None => None,
        };
        let source = ComposioCalendarSource {
            account_id: exact.account_id.clone(),
            calendar_id: exact.calendar_id.clone(),
            labels: exact.labels.clone(),
        };
        let condition = ComposioCalendarCondition {
            look_ahead_minutes: i64::from(*look_ahead_minutes),
            timezone: timezone.clone(),
        };
        let check = StopOnDrop::default();
        let (clock, held) = (Arc::clone(&self.clock), check.0.clone());
        let read = self
            .host
            .with_port(
                &format!("task:{task_id}"),
                &exact,
                check.0.clone(),
                Box::new(move |port| {
                    Box::pin(async move {
                        let now = clock.now_ms();
                        read_composio_calendar_watch(
                            &source,
                            &condition,
                            previous.as_ref(),
                            port.as_ref(),
                            now,
                            &held,
                            None,
                        )
                        .await
                    })
                }),
            )
            .await
            .map_err(|error| {
                let generic = error.kind == ConnectorWatchErrorKind::Other;
                BotConnectorWatchError(if generic { CONNECTOR_READ_FAILED.to_owned() } else { error.message })
            })?;
        let Some(baseline) = same_json::<CalendarWatchBaseline>(&read.baseline) else {
            return fail(CONNECTOR_READ_FAILED);
        };
        Ok(ConnectorRead {
            items: read.items.iter().map(ComposioCalendarItem::as_watch_item).collect(),
            baseline: TaskConnectorBaseline::Calendar(baseline),
            changes: read.changes,
        })
    }
}

/// Ends the work of a search or check that nobody waits for any more: the person closed the task's
/// editor, or the check ran past its limit.
#[derive(Default)]
struct StopOnDrop(AbortSignal);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.abort("This check ended.");
    }
}

/// The task's book and the Calendar host each have a type for the same stored shape.
fn same_json<T: serde::de::DeserializeOwned>(value: &impl serde::Serialize) -> Option<T> {
    serde_json::to_value(value).and_then(serde_json::from_value).ok()
}

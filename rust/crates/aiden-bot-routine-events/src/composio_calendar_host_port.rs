//! Trusted Code composition boundary for the Calendar host transport
//! (`main/services/bot-routine-events/composio-calendar-host-port.ts`).

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::Value;
use async_trait::async_trait;

use crate::connector_watch_composio::{ComposioCalendarRead, ComposioCalendarReadPort};
use crate::runtime_scope::CheckFn;
use crate::util::{AbortSignal, BoxFuture};

pub use crate::connector_types::{CalendarReadSchemaHashes, ComposioCalendarContract};

pub type HostMetadataFn = Arc<dyn Fn() -> Vec<BotMcpRemoteTool> + Send + Sync>;
pub type HostSchemasFn = Arc<dyn Fn(Option<String>) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;
pub type HostExecuteFn =
    Arc<dyn Fn(ComposioCalendarRead, Option<String>) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;
pub type HostAccountsFn = Arc<dyn Fn() -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;

/// `ComposioCalendarTransportContext`.
#[derive(Clone)]
pub struct ComposioCalendarTransportContext {
    pub phase: String,
    /// The admitted client's tools, read again at every schema check.
    pub metadata: HostMetadataFn,
    pub signal: AbortSignal,
    pub assert_current: CheckFn,
    pub get_schemas: HostSchemasFn,
    pub execute: HostExecuteFn,
    pub current_accounts: HostAccountsFn,
}

/// Result of [`ComposioCalendarHostTransport::prepare`].
pub struct PreparedComposioCalendarTransport {
    pub contract: ComposioCalendarContract,
    pub port: Arc<dyn ComposioCalendarReadPort>,
}

/// `ComposioCalendarHostTransport`.
#[async_trait]
pub trait ComposioCalendarHostTransport: Send + Sync {
    async fn prepare(
        &self,
        context: &ComposioCalendarTransportContext,
        expected: Option<&ComposioCalendarContract>,
    ) -> Result<PreparedComposioCalendarTransport, String>;
}

fn installed_slot() -> &'static Mutex<Option<(usize, Arc<dyn ComposioCalendarHostTransport>)>> {
    static INSTALLED: OnceLock<Mutex<Option<(usize, Arc<dyn ComposioCalendarHostTransport>)>>> = OnceLock::new();
    INSTALLED.get_or_init(|| Mutex::new(None))
}

/// `installComposioCalendarHostTransport`.
pub fn install_composio_calendar_host_transport(
    transport: Arc<dyn ComposioCalendarHostTransport>,
) -> Result<(), String> {
    let mut installed = installed_slot().lock().unwrap_or_else(PoisonError::into_inner);
    let pointer = Arc::as_ptr(&transport) as *const () as usize;
    if let Some((existing_pointer, _)) = installed.as_ref()
        && *existing_pointer != pointer
    {
        return Err("The Calendar host transport is already installed.".to_owned());
    }
    *installed = Some((pointer, transport));
    Ok(())
}

/// `composioCalendarHostTransport`.
pub fn composio_calendar_host_transport() -> Option<Arc<dyn ComposioCalendarHostTransport>> {
    installed_slot().lock().unwrap_or_else(PoisonError::into_inner).as_ref().map(|(_, transport)| transport.clone())
}

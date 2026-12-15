//! Electron startup installation of the lazy Calendar host transport
//! (`main/services/bot-routine-events/connector-watch-startup.ts`).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::composio_calendar_host_port::install_composio_calendar_host_transport;
use crate::composio_calendar_transport::create_composio_calendar_transport;

static INSTALLED: AtomicBool = AtomicBool::new(false);

/// `installElectronConnectorWatchTransport`.
pub fn install_electron_connector_watch_transport(supported: bool) -> Result<(), String> {
    if !supported || INSTALLED.load(Ordering::SeqCst) {
        return Ok(());
    }
    install_composio_calendar_host_transport(create_composio_calendar_transport())?;
    INSTALLED.store(true, Ordering::SeqCst);
    Ok(())
}

/// `electronConnectorWatchRemotePorts`.
pub fn electron_connector_watch_remote_ports<T>(
    bots: bool,
    load: impl FnOnce() -> Result<T, String>,
) -> Result<Option<T>, String> {
    if bots { load().map(Some) } else { Ok(None) }
}

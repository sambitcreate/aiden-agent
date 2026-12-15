//! Registered IPC inspection handler (`main/handlers/composio-watch-inspection.ts`).

use std::sync::Arc;

use aiden_json::Value;

use crate::connector_watch_composio_probe::ComposioWatchProbePublicResult;
use crate::runtime_scope::{ForegroundLifetime, check_sync};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture};

const CHANNEL: &str = "mcp:composioWatch:inspect";
const ABORTED: &str = "This operation was aborted";

/// The bounded lifetime supplied to the explicit inspection action.
#[derive(Clone)]
pub struct InspectionLifetime {
    pub signal: AbortSignal,
    pub assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl InspectionLifetime {
    pub fn to_foreground(&self) -> ForegroundLifetime {
        let assert_current = self.assert_current.clone();
        ForegroundLifetime::new(self.signal.clone(), check_sync(move || assert_current()))
    }
}

/// `RendererDocumentOwner`: the document that asked, and a listener for its end.
#[derive(Clone)]
pub struct InspectionDocumentOwner {
    pub is_destroyed: Arc<dyn Fn() -> bool + Send + Sync>,
    pub on_invalidated: Arc<dyn Fn(Box<dyn Fn() + Send + Sync>) -> Box<dyn Fn() + Send + Sync> + Send + Sync>,
}

/// One registered handler. The owner is the document the call came from, and `None` stands for a
/// call without an argument.
pub type InspectionHandler =
    Arc<dyn Fn(InspectionDocumentOwner, Option<Value>) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;

type InspectionAction<T> = Arc<dyn Fn(InspectionLifetime) -> BoxFuture<'static, Result<T, String>> + Send + Sync>;

/// Ports for [`register_composio_watch_inspection`].
pub struct ComposioWatchInspectionHandlerPorts {
    pub handle: Arc<dyn Fn(String, InspectionHandler) + Send + Sync>,
    pub inspect: InspectionAction<ComposioWatchProbePublicResult>,
    pub check_calendar_reads: Option<InspectionAction<Value>>,
}

/// Whether the call asks for the Calendar read check.
fn wants_calendar_read(value: Option<&Value>) -> Result<bool, String> {
    let Some(value) = value else { return Ok(false) };
    match value.as_object() {
        Some(request) if request.is_empty() => Ok(false),
        Some(request) if request.len() == 1 && request.get("calendarRead") == Some(&Value::Bool(true)) => Ok(true),
        _ => Err("Invalid inspection request.".to_owned()),
    }
}

/// `registerComposioWatchInspection`.
pub fn register_composio_watch_inspection(ports: ComposioWatchInspectionHandlerPorts) {
    let ComposioWatchInspectionHandlerPorts { handle, inspect, check_calendar_reads } = ports;
    let handler: InspectionHandler = Arc::new(move |owner, value| {
        let (inspect, check_calendar_reads) = (inspect.clone(), check_calendar_reads.clone());
        Box::pin(async move {
            let is_destroyed = owner.is_destroyed.clone();
            let current: Arc<dyn Fn() -> Result<(), String> + Send + Sync> = Arc::new(move || {
                if is_destroyed() {
                    return Err("The application document is no longer active.".to_owned());
                }
                Ok(())
            });
            current()?;
            let calendar_read = match (wants_calendar_read(value.as_ref())?, check_calendar_reads) {
                (false, _) => None,
                (true, Some(check)) => Some(check),
                (true, None) => return Err("Calendar read checking is unavailable.".to_owned()),
            };
            let signal = AbortSignal::new();
            let invalidated = signal.clone();
            let detach = (owner.on_invalidated)(Box::new(move || invalidated.abort(ABORTED)));
            let ended = signal.clone();
            let _finished = Defer::new(move || {
                detach();
                ended.abort(ABORTED);
            });
            current()?;
            let lifetime = InspectionLifetime { signal: signal.clone(), assert_current: current.clone() };
            let result = match calendar_read {
                Some(check) => check(lifetime).await?,
                None => aiden_json::to_value(&inspect(lifetime).await?).map_err(|error| error.to_string())?,
            };
            signal.check()?;
            current()?;
            Ok(result)
        })
    });
    handle(CHANNEL.to_owned(), handler);
}

//! Trusted startup Calendar transport (`main/services/bot-routine-events/composio-calendar-transport.ts`).
//!
//! Saved diagnostics never authorize it: current source admission and schema checks fence every read.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use async_trait::async_trait;
use tokio::time::Instant;

use crate::composio_calendar_contract::{
    VerifiedCalendarContract, bounded_calendar_contract_json, verify_calendar_contract,
};
use crate::composio_calendar_host_port::{
    ComposioCalendarContract, ComposioCalendarHostTransport, ComposioCalendarTransportContext,
    PreparedComposioCalendarTransport,
};
use crate::connector_watch_composio::{ComposioCalendarRead, ComposioCalendarReadPort};
use crate::runtime_scope::run_check;
use crate::util::{AbortSignal, json_bytes, race_abort};

const OPERATION_LIMIT: Duration = Duration::from_secs(15);
const RESPONSE_BUDGET: i64 = 1024 * 1024;

/// `createComposioCalendarTransport`.
pub fn create_composio_calendar_transport() -> Arc<dyn ComposioCalendarHostTransport> {
    Arc::new(CalendarTransport)
}

struct CalendarTransport;

#[async_trait]
impl ComposioCalendarHostTransport for CalendarTransport {
    async fn prepare(
        &self,
        context: &ComposioCalendarTransportContext,
        expected: Option<&ComposioCalendarContract>,
    ) -> Result<PreparedComposioCalendarTransport, String> {
        if context.phase == "background" && expected.is_none() {
            return Err("This Calendar source has no accepted read contract.".to_owned());
        }
        let operation = CalendarOperation {
            signal: AbortSignal::any(&[context.signal.clone(), AbortSignal::timeout(OPERATION_LIMIT)]),
            context: context.clone(),
            started_at: Instant::now(),
            total_bytes: Mutex::new(0),
        };
        let accepted = operation.verified_schemas(&operation.signal, expected).await?;
        Ok(PreparedComposioCalendarTransport {
            contract: accepted.contract.clone(),
            port: Arc::new(CalendarPort { operation, accepted }),
        })
    }
}

/// One operation's admission, deadline and response budget.
struct CalendarOperation {
    context: ComposioCalendarTransportContext,
    signal: AbortSignal,
    started_at: Instant,
    total_bytes: Mutex<i64>,
}

impl CalendarOperation {
    async fn current(&self, active: &AbortSignal) -> Result<(), String> {
        active.check()?;
        if self.started_at.elapsed() >= OPERATION_LIMIT {
            return Err("Calendar read timed out.".to_owned());
        }
        run_check(&self.context.assert_current).await?;
        active.check()
    }

    /// Runs `call` between two checks and stops waiting as soon as the operation or call aborts.
    async fn guarded<T>(
        &self,
        call_signal: &AbortSignal,
        call: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        let active = AbortSignal::any(&[self.signal.clone(), call_signal.clone()]);
        let checked = async {
            self.current(&active).await?;
            let result = call.await?;
            self.current(&active).await?;
            Ok(result)
        };
        race_abort(&active, checked).await?
    }

    fn bounded(&self, value: &Value) -> Result<Value, String> {
        let copy = bounded_calendar_contract_json(value).map_err(|error| error.to_string())?;
        let mut total = self.total_bytes.lock().unwrap_or_else(PoisonError::into_inner);
        *total += json_bytes(&copy);
        if *total > RESPONSE_BUDGET {
            return Err("Calendar read exceeded its response budget.".to_owned());
        }
        Ok(copy)
    }

    /// Reads only the three fixed schemas, never Search or the inventory.
    async fn verified_schemas(
        &self,
        call_signal: &AbortSignal,
        expected: Option<&ComposioCalendarContract>,
    ) -> Result<VerifiedCalendarContract, String> {
        let schemas = self.guarded(call_signal, async { (self.context.get_schemas)(None).await }).await?;
        verify_calendar_contract(&(self.context.metadata)(), &self.bounded(&schemas)?, expected)
            .map_err(|error| error.to_string())
    }
}

struct CalendarPort {
    operation: CalendarOperation,
    accepted: VerifiedCalendarContract,
}

#[async_trait]
impl ComposioCalendarReadPort for CalendarPort {
    async fn assert_current(&self, read: &ComposioCalendarRead, call_signal: &AbortSignal) -> Result<(), String> {
        call_signal.check()?;
        let supported = async { self.accepted.request(read, None).map(|_| ()).map_err(|error| error.to_string()) };
        self.operation.guarded(call_signal, supported).await?;
        call_signal.check()
    }

    async fn read(&self, read: &ComposioCalendarRead, call_signal: &AbortSignal) -> Result<Value, String> {
        call_signal.check()?;
        // A previously accepted hash is data. Current admission and schemas must both survive
        // immediately before each page.
        let verified = self.operation.verified_schemas(call_signal, Some(&self.accepted.contract)).await?;
        verified.request(read, None).map_err(|error| error.to_string())?;
        call_signal.check()?;
        let execute = async { (self.operation.context.execute)(read.clone(), None).await };
        let result = self.operation.guarded(call_signal, execute).await?;
        call_signal.check()?;
        let response = self.operation.bounded(&result)?;
        verified.response(read, &response).map_err(|error| error.to_string())?;
        Ok(response)
    }
}

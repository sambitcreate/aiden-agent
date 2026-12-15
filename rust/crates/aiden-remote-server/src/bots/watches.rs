//! The `/bots/:id/watches*` port over the real connector watch service
//! (`main/services/bot-routine-events/connector-service.ts`), which TypeScript hands to the router
//! as `dependencies.botWatches`.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_bot_routine_events::connector_service::{
    BotConnectorWatchDiscoveryLifetime, BotConnectorWatchError, BotConnectorWatchErrorCode, BotConnectorWatchService,
    ConnectorWatchErrorKind,
};
use aiden_bot_routine_events::util::AbortSignal;
use aiden_json::Value;
use aiden_remote_host::HostError;
use aiden_remote_host::util::BoxFut;

use super::{BotWatchError, BotWatchErrorCode, BotWatchResult, RemoteBotRequestLifetime, RemoteBotWatchesHost};

impl From<BotConnectorWatchError> for BotWatchError {
    fn from(error: BotConnectorWatchError) -> Self {
        // Not a `BotConnectorWatchError` in TypeScript: it may carry provider text, so a phone
        // gets the generic server error.
        if error.kind == ConnectorWatchErrorKind::Other {
            return Self::Host(HostError::msg(error.message));
        }
        let code = match error.code {
            BotConnectorWatchErrorCode::InvalidRequest => BotWatchErrorCode::InvalidRequest,
            BotConnectorWatchErrorCode::NotFound => BotWatchErrorCode::NotFound,
            BotConnectorWatchErrorCode::RevisionConflict => BotWatchErrorCode::RevisionConflict,
            BotConnectorWatchErrorCode::IdempotencyConflict => BotWatchErrorCode::IdempotencyConflict,
            BotConnectorWatchErrorCode::IdempotencyCapacity => BotWatchErrorCode::IdempotencyCapacity,
            // `callBotWatch` answers both as `capability_denied`.
            BotConnectorWatchErrorCode::CapabilityDenied | BotConnectorWatchErrorCode::Unavailable => {
                BotWatchErrorCode::Unavailable
            }
        };
        let current_revision =
            error.details.as_ref().and_then(|details| details.get("currentRevision")).and_then(Value::as_str);
        Self::Watch { code, current_revision: current_revision.map(str::to_owned), message: error.message }
    }
}

fn answer<T: serde::Serialize>(result: Result<T, BotConnectorWatchError>) -> BotWatchResult {
    super::from_serde(&result?).map_err(BotWatchError::Host)
}

impl RemoteBotWatchesHost for BotConnectorWatchService {
    fn list<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::list(self, bot_id).await) })
    }

    fn discover_sources<'a>(
        &'a self,
        bot_id: &'a str,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move {
            let signal = AbortSignal::new();
            let refused: Arc<Mutex<Option<HostError>>> = Arc::default();
            let closed = lifetime.closed();
            let seen = Arc::clone(&refused);
            let discovery = BotConnectorWatchDiscoveryLifetime {
                signal: signal.clone(),
                assert_current: Arc::new(move || {
                    let (lifetime, seen) = (Arc::clone(&lifetime), Arc::clone(&seen));
                    Box::pin(async move {
                        lifetime.assert_current().await.map_err(|error| {
                            let message = error.to_string();
                            *seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                            BotConnectorWatchError::from(message)
                        })
                    })
                }),
            };
            let work = Self::discover_sources(self, bot_id, Some(discovery));
            tokio::pin!(work, closed);
            let result = tokio::select! {
                result = &mut work => result,
                () = &mut closed => {
                    // The service unwinds on its own once its signal fires.
                    signal.abort("The caller disconnected.");
                    work.await
                }
            };
            // The device's own refusal (revoked, grant lost) is the answer, not the service's.
            let refused = refused.lock().unwrap_or_else(PoisonError::into_inner).take();
            match (result, refused) {
                (Err(_), Some(refused)) => Err(BotWatchError::Host(refused)),
                (result, _) => answer(result),
            }
        })
    }

    fn create<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::create(self, input.clone()).await) })
    }

    fn update<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::update(self, input.clone()).await) })
    }

    fn set_enabled<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::set_enabled(self, input.clone()).await) })
    }

    fn remove<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::remove(self, input.clone()).await) })
    }

    fn test_check<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::test_check(self, input.clone()).await) })
    }

    fn run_now<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move { answer(Self::run_now(self, input.clone()).await) })
    }
}

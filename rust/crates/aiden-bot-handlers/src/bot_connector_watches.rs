//! IPC handlers for Bot connector watches (`bots:connectorWatches:*`).
//! Port of `main/handlers/bot-connector-watches.ts`.
//!
//! Wires directly to `aiden_bot_routine_events::connector_watch_handler` and `connector_service`.

use std::sync::Arc;

use aiden_bot_routine_events::connector_service::{
    BotConnectorWatchDiscoveryLifetime, BotConnectorWatchService, connector_fields,
};
use aiden_bot_routine_events::connector_types::{BotConnectorWatchError, ConnectorWatchErrorKind};
use aiden_bot_routine_events::util::AbortSignal;
use aiden_json::{Object, Value};
use async_trait::async_trait;

pub use aiden_bot_routine_events::connector_watch_handler::{
    BotConnectorWatchHandlerPorts, BotConnectorWatchMethod, register_bot_connector_watch_handlers,
};

use crate::bot_params::parse_bot_id;
use crate::ipc::{BoxFuture, Defer, HandlerRegistrar, IpcResult, RendererDocumentOwner};

const ALLOWED_FIELDS: [&str; 10] = [
    "botId",
    "id",
    "expectedRevision",
    "mutationId",
    "sourceChoiceId",
    "name",
    "prompt",
    "condition",
    "everyMinutes",
    "enabled",
];

/// Trait-based service port over `BotConnectorWatchService` for `BotHandlerRegistry` mounting.
#[async_trait]
pub trait BotConnectorWatchServicePort: Send + Sync {
    async fn list(&self, bot_id: &str) -> Result<Value, BotConnectorWatchError>;
    async fn discover_sources(
        &self,
        bot_id: &str,
        lifetime: BotConnectorWatchDiscoveryLifetime,
    ) -> Result<Value, BotConnectorWatchError>;
    async fn create(&self, input: Value) -> Result<Value, BotConnectorWatchError>;
    async fn update(&self, input: Value) -> Result<Value, BotConnectorWatchError>;
    async fn set_enabled(&self, input: Value) -> Result<Value, BotConnectorWatchError>;
    async fn remove(&self, input: Value) -> Result<Value, BotConnectorWatchError>;
    async fn test_check(&self, input: Value) -> Result<Value, BotConnectorWatchError>;
    async fn run_now(&self, input: Value) -> Result<Value, BotConnectorWatchError>;
}

#[async_trait]
impl BotConnectorWatchServicePort for BotConnectorWatchService {
    async fn list(&self, bot_id: &str) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::list(self, bot_id).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn discover_sources(
        &self,
        bot_id: &str,
        lifetime: BotConnectorWatchDiscoveryLifetime,
    ) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::discover_sources(self, bot_id, Some(lifetime)).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn create(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::create(self, input).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn update(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::update(self, input).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn set_enabled(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::set_enabled(self, input).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn remove(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::remove(self, input).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn test_check(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::test_check(self, input).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }

    async fn run_now(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        aiden_json::to_value(&BotConnectorWatchService::run_now(self, input).await?)
            .map_err(|e| BotConnectorWatchError::from(e.to_string()))
    }
}

/// Factory returning the connector watch service port.
pub type BotConnectorWatchServiceFactory = Arc<
    dyn Fn() -> BoxFuture<'static, Result<Arc<dyn BotConnectorWatchServicePort>, BotConnectorWatchError>> + Send + Sync,
>;

fn format_rejection(error: BotConnectorWatchError) -> IpcResult<Value> {
    if error.kind == ConnectorWatchErrorKind::Other {
        return Err(error.message);
    }
    let detail = |key: &str| error.details.as_ref().and_then(|d| d.get(key)).cloned();
    let mut reply = Object::new();
    reply.insert("ok".to_owned(), Value::Bool(false));
    reply.insert("code".to_owned(), Value::from(error.code.as_str()));
    reply.insert("message".to_owned(), Value::from(error.message));
    if let Some(revision) = detail("currentRevision").filter(|v| v.as_str().is_some()) {
        reply.insert("currentRevision".to_owned(), revision);
    }
    if let Some(current) = detail("current").filter(|v| !v.is_null()) {
        reply.insert("current".to_owned(), current);
    }
    Ok(Value::Object(reply))
}

fn discovery_lifetime(owner: &RendererDocumentOwner, signal: &AbortSignal) -> BotConnectorWatchDiscoveryLifetime {
    let is_destroyed = owner.is_destroyed.clone();
    let aborted = signal.clone();
    BotConnectorWatchDiscoveryLifetime {
        signal: signal.clone(),
        assert_current: Arc::new(move || {
            let dead = is_destroyed() || aborted.is_aborted();
            Box::pin(async move {
                if dead {
                    return Err(BotConnectorWatchError::unavailable(
                        "This source inspection's application document is no longer active.",
                    ));
                }
                Ok(())
            })
        }),
    }
}

/// Register all 8 `bots:connectorWatches:*` channels on a `BotHandlerRegistry`.
pub fn register_bot_connector_watch_registry_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    service_factory: BotConnectorWatchServiceFactory,
) {
    for method in BotConnectorWatchMethod::ALL {
        let factory = service_factory.clone();
        registrar.register(
            method.channel(),
            Arc::new(move |owner, input| {
                let factory = factory.clone();
                Box::pin(async move {
                    if owner.is_destroyed() {
                        return Err("This watch request came from an inactive renderer.".to_owned());
                    }
                    let signal = AbortSignal::new();
                    let _detach = (method == BotConnectorWatchMethod::DiscoverSources).then(|| {
                        let sig = signal.clone();
                        Defer::new(owner.on_invalidated(move || sig.abort("This operation was aborted")))
                    });
                    let answer: Result<Value, BotConnectorWatchError> = async {
                        let fields = connector_fields(&input, &ALLOWED_FIELDS)?;
                        let bot_id = parse_bot_id(fields.get("botId").unwrap_or(&Value::Null))
                            .map_err(BotConnectorWatchError::from)?;
                        let service = factory().await?;
                        match method {
                            BotConnectorWatchMethod::DiscoverSources => {
                                connector_fields(&input, &["botId"])?;
                                let lifetime = discovery_lifetime(&owner, &signal);
                                (lifetime.assert_current)().await?;
                                service.discover_sources(&bot_id, lifetime).await
                            }
                            BotConnectorWatchMethod::List => {
                                connector_fields(&input, &["botId"])?;
                                service.list(&bot_id).await
                            }
                            BotConnectorWatchMethod::Create => service.create(Value::Object(fields)).await,
                            BotConnectorWatchMethod::Update => service.update(Value::Object(fields)).await,
                            BotConnectorWatchMethod::SetEnabled => service.set_enabled(Value::Object(fields)).await,
                            BotConnectorWatchMethod::Remove => service.remove(Value::Object(fields)).await,
                            BotConnectorWatchMethod::TestCheck => service.test_check(Value::Object(fields)).await,
                            BotConnectorWatchMethod::RunNow => service.run_now(Value::Object(fields)).await,
                        }
                    }
                    .await;
                    answer.or_else(format_rejection)
                })
            }),
        );
    }
}

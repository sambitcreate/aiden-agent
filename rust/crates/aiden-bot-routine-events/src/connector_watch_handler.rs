//! Registered IPC handlers for a Bot's connector watches (`main/handlers/bot-connector-watches.ts`).

use std::sync::Arc;

use aiden_bots::types::{BOT_ID_CHARS, is_path_safe_bot_capability_id};
use aiden_json::{Object, Value};

use crate::composio_watch_inspection_handler::{InspectionDocumentOwner, InspectionHandler};
use crate::connector_service::{BotConnectorWatchDiscoveryLifetime, BotConnectorWatchService, connector_fields};
use crate::connector_types::{BotConnectorWatchError, ConnectorWatchErrorKind};
use crate::tasks::Defer;
use crate::util::{AbortSignal, BoxFuture};

type HostResult<T> = Result<T, BotConnectorWatchError>;

const ABORTED: &str = "This operation was aborted";
const FIELDS: [&str; 10] = [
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

/// The connector watch methods the window may call (`BOT_CONNECTOR_WATCH_CHANNELS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotConnectorWatchMethod {
    List,
    DiscoverSources,
    Create,
    Update,
    SetEnabled,
    Remove,
    TestCheck,
    RunNow,
}

impl BotConnectorWatchMethod {
    pub const ALL: [Self; 8] = [
        Self::List,
        Self::DiscoverSources,
        Self::Create,
        Self::Update,
        Self::SetEnabled,
        Self::Remove,
        Self::TestCheck,
        Self::RunNow,
    ];

    pub fn channel(self) -> &'static str {
        match self {
            Self::List => "bots:connectorWatches:list",
            Self::DiscoverSources => "bots:connectorWatches:discoverSources",
            Self::Create => "bots:connectorWatches:create",
            Self::Update => "bots:connectorWatches:update",
            Self::SetEnabled => "bots:connectorWatches:setEnabled",
            Self::Remove => "bots:connectorWatches:remove",
            Self::TestCheck => "bots:connectorWatches:testCheck",
            Self::RunNow => "bots:connectorWatches:runNow",
        }
    }
}

type WatchService = Arc<dyn Fn() -> BoxFuture<'static, Result<BotConnectorWatchService, String>> + Send + Sync>;

/// Ports for [`register_bot_connector_watch_handlers`].
pub struct BotConnectorWatchHandlerPorts {
    pub handle: Arc<dyn Fn(&'static str, InspectionHandler) + Send + Sync>,
    /// The service, once it has loaded.
    pub service: WatchService,
}

fn json(value: &impl serde::Serialize) -> HostResult<Value> {
    aiden_json::to_value(value).map_err(|error| error.to_string().into())
}

fn bot_id_of(fields: &Object) -> HostResult<String> {
    let id = fields.get("botId").and_then(Value::as_str).filter(|id| is_path_safe_bot_capability_id(id, BOT_ID_CHARS));
    id.map(str::to_owned).ok_or_else(|| "Invalid bot id.".to_owned().into())
}

/// The document's fence over one source inspection.
fn discovery(owner: &InspectionDocumentOwner, signal: &AbortSignal) -> BotConnectorWatchDiscoveryLifetime {
    let (is_destroyed, aborted) = (owner.is_destroyed.clone(), signal.clone());
    let assert_current = move || {
        if is_destroyed() || aborted.is_aborted() {
            return Err(BotConnectorWatchError::unavailable(
                "This source inspection's application document is no longer active.",
            ));
        }
        Ok(())
    };
    BotConnectorWatchDiscoveryLifetime {
        signal: signal.clone(),
        assert_current: Arc::new(move || {
            let current = assert_current();
            Box::pin(async move { current })
        }),
    }
}

async fn answer(
    method: BotConnectorWatchMethod,
    input: Value,
    owner: InspectionDocumentOwner,
    signal: AbortSignal,
    service: WatchService,
) -> HostResult<Value> {
    use BotConnectorWatchMethod as Method;
    let fields = connector_fields(&input, &FIELDS)?;
    let bot_id = bot_id_of(&fields)?;
    let service = service().await?;
    // Each changing method performs its own exact shape validation.
    let request = Value::Object(fields);
    match method {
        Method::DiscoverSources => {
            connector_fields(&input, &["botId"])?;
            let lifetime = discovery(&owner, &signal);
            (lifetime.assert_current)().await?;
            json(&service.discover_sources(&bot_id, Some(lifetime)).await?)
        }
        Method::List => {
            connector_fields(&input, &["botId"])?;
            json(&service.list(&bot_id).await?)
        }
        Method::Create => json(&service.create(request).await?),
        Method::Update => json(&service.update(request).await?),
        Method::SetEnabled => json(&service.set_enabled(request).await?),
        Method::Remove => json(&service.remove(request).await?),
        Method::TestCheck => json(&service.test_check(request).await?),
        Method::RunNow => json(&service.run_now(request).await?),
    }
}

/// `BotConnectorWatchRejection`: what the window may show. Any other error may carry provider text,
/// so it fails the call instead.
fn rejection(error: BotConnectorWatchError) -> Result<Value, String> {
    if error.kind == ConnectorWatchErrorKind::Other {
        return Err(error.message);
    }
    let detail = |key: &str| error.details.as_ref().and_then(|details| details.get(key)).cloned();
    let mut reply = Object::new();
    reply.insert("ok", Value::Bool(false));
    reply.insert("code", Value::from(error.code.as_str()));
    reply.insert("message", Value::from(error.message.clone()));
    if let Some(revision) = detail("currentRevision").filter(|revision| matches!(revision, Value::String(_))) {
        reply.insert("currentRevision", revision);
    }
    if let Some(current) = detail("current").filter(|current| !current.is_null()) {
        reply.insert("current", current);
    }
    Ok(Value::Object(reply))
}

/// `registerBotConnectorWatchHandlers`.
pub fn register_bot_connector_watch_handlers(ports: BotConnectorWatchHandlerPorts) {
    let BotConnectorWatchHandlerPorts { handle, service } = ports;
    for method in BotConnectorWatchMethod::ALL {
        let service = service.clone();
        let handler: InspectionHandler = Arc::new(move |owner, input| {
            let service = service.clone();
            Box::pin(async move {
                if (owner.is_destroyed)() {
                    return Err("This watch request came from an inactive renderer.".to_owned());
                }
                let signal = AbortSignal::new();
                let _listening = (method == BotConnectorWatchMethod::DiscoverSources).then(|| {
                    let invalidated = signal.clone();
                    Defer::new((owner.on_invalidated)(Box::new(move || invalidated.abort(ABORTED))))
                });
                let input = input.unwrap_or(Value::Null);
                answer(method, input, owner, signal, service).await.or_else(rejection)
            })
        });
        handle(method.channel(), handler);
    }
}

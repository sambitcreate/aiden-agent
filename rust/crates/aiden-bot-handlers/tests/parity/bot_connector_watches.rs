//! port-of: main/handlers/bot-connector-watches.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_bot_handlers::bot_connector_watches::{
    BotConnectorWatchMethod, BotConnectorWatchServicePort, register_bot_connector_watch_registry_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, RendererDocumentOwner};
use aiden_bot_routine_events::connector_service::BotConnectorWatchDiscoveryLifetime;
use aiden_bot_routine_events::connector_types::{BotConnectorWatchError, ConnectorWatchErrorCode};
use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

struct ConflictWatchService {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl BotConnectorWatchServicePort for ConflictWatchService {
    async fn list(&self, _bot_id: &str) -> Result<Value, BotConnectorWatchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "supported": true, "templates": [], "watches": [] }))
    }

    async fn discover_sources(
        &self,
        _bot_id: &str,
        _lifetime: BotConnectorWatchDiscoveryLifetime,
    ) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({ "choices": [], "unavailableReasons": [] }))
    }

    async fn create(&self, input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({ "id": "11111111-1111-4111-8111-111111111111", "prompt": input.get("prompt").unwrap() }))
    }

    async fn update(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut details = Object::new();
        details.insert("currentRevision".to_owned(), json!("42"));
        details.insert("privateBinding".to_owned(), json!("secret"));
        Err(BotConnectorWatchError::new(ConnectorWatchErrorCode::RevisionConflict, "Refresh this watch.")
            .with_details(Value::Object(details)))
    }

    async fn set_enabled(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }

    async fn remove(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }

    async fn test_check(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }

    async fn run_now(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
}

/// ts: registered watch IPC invokes the host service and returns a typed definitive conflict without private details
#[tokio::test]
async fn registered_watch_ipc_invokes_service_and_strips_private_conflict_details() {
    let calls = Arc::new(AtomicUsize::new(0));
    let svc: Arc<dyn BotConnectorWatchServicePort> = Arc::new(ConflictWatchService { calls: calls.clone() });
    let mut registry = BotHandlerRegistry::new();
    register_bot_connector_watch_registry_handlers(
        &mut registry,
        Arc::new(move || {
            let svc = svc.clone();
            Box::pin(async move { Ok(svc) })
        }),
    );
    assert_eq!(registry.channels().len(), 8);

    let list =
        registry.invoke_live(BotConnectorWatchMethod::List.channel(), json!({ "botId": "bot_test" })).await.unwrap();
    assert_eq!(list, json!({ "supported": true, "templates": [], "watches": [] }));

    let rejection =
        registry.invoke_live(BotConnectorWatchMethod::Update.channel(), json!({ "botId": "bot_test" })).await.unwrap();
    assert_eq!(
        rejection,
        json!({ "ok": false, "code": "revision_conflict", "message": "Refresh this watch.", "currentRevision": "42" })
    );

    let err = registry
        .invoke(
            BotConnectorWatchMethod::List.channel(),
            RendererDocumentOwner::destroyed(),
            json!({ "botId": "bot_test" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("inactive renderer"), "unexpected: {err}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// ts: watch IPC rejects executable extra fields before loading the service
#[tokio::test]
async fn watch_ipc_rejects_executable_extra_fields_before_loading_service() {
    let loaded = Arc::new(AtomicBool::new(false));
    let loaded_clone = loaded.clone();
    let mut registry = BotHandlerRegistry::new();
    register_bot_connector_watch_registry_handlers(
        &mut registry,
        Arc::new(move || {
            loaded_clone.store(true, Ordering::SeqCst);
            Box::pin(async move { Err(BotConnectorWatchError::from("unexpected".to_owned())) })
        }),
    );

    let result = registry
        .invoke_live(
            BotConnectorWatchMethod::Create.channel(),
            json!({ "botId": "bot_test", "arguments": { "tool": "shell" } }),
        )
        .await
        .unwrap();
    assert_eq!(result.get("code").unwrap(), &json!("invalid_request"));
    assert!(!loaded.load(Ordering::SeqCst));
}

/// ts: IPC accepts maximum UTF-16 prompts whose UTF-8 or escaped JSON exceeds sixty-four KiB
#[tokio::test]
async fn ipc_accepts_large_utf16_prompts_exceeding_64kib_utf8() {
    let svc: Arc<dyn BotConnectorWatchServicePort> =
        Arc::new(ConflictWatchService { calls: Arc::new(AtomicUsize::new(0)) });
    let mut registry = BotHandlerRegistry::new();
    register_bot_connector_watch_registry_handlers(
        &mut registry,
        Arc::new(move || {
            let svc = svc.clone();
            Box::pin(async move { Ok(svc) })
        }),
    );

    for prompt in ["界".repeat(22_000), "\u{0001}".repeat(32_768)] {
        let result = registry
            .invoke_live(BotConnectorWatchMethod::Create.channel(), json!({ "botId": "bot_test", "prompt": prompt }))
            .await
            .unwrap();
        assert_eq!(result.get("id").unwrap(), &json!("11111111-1111-4111-8111-111111111111"));
        assert_eq!(result.get("prompt").unwrap().as_str().unwrap().len(), prompt.len());
    }
}

struct GatedDiscoveryService {
    calls: Arc<AtomicUsize>,
    published: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    release_read: Arc<Notify>,
    saw_aborted: Arc<AtomicBool>,
}

#[async_trait]
impl BotConnectorWatchServicePort for GatedDiscoveryService {
    async fn list(&self, _bot_id: &str) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }

    async fn discover_sources(
        &self,
        _bot_id: &str,
        lifetime: BotConnectorWatchDiscoveryLifetime,
    ) -> Result<Value, BotConnectorWatchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        self.release_read.notified().await;
        if lifetime.signal.is_aborted() {
            self.saw_aborted.store(true, Ordering::SeqCst);
            return Err(BotConnectorWatchError::unavailable("aborted"));
        }
        (lifetime.assert_current)().await?;
        self.published.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "choices": [], "unavailableReasons": [] }))
    }

    async fn create(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
    async fn update(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
    async fn set_enabled(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
    async fn remove(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
    async fn test_check(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
    async fn run_now(&self, _input: Value) -> Result<Value, BotConnectorWatchError> {
        Ok(json!({}))
    }
}

/// ts: source discovery retains the exact document lifetime across service loading and pending metadata work
#[tokio::test]
async fn source_discovery_retains_document_lifetime_across_load_and_metadata_work() {
    for during_load in [true, false] {
        let calls = Arc::new(AtomicUsize::new(0));
        let published = Arc::new(AtomicUsize::new(0));
        let saw_aborted = Arc::new(AtomicBool::new(false));
        let loading = Arc::new(Notify::new());
        let entered = Arc::new(Notify::new());
        let release_read = Arc::new(Notify::new());

        let svc: Arc<dyn BotConnectorWatchServicePort> = Arc::new(GatedDiscoveryService {
            calls: calls.clone(),
            published: published.clone(),
            entered: entered.clone(),
            release_read: release_read.clone(),
            saw_aborted: saw_aborted.clone(),
        });

        let mut registry = BotHandlerRegistry::new();
        let loading_for_factory = loading.clone();
        register_bot_connector_watch_registry_handlers(
            &mut registry,
            Arc::new(move || {
                let loading = loading_for_factory.clone();
                let svc = svc.clone();
                Box::pin(async move {
                    loading.notified().await;
                    Ok(svc)
                })
            }),
        );

        let (owner, controller) = RendererDocumentOwner::controllable();
        let reg = registry.clone();
        let pending = tokio::spawn(async move {
            reg.invoke(BotConnectorWatchMethod::DiscoverSources.channel(), owner, json!({ "botId": "bot_test" })).await
        });
        tokio::task::yield_now().await;

        if during_load {
            controller.destroy();
            loading.notify_one();
        } else {
            loading.notify_one();
            entered.notified().await;
            controller.destroy();
            release_read.notify_one();
        }

        let _ = pending.await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), if during_load { 0 } else { 1 });
        assert_eq!(published.load(Ordering::SeqCst), 0);
        if !during_load {
            assert!(saw_aborted.load(Ordering::SeqCst));
        }
    }
}

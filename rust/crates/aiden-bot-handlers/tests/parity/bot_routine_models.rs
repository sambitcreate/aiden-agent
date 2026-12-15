//! port-of: main/handlers/bot-routine-models.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bot_handlers::bot_routine_models::{
    BotRoutineModelInvocation, BotRoutineModelSettingsPort, register_bot_routine_models,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult, RendererDocumentOwner};
use aiden_bots::routine_models::{
    BotRoutineModelCatalog, BotRoutineModelResult, BotRoutineModelRun, BotRoutineModelSave, BotRoutineModelSelection,
    BotRoutineModelSettings,
};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

struct RoutineModelPort {
    settings: BotRoutineModelSettings,
    effects: Arc<AtomicUsize>,
    before_save: Option<(Arc<Notify>, Arc<Notify>)>,
}

#[async_trait]
impl BotRoutineModelSettingsPort for RoutineModelPort {
    async fn list_routines(&self, bot_id: &str) -> IpcResult<Value> {
        Ok(json!({ "botId": bot_id, "routines": [] }))
    }

    async fn resume_status(&self, _bot_id: &str) -> IpcResult<Value> {
        Ok(json!({ "requiresUnknownCostAcknowledgement": false }))
    }

    async fn read(&self, _bot_id: &str, _routine_id: &str) -> IpcResult<BotRoutineModelSettings> {
        Ok(self.settings.clone())
    }

    async fn catalog(&self, _bot_id: &str, _routine_id: &str) -> IpcResult<BotRoutineModelCatalog> {
        Ok(BotRoutineModelCatalog { revision: "catalog_1".to_owned(), providers: vec![] })
    }

    async fn read_runs(&self, _bot_id: &str, _routine_id: &str) -> IpcResult<Vec<BotRoutineModelRun>> {
        Ok(vec![])
    }

    async fn save(
        &self,
        input: BotRoutineModelSave,
        lifetime: BotRoutineModelInvocation,
    ) -> IpcResult<BotRoutineModelResult> {
        if let Some((entered, gate)) = &self.before_save {
            entered.notify_one();
            gate.notified().await;
        }
        lifetime.assert_current()?;
        self.effects.fetch_add(1, Ordering::SeqCst);
        Ok(BotRoutineModelResult::Ok {
            ok: true,
            mutation_id: input.mutation_id,
            replayed: false,
            settings: self.settings.clone(),
        })
    }
}

fn save_payload() -> Value {
    json!({
        "botId": "bot_test",
        "routineId": "routine_test",
        "mutationId": uuid::Uuid::new_v4().to_string(),
        "expectedRevision": "revision_1",
        "catalogRevision": "catalog_1",
        "selection": { "mode": "inherit" }
    })
}

fn default_settings() -> BotRoutineModelSettings {
    BotRoutineModelSettings {
        bot_id: "bot_test".to_owned(),
        routine_id: "routine_test".to_owned(),
        revision: "revision_1".to_owned(),
        selection: BotRoutineModelSelection::Inherit,
        updated_at: 1,
        last_mutation_id: None,
    }
}

/// ts: registered model controls read settings and reject caller-authored private grants
#[tokio::test]
async fn registered_model_controls_read_settings_and_reject_forged_grants() {
    let effects = Arc::new(AtomicUsize::new(0));
    let port: Arc<dyn BotRoutineModelSettingsPort> =
        Arc::new(RoutineModelPort { settings: default_settings(), effects: effects.clone(), before_save: None });
    let mut registry = BotHandlerRegistry::new();
    register_bot_routine_models(
        &mut registry,
        Arc::new(move || {
            let port = port.clone();
            Box::pin(async move { Ok(port) })
        }),
    );

    let read = registry
        .invoke_live("bots:routineModels:read", json!({ "botId": "bot_test", "routineId": "routine_test" }))
        .await
        .unwrap();
    assert_eq!(read, aiden_json::to_value(&default_settings()).unwrap());

    let mut forged = save_payload();
    forged.as_object_mut().unwrap().insert("grant".to_owned(), json!({ "connection": "forged" }));
    assert!(registry.invoke_live("bots:routineModels:save", forged).await.is_err());
    assert!(
        registry
            .invoke_live("bots:routineModels:catalog", json!({ "botId": "bot_test", "routineId": "../other" }))
            .await
            .is_err()
    );
    assert_eq!(effects.load(Ordering::SeqCst), 0);

    let result = registry.invoke_live("bots:routineModels:save", save_payload()).await.unwrap();
    assert_eq!(result.get("ok").unwrap(), &json!(true));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// ts: closing the document during a save prevents later authorization publication
#[tokio::test]
async fn closing_document_during_save_prevents_authorization_publication() {
    let effects = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let port: Arc<dyn BotRoutineModelSettingsPort> = Arc::new(RoutineModelPort {
        settings: default_settings(),
        effects: effects.clone(),
        before_save: Some((entered.clone(), gate.clone())),
    });
    let mut registry = BotHandlerRegistry::new();
    register_bot_routine_models(
        &mut registry,
        Arc::new(move || {
            let port = port.clone();
            Box::pin(async move { Ok(port) })
        }),
    );
    let (owner, controller) = RendererDocumentOwner::controllable();
    let reg = registry.clone();
    let pending = tokio::spawn(async move { reg.invoke("bots:routineModels:save", owner, save_payload()).await });
    entered.notified().await;
    controller.destroy();
    gate.notify_one();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(effects.load(Ordering::SeqCst), 0);
}

//! port-of: main/handlers/bot-access.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_access::{
    AcknowledgeNoticeOptions, BotAccessHandlerDeps, BotAccessServicePort, CreateBotRequest, OwnerCheck,
    UpdateBotAccessRequest, register_bot_access_handlers,
};
use aiden_bot_handlers::bot_renderer_errors::{BOT_CREATE_RETRY_MESSAGE, BotHandlerError};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, RendererDocumentOwner};
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotNoticeAcknowledgement, BotNoticeDecision, CapabilityError,
};
use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLeaseInvalidError;
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

const DESKTOP: &str = "desktop:sentinel-audience";

fn bot_fields() -> Value {
    json!({
        "name": "Reviewer",
        "description": "Checks work",
        "instructions": "Be precise.",
        "avatar": { "version": 1, "shape": "hex", "color": "sun" }
    })
}

fn full_access() -> Value {
    json!({
        "accessMode": "full",
        "catalogRevision": "bot_catalog_deadbeef",
        "confirmedForeground": true,
        "providerId": "bc_provider_9zzLPOGDo0Cdjuvu6xdhjutPM",
        "modelId": "bc_model_I_zCzuPPxmjgUmte8tPqPAs1"
    })
}

fn acknowledgement() -> Value {
    json!({
        "version": BOT_FULL_ACCESS_NOTICE_VERSION,
        "decision": "continue_full",
        "confirmedForeground": true
    })
}

#[derive(Debug, Clone)]
struct RecordedCall {
    method: String,
    audience_id: Option<String>,
    bot_id: Option<String>,
    source: Option<String>,
    keep_review_first: Option<bool>,
    acknowledgement: Option<BotNoticeAcknowledgement>,
}

struct FakeAccessService {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    create_err: Option<BotHandlerError>,
    update_err: Option<BotHandlerError>,
}

#[async_trait]
impl BotAccessServicePort for FakeAccessService {
    async fn notice_status(&self, audience_id: &str) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "noticeStatus".to_owned(),
            audience_id: Some(audience_id.to_owned()),
            bot_id: None,
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(json!({ "audienceId": audience_id, "acknowledged": false }))
    }

    async fn acknowledge_notice(
        &self,
        audience_id: &str,
        acknowledgement: BotNoticeAcknowledgement,
        assert_current: OwnerCheck,
        options: AcknowledgeNoticeOptions,
    ) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "acknowledgeNotice".to_owned(),
            audience_id: Some(audience_id.to_owned()),
            bot_id: None,
            source: None,
            keep_review_first: Some(options.keep_review_first),
            acknowledgement: Some(acknowledgement),
        });
        (assert_current)()?;
        Ok(json!({ "audienceId": audience_id, "acknowledged": true }))
    }

    async fn create_bot(&self, input: CreateBotRequest) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "createBot".to_owned(),
            audience_id: Some(input.audience_id),
            bot_id: None,
            source: Some(input.source),
            keep_review_first: None,
            acknowledgement: None,
        });
        if let Some(err) = &self.create_err {
            return Err(err.clone());
        }
        Ok(json!({ "id": "bot-created" }))
    }

    async fn capability_catalog(&self, audience_id: &str, bot_id: Option<&str>) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "capabilityCatalog".to_owned(),
            audience_id: Some(audience_id.to_owned()),
            bot_id: bot_id.map(str::to_owned),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(json!({ "revision": "catalog" }))
    }

    async fn model_thinking_levels(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        _provider_id: &str,
        _model_id: &str,
    ) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "modelThinkingLevels".to_owned(),
            audience_id: Some(audience_id.to_owned()),
            bot_id: bot_id.map(str::to_owned),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(json!([]))
    }

    async fn get_bot_access(&self, bot_id: &str) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "getBotAccess".to_owned(),
            audience_id: None,
            bot_id: Some(bot_id.to_owned()),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(json!({ "revision": "policy" }))
    }

    async fn bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "botWebSearchEnabled".to_owned(),
            audience_id: None,
            bot_id: Some(bot_id.to_owned()),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(true)
    }

    async fn model_selection(&self, audience_id: &str, bot_id: &str) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "modelSelection".to_owned(),
            audience_id: Some(audience_id.to_owned()),
            bot_id: Some(bot_id.to_owned()),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(json!({ "providerId": "p", "modelId": "m" }))
    }

    async fn vision_model_selection(&self, audience_id: &str, bot_id: &str) -> Result<Option<Value>, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "visionModelSelection".to_owned(),
            audience_id: Some(audience_id.to_owned()),
            bot_id: Some(bot_id.to_owned()),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        Ok(None)
    }

    async fn update_bot_access(&self, input: UpdateBotAccessRequest) -> Result<Value, BotHandlerError> {
        self.calls.lock().unwrap().push(RecordedCall {
            method: "updateBotAccess".to_owned(),
            audience_id: Some(input.audience_id),
            bot_id: Some(input.bot_id),
            source: None,
            keep_review_first: None,
            acknowledgement: None,
        });
        if let Some(err) = &self.update_err {
            return Err(err.clone());
        }
        Ok(json!({ "revision": "next" }))
    }
}

fn setup(
    create_err: Option<BotHandlerError>,
    update_err: Option<BotHandlerError>,
    reject_owner: bool,
) -> (BotHandlerRegistry, Arc<Mutex<Vec<RecordedCall>>>, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let service = Arc::new(FakeAccessService { calls: calls.clone(), create_err, update_err });
    let mut registry = BotHandlerRegistry::new();
    let warnings_clone = warnings.clone();
    register_bot_access_handlers(
        &mut registry,
        BotAccessHandlerDeps {
            service,
            desktop_audience_id: DESKTOP.to_owned(),
            resolve_owner: Arc::new(move |owner| {
                if reject_owner {
                    Err("Bot access notice requires the active application document.".to_owned())
                } else {
                    Ok(owner.clone())
                }
            }),
            warn: Arc::new(move |msg, _| warnings_clone.lock().unwrap().push(msg.to_owned())),
        },
    );
    (registry, calls, warnings)
}

/// ts: Bot creation acts as the desktop audience and refuses a renderer-named audience
#[tokio::test]
async fn bot_creation_acts_as_desktop_audience_and_refuses_renderer_named_audience() {
    let (registry, calls, _) = setup(None, None, false);
    assert_eq!(
        registry.invoke_live("bots:create", json!({ "bot": bot_fields(), "access": full_access() })).await.unwrap(),
        json!({ "id": "bot-created" })
    );
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].method, "createBot");
        assert_eq!(recorded[0].audience_id.as_deref(), Some(DESKTOP));
        assert_eq!(recorded[0].source.as_deref(), Some("new"));
    }

    calls.lock().unwrap().clear();
    let mut forged_bot = bot_fields();
    forged_bot.as_object_mut().unwrap().insert("systemPrompt".to_owned(), json!("forged"));
    for forged in [
        json!({ "bot": bot_fields(), "access": full_access(), "audienceId": "telegram:work:owner:1" }),
        json!({ "bot": forged_bot, "access": full_access() }),
        json!({ "bot": bot_fields(), "access": full_access(), "chatId": "chat-forged" }),
    ] {
        assert!(registry.invoke_live("bots:create", forged).await.is_err());
    }
    assert!(calls.lock().unwrap().is_empty());
}

/// ts: Bot creation failures cross IPC as renderer recovery guidance
#[tokio::test]
async fn bot_creation_failures_cross_ipc_as_renderer_recovery_guidance() {
    let (registry, _, warnings) = setup(Some(BotHandlerError::from(BotRuntimeInventoryLeaseInvalidError)), None, false);
    let err =
        registry.invoke_live("bots:create", json!({ "bot": bot_fields(), "access": full_access() })).await.unwrap_err();
    assert_eq!(err, BOT_CREATE_RETRY_MESSAGE);
    assert_eq!(*warnings.lock().unwrap(), vec!["Bot creation failed.".to_owned()]);
}

/// ts: the Bot editor reads catalog, access, and models as the desktop audience
#[tokio::test]
async fn bot_editor_reads_catalog_access_and_models_as_desktop_audience() {
    let (registry, calls, _) = setup(None, None, false);
    registry.invoke_live("bots:getCapabilityCatalog", Value::Null).await.unwrap();
    registry.invoke_live("bots:getCapabilityCatalog", json!("bot-1")).await.unwrap();
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[0].audience_id.as_deref(), Some(DESKTOP));
        assert_eq!(recorded[0].bot_id, None);
        assert_eq!(recorded[1].audience_id.as_deref(), Some(DESKTOP));
        assert_eq!(recorded[1].bot_id.as_deref(), Some("bot-1"));
    }
    assert!(registry.invoke_live("bots:getCapabilityCatalog", json!("../bot")).await.unwrap_err().contains("bot id"));

    calls.lock().unwrap().clear();
    assert_eq!(
        registry.invoke_live("bots:getBotAccess", json!("bot-1")).await.unwrap(),
        json!({
            "access": { "revision": "policy" },
            "modelSelection": { "providerId": "p", "modelId": "m" },
            "visionModelSelection": null,
            "webSearchEnabled": true
        })
    );
    let recorded = calls.lock().unwrap();
    let audiences = |m: &str| -> Vec<Option<String>> {
        recorded.iter().filter(|c| c.method == m).map(|c| c.audience_id.clone()).collect()
    };
    assert_eq!(audiences("modelSelection"), vec![Some(DESKTOP.to_owned())]);
    assert_eq!(audiences("visionModelSelection"), vec![Some(DESKTOP.to_owned())]);
    assert_eq!(
        recorded.iter().filter(|c| c.method == "getBotAccess").map(|c| c.bot_id.clone()).collect::<Vec<_>>(),
        vec![Some("bot-1".to_owned())]
    );
}

/// ts: Bot access updates are revisioned, desktop-owned, and exact
#[tokio::test]
async fn bot_access_updates_are_revisioned_desktop_owned_and_exact() {
    let (registry, calls, _) = setup(None, None, false);
    let update = json!({
        "botId": "bot-1",
        "expectedRevision": "revision:policy:16",
        "access": full_access()
    });
    registry.invoke_live("bots:updateBotAccess", update.clone()).await.unwrap();
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].method, "updateBotAccess");
        assert_eq!(recorded[0].audience_id.as_deref(), Some(DESKTOP));
        assert_eq!(recorded[0].bot_id.as_deref(), Some("bot-1"));
    }
    calls.lock().unwrap().clear();
    let mut extra = update;
    extra.as_object_mut().unwrap().insert("audienceId".to_owned(), json!("telegram:work:owner:1"));
    assert!(
        registry
            .invoke_live("bots:updateBotAccess", extra)
            .await
            .unwrap_err()
            .contains("Invalid bot access update fields")
    );
    assert!(
        registry
            .invoke_live("bots:updateBotAccess", json!({ "botId": "bot-1", "access": full_access() }))
            .await
            .unwrap_err()
            .contains("bot revision")
    );
    assert!(calls.lock().unwrap().is_empty());
}

/// ts: Bot access update conflicts become refresh guidance instead of raw service errors
#[tokio::test]
async fn bot_access_update_conflicts_become_refresh_guidance() {
    let (registry, _, _) = setup(
        None,
        Some(BotHandlerError::from(CapabilityError::RevisionConflict("revision:policy:17".to_owned()))),
        false,
    );
    let err = registry
        .invoke_live(
            "bots:updateBotAccess",
            json!({
                "botId": "bot-1",
                "expectedRevision": "revision:policy:16",
                "access": full_access()
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err, "This Bot changed. Refresh it before trying again.");
}

/// ts: the desktop one-time notice is read and acknowledged only as the desktop audience
#[tokio::test]
async fn desktop_one_time_notice_is_read_and_acknowledged_only_as_desktop_audience() {
    let (registry, calls, _) = setup(None, None, false);
    assert_eq!(
        registry.invoke_live("bots:getAccessNotice", json!("telegram:work:owner:1")).await.unwrap(),
        json!({ "audienceId": DESKTOP, "acknowledged": false })
    );
    assert_eq!(
        registry.invoke_live("bots:acknowledgeAccessNotice", acknowledgement()).await.unwrap(),
        json!({ "audienceId": DESKTOP, "acknowledged": true })
    );
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(
            recorded
                .iter()
                .filter(|c| c.method == "noticeStatus")
                .map(|c| c.audience_id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some(DESKTOP)]
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|c| c.method == "acknowledgeNotice")
                .map(|c| c.audience_id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some(DESKTOP)]
        );
        assert_eq!(
            recorded.last().and_then(|c| c.acknowledgement.as_ref()).map(|a| a.decision),
            Some(BotNoticeDecision::ContinueFull)
        );
    }

    calls.lock().unwrap().clear();
    for malformed in [
        json!({ "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "continue_full", "confirmedForeground": false }),
        json!({ "version": "bot-full-access-v0", "decision": "continue_full", "confirmedForeground": true }),
        json!({ "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "continue_full", "confirmedForeground": true, "audienceId": "telegram:work:owner:1" }),
    ] {
        let err = registry.invoke_live("bots:acknowledgeAccessNotice", malformed).await.unwrap_err();
        assert!(err.contains("notice acknowledgement"), "unexpected: {err}");
    }

    let (no_doc_registry, no_doc_calls, _) = setup(None, None, true);
    let err = no_doc_registry.invoke_live("bots:acknowledgeAccessNotice", acknowledgement()).await.unwrap_err();
    assert!(err.contains("active application document"), "unexpected: {err}");
    assert!(no_doc_calls.lock().unwrap().is_empty());

    let err = registry
        .invoke("bots:acknowledgeAccessNotice", RendererDocumentOwner::destroyed(), acknowledgement())
        .await
        .unwrap_err();
    assert!(err.contains("application changed before Bot access was confirmed"), "unexpected: {err}");
}

/// ts: onboarding's first-Bot acceptance asks main to keep a review-first choice, for the desktop audience only
#[tokio::test]
async fn onboarding_first_bot_acceptance_keeps_review_first_choice_for_desktop_only() {
    let (registry, calls, _) = setup(None, None, false);
    registry.invoke_live("bots:acceptFirstBotAccess", acknowledgement()).await.unwrap();
    {
        let recorded = calls.lock().unwrap();
        let call = recorded.iter().find(|c| c.method == "acknowledgeNotice").unwrap();
        assert_eq!(call.audience_id.as_deref(), Some(DESKTOP));
        assert_eq!(call.keep_review_first, Some(true));
    }
    let err = registry
        .invoke_live(
            "bots:acceptFirstBotAccess",
            json!({ "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": "customize_first", "confirmedForeground": true }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid first Bot access"), "unexpected: {err}");

    let err = registry
        .invoke("bots:acceptFirstBotAccess", RendererDocumentOwner::destroyed(), acknowledgement())
        .await
        .unwrap_err();
    assert!(err.contains("changed before Bot access was confirmed"), "unexpected: {err}");
}

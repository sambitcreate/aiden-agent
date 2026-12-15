//! Bot identity, access, and one-time notice IPC handlers.
//! Port of `main/handlers/bot-access.ts`.
//!
//! Every audience id is chosen here in main: the desktop document always acts
//! as the fixed desktop audience. Renderer input never names an audience.

use std::sync::Arc;

use aiden_bots::capability::shared::{
    BotAccessUpdate, BotNoticeAcknowledgement, BotNoticeDecision, parse_bot_notice_acknowledgement,
};
use aiden_bots::types::BotCreateInput;
use aiden_json::{Value, json};
use async_trait::async_trait;

use crate::bot_params::{
    parse_bot_access_update_input, parse_bot_create_with_access, parse_bot_id, parse_bot_model_thinking_levels_input,
};
use crate::bot_renderer_errors::{BotHandlerError, bot_access_update_renderer_error, bot_create_renderer_error};
use crate::ipc::{HandlerRegistrar, IpcResult, RendererDocumentOwner, to_serde_value};

/// Options passed to `BotAccessServicePort::acknowledge_notice`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AcknowledgeNoticeOptions {
    pub keep_review_first: bool,
}

/// Request passed to `BotAccessServicePort::create_bot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateBotRequest {
    pub audience_id: String,
    pub bot: BotCreateInput,
    pub access: BotAccessUpdate,
    pub source: String,
}

/// Request passed to `BotAccessServicePort::update_bot_access`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateBotAccessRequest {
    pub audience_id: String,
    pub bot_id: String,
    pub expected_revision: String,
    pub access: BotAccessUpdate,
}

/// Assert-current callback for notice acknowledgement.
pub type OwnerCheck = Arc<dyn Fn() -> Result<(), BotHandlerError> + Send + Sync>;

/// Host port over `BotApplicationService` for `register_bot_access_handlers`.
#[async_trait]
pub trait BotAccessServicePort: Send + Sync {
    async fn notice_status(&self, audience_id: &str) -> Result<Value, BotHandlerError>;
    async fn acknowledge_notice(
        &self,
        audience_id: &str,
        acknowledgement: BotNoticeAcknowledgement,
        assert_current: OwnerCheck,
        options: AcknowledgeNoticeOptions,
    ) -> Result<Value, BotHandlerError>;
    async fn create_bot(&self, input: CreateBotRequest) -> Result<Value, BotHandlerError>;
    async fn capability_catalog(&self, audience_id: &str, bot_id: Option<&str>) -> Result<Value, BotHandlerError>;
    async fn model_thinking_levels(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        provider_id: &str,
        model_id: &str,
    ) -> Result<Value, BotHandlerError>;
    async fn get_bot_access(&self, bot_id: &str) -> Result<Value, BotHandlerError>;
    async fn bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, BotHandlerError>;
    async fn model_selection(&self, audience_id: &str, bot_id: &str) -> Result<Value, BotHandlerError>;
    async fn vision_model_selection(&self, audience_id: &str, bot_id: &str) -> Result<Option<Value>, BotHandlerError>;
    async fn update_bot_access(&self, input: UpdateBotAccessRequest) -> Result<Value, BotHandlerError>;
}

/// Callback resolving the active renderer document owner for Bot access handlers.
pub type ResolveOwnerFn = Arc<dyn Fn(&RendererDocumentOwner) -> IpcResult<RendererDocumentOwner> + Send + Sync>;

/// Structured warning callback for Bot access handlers.
pub type BotAccessWarnFn = Arc<dyn Fn(&str, &BotHandlerError) + Send + Sync>;

/// Dependencies for `register_bot_access_handlers`.
pub struct BotAccessHandlerDeps {
    pub service: Arc<dyn BotAccessServicePort>,
    /// The fixed audience every desktop document acts as.
    pub desktop_audience_id: String,
    /// Optional document-owner check override (returns Err if no active document).
    pub resolve_owner: ResolveOwnerFn,
    pub warn: BotAccessWarnFn,
}

/// Register the 8 Bot access & creation IPC channels.
pub fn register_bot_access_handlers<R: HandlerRegistrar>(registrar: &mut R, deps: BotAccessHandlerDeps) {
    let service = deps.service;
    let audience = Arc::new(deps.desktop_audience_id);
    let resolve_owner = deps.resolve_owner;
    let warn = deps.warn;

    let make_owner_check = move |owner: &RendererDocumentOwner| -> IpcResult<OwnerCheck> {
        let resolved = (resolve_owner)(owner)?;
        Ok(Arc::new(move || {
            if resolved.is_destroyed() {
                return Err(BotHandlerError::Other(
                    "The application changed before Bot access was confirmed.".to_owned(),
                ));
            }
            Ok(())
        }))
    };

    // bots:getAccessNotice
    {
        let service = service.clone();
        let audience = audience.clone();
        registrar.register(
            "bots:getAccessNotice",
            Arc::new(move |_owner, _input| {
                let service = service.clone();
                let audience = audience.clone();
                Box::pin(async move { service.notice_status(&audience).await.map_err(|e| e.to_string()) })
            }),
        );
    }

    // bots:acknowledgeAccessNotice
    {
        let service = service.clone();
        let audience = audience.clone();
        let make_check = make_owner_check.clone();
        registrar.register(
            "bots:acknowledgeAccessNotice",
            Arc::new(move |owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                let make_check = make_check.clone();
                Box::pin(async move {
                    let assert_current = make_check(&owner)?;
                    let ack = parse_bot_notice_acknowledgement(&to_serde_value(&input)).map_err(|e| e.to_string())?;
                    service
                        .acknowledge_notice(&audience, ack, assert_current, AcknowledgeNoticeOptions::default())
                        .await
                        .map_err(|e| e.to_string())
                })
            }),
        );
    }

    // bots:acceptFirstBotAccess
    {
        let service = service.clone();
        let audience = audience.clone();
        let make_check = make_owner_check;
        registrar.register(
            "bots:acceptFirstBotAccess",
            Arc::new(move |owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                let make_check = make_check.clone();
                Box::pin(async move {
                    let assert_current = make_check(&owner)?;
                    let ack = parse_bot_notice_acknowledgement(&to_serde_value(&input)).map_err(|e| e.to_string())?;
                    if ack.decision != BotNoticeDecision::ContinueFull {
                        return Err("Invalid first Bot access acceptance.".to_owned());
                    }
                    service
                        .acknowledge_notice(
                            &audience,
                            ack,
                            assert_current,
                            AcknowledgeNoticeOptions { keep_review_first: true },
                        )
                        .await
                        .map_err(|e| e.to_string())
                })
            }),
        );
    }

    // bots:create
    {
        let service = service.clone();
        let audience = audience.clone();
        registrar.register(
            "bots:create",
            Arc::new(move |_owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                let warn = warn.clone();
                Box::pin(async move {
                    let parsed = parse_bot_create_with_access(&input)?;
                    match service
                        .create_bot(CreateBotRequest {
                            audience_id: (*audience).clone(),
                            bot: parsed.bot,
                            access: parsed.access,
                            source: "new".to_owned(),
                        })
                        .await
                    {
                        Ok(value) => Ok(value),
                        Err(err) => {
                            (warn)("Bot creation failed.", &err);
                            Err(bot_create_renderer_error(err))
                        }
                    }
                })
            }),
        );
    }

    // bots:getCapabilityCatalog
    {
        let service = service.clone();
        let audience = audience.clone();
        registrar.register(
            "bots:getCapabilityCatalog",
            Arc::new(move |_owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                Box::pin(async move {
                    let bot_id = if input.is_null() { None } else { Some(parse_bot_id(&input)?) };
                    service.capability_catalog(&audience, bot_id.as_deref()).await.map_err(|e| e.to_string())
                })
            }),
        );
    }

    // bots:getModelThinkingLevels
    {
        let service = service.clone();
        let audience = audience.clone();
        registrar.register(
            "bots:getModelThinkingLevels",
            Arc::new(move |_owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                Box::pin(async move {
                    let parsed = parse_bot_model_thinking_levels_input(&input)?;
                    service
                        .model_thinking_levels(
                            &audience,
                            parsed.bot_id.as_deref(),
                            &parsed.provider_id,
                            &parsed.model_id,
                        )
                        .await
                        .map_err(|e| e.to_string())
                })
            }),
        );
    }

    // bots:getBotAccess
    {
        let service = service.clone();
        let audience = audience.clone();
        registrar.register(
            "bots:getBotAccess",
            Arc::new(move |_owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                Box::pin(async move {
                    let bot_id = parse_bot_id(&input)?;
                    let (access, model_selection, vision_model_selection, web_search_enabled) = tokio::try_join!(
                        service.get_bot_access(&bot_id),
                        service.model_selection(&audience, &bot_id),
                        service.vision_model_selection(&audience, &bot_id),
                        service.bot_web_search_enabled(&bot_id),
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({
                        "access": access,
                        "modelSelection": model_selection,
                        "visionModelSelection": vision_model_selection,
                        "webSearchEnabled": web_search_enabled,
                    }))
                })
            }),
        );
    }

    // bots:updateBotAccess
    {
        registrar.register(
            "bots:updateBotAccess",
            Arc::new(move |_owner, input| {
                let service = service.clone();
                let audience = audience.clone();
                Box::pin(async move {
                    let parsed = parse_bot_access_update_input(&input)?;
                    service
                        .update_bot_access(UpdateBotAccessRequest {
                            audience_id: (*audience).clone(),
                            bot_id: parsed.bot_id,
                            expected_revision: parsed.expected_revision,
                            access: parsed.access,
                        })
                        .await
                        .map_err(bot_access_update_renderer_error)
                })
            }),
        );
    }
}

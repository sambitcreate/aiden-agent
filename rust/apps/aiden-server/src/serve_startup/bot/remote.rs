//! The Bots of this server for paired phones and computers (`createCliRemoteBots` in
//! `packages/cli/src/remote-bots.ts:167-330`).

use aiden_bots::inbox_projection::{
    BotInboxBatchItem, BotInboxChatMeta, BotInboxProjectionDeps, BotInboxProjectionService, BotInboxQuery,
    merge_bot_inbox_activity_previews,
};
use aiden_bots::runtime_authority::assert_bot_runtime_provider_selection;
use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLease;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::files::{AidenRemoteBotFileService, BotFileChatLookup};
use aiden_remote_server::bots::handoffs::BotHandoffAudience;
use aiden_remote_server::bots::service::{BotAvatarAdapterPort, BotProviderLease, BotProviderSelection};
use aiden_remote_server::bots::session::{project_bot_session_state, state_from_runtime};

use super::super::*;
use super::authority::AdmittedBot;
use super::inventory::blocking_here;

fn host_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

/// What a phone's Bot service needs of the rest of this server.
pub(in crate::serve_startup) struct RemoteBotDeps<'a> {
    /// Remembers what phones asked every service of this server, so that a repeated request is never
    /// carried out twice.
    pub(in crate::serve_startup) operations: &'a OperationLedger,
    /// What each chat does now, for the device that asks.
    pub(in crate::serve_startup) streams: StreamService,
    /// The models of this server, and its usual one.
    pub(in crate::serve_startup) models: Arc<dyn ModelsPort>,
}

struct MessagingSwitch(Arc<CliBots>);

impl BotMessagingSwitch for MessagingSwitch {
    fn enabled(&self) -> BoxFut<'_, HostResult<bool>> {
        Box::pin(async move { Ok(self.0.global_bot_messaging_enabled()) })
    }

    fn set_enabled(&self, value: bool) -> BoxFut<'_, HostResult<bool>> {
        Box::pin(async move {
            self.0.set_global_bot_messaging(value).map_err(HostError::msg)?;
            Ok(value)
        })
    }
}

struct BotChatLookup(Arc<ChatStore>);

impl BotFileChatLookup for BotChatLookup {
    fn bot_id_for_chat(&self, chat_id: &str) -> BoxFut<'_, HostResult<Option<String>>> {
        let chat = self.0.get(chat_id).map_err(host_error);
        Box::pin(async move {
            Ok(chat?.and_then(|chat| chat.get("botId").and_then(aiden_json::Value::as_str).map(str::to_owned)))
        })
    }
}

fn chat_row(chat: &aiden_json::Object) -> Option<BotInboxChatMeta> {
    let text = |key: &str| chat.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
    let at = |key: &str| chat.get(key).and_then(aiden_json::Value::as_i64);
    Some(BotInboxChatMeta {
        id: text("id")?,
        title: text("title").unwrap_or_default(),
        bot_id: text("botId"),
        has_feature_owner: chat.get("owner").is_some_and(|owner| !owner.is_null()),
        created_at: at("createdAt")?,
        updated_at: at("updatedAt")?,
        preview: text("preview"),
    })
}

/// What a chat does now, as `projectChatActivities` says it.
fn activity(row: &aiden_json::Value) -> Option<BotInboxBatchItem> {
    Some(BotInboxBatchItem {
        chat_id: row.get("chatId")?.as_str()?.to_owned(),
        activity_state: row.get("activityState")?.as_str()?.to_owned(),
        can_respond_to_approval: row.get("canRespondToApproval")?.as_bool()?,
        preview: None,
    })
}

/// The provider and model new chats of this server start with (`models.resolve()`).
fn usual_model(models: &dyn ModelsPort) -> HostResult<(String, String)> {
    let listed = models.list()?;
    let usual = |key: &str| listed.get("defaults")?.get(key)?.as_str().map(str::to_owned);
    usual("providerId").zip(usual("modelId")).ok_or_else(|| {
        let message = "Choose a configured Aiden provider and model before starting this turn.";
        HostError::service(ErrorCode::InvalidRequest, message, 400)
    })
}

fn selection_stale(message: &str) -> HostError {
    aiden_remote_host::ServiceError::new(ErrorCode::OperationStale, message, 409).retryable().into()
}

const CHOOSE_AGAIN: &str = "Refresh the Bot capability list and choose an available model.";

/// Ends the lease on every way out.
struct HeldInventory(Arc<BotRuntimeInventoryLease>);

impl Drop for HeldInventory {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl CliBots {
    /// One page of the Bot conversations a phone lists, with what each is doing.
    async fn conversations(
        &self,
        streams: StreamService,
        device: String,
        asked: aiden_json::Value,
    ) -> HostResult<aiden_json::Value> {
        let (application, chats) = (self.application.clone(), Arc::clone(&self.chat_store));
        let page = tokio::task::spawn_blocking(move || {
            let text = |key: &str| asked.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
            let limit = asked.get("limit").and_then(aiden_json::Value::as_i64);
            let query = BotInboxQuery {
                query: text("query"),
                bot_id: text("botId"),
                limit: limit.and_then(|limit| usize::try_from(limit).ok()),
                cursor: text("cursor"),
            };
            BotInboxProjectionService::new(BotInboxProjectionDeps {
                list_bots: Box::new(move || application.list().map_err(|error| error.to_string())),
                list_chat_metadata: Box::new(move || {
                    let rows = chats.list_summary_metadata().map_err(|error| error.to_string())?;
                    Ok(rows.iter().filter_map(chat_row).collect())
                }),
                project_batch: Box::new(move |request| {
                    let ids: Vec<&str> = request.iter().map(|row| row.chat_id.as_str()).collect();
                    let doing = streams.project_chat_activities(&device, &ids).map_err(|error| error.to_string())?;
                    let doing: Option<Vec<BotInboxBatchItem>> = doing.iter().map(activity).collect();
                    let doing = doing.ok_or_else(|| "The Bot inbox activity is invalid.".to_owned())?;
                    Ok(merge_bot_inbox_activity_previews(request, &doing))
                }),
            })
            .list(&query)
        });
        let page = page.await.map_err(host_error)?.map_err(|error| HostError::msg(error.0))?;
        aiden_json::to_value(&page).map_err(host_error)
    }

    /// The provider and model a phone chose by their opaque ids, or this server's usual ones, held until
    /// the chat is saved (`resolveProviderModel`, `remote-bots.ts:250-296`).
    async fn chosen_model(
        self: &Arc<Self>,
        models: &Arc<dyn ModelsPort>,
        asked: BotProviderSelection,
    ) -> Result<BotProviderLease, BotServiceError> {
        let lease = HeldInventory(Arc::new(self.inventory_files.lease()));
        let usual = if asked.provider_id.is_none() || asked.model_id.is_none() {
            Some(blocking_here(|| usual_model(models.as_ref()))?)
        } else {
            None
        };
        let bots = Arc::clone(self);
        let (audience_id, bot_id) = (asked.audience_id.clone(), asked.bot_id.clone());
        let snapshot = tokio::task::spawn_blocking(move || {
            let kept = bots.capability_store.get_bot_binding(&bot_id).map_err(host_error)?;
            bots.catalog.snapshot_for(&audience_id, &bot_id, kept).map_err(host_error)
        });
        let snapshot = snapshot.await.map_err(host_error)??;
        lease.0.assert_current().map_err(|_| selection_stale(CHOOSE_AGAIN))?;
        let is = |chosen: Option<&String>, option: &str, source: &str, usual: Option<&str>| {
            chosen.map_or_else(|| usual == Some(source), |chosen| chosen == option)
        };
        let provider = snapshot.resources.providers.iter().find(|provider| {
            let usual = usual.as_ref().map(|usual| usual.0.as_str());
            is(asked.provider_id.as_ref(), &provider.option.id, &provider.source_id, usual)
        });
        let model = provider.and_then(|provider| {
            provider.models.iter().find(|model| {
                let usual = usual.as_ref().map(|usual| usual.1.as_str());
                is(asked.model_id.as_ref(), &model.option.id, &model.source_id, usual)
            })
        });
        let (Some(provider), Some(model)) =
            (provider.filter(|provider| provider.option.available), model.filter(|model| model.option.available))
        else {
            return Err(selection_stale(CHOOSE_AGAIN).into());
        };
        let held = Arc::clone(&lease.0);
        Ok(BotProviderLease {
            provider_id: provider.source_id.clone(),
            model: model.source_id.clone(),
            assert_current: Some(Arc::new(move || held.assert_current().map_err(|_| selection_stale(CHOOSE_AGAIN)))),
            release: Some(Box::new(move || drop(lease))),
        })
    }

    pub(in crate::serve_startup) fn remote_bot_service(
        self: &Arc<Self>,
        deps: RemoteBotDeps<'_>,
    ) -> Arc<AidenRemoteBotService> {
        let mut options = BotServiceOptions::new(Arc::new(CliRemoteBotPort {
            app: self.application.clone(),
            chats: Arc::clone(&self.chat_store),
            models: Arc::clone(&self.capability_store),
            changes: self.mutation_gate.clone(),
        }));
        options.idempotency = Some(deps.operations.ledger.clone());
        options.persist_idempotency = Some(Arc::clone(&deps.operations.persist));
        options.avatar = Some(Arc::new(BotAvatarAdapterPort(self.avatars.adapter())));
        if self.is_durable_active() {
            options.messaging = Some(Arc::new(MessagingSwitch(Arc::clone(self))));
            let bots = Arc::clone(self);
            options.delete_bot = Some(Arc::new(move |bot_id| {
                let bots = Arc::clone(&bots);
                Box::pin(async move { bots.delete_bot(&bot_id).await.map_err(|error| HostError::msg(error).into()) })
            }));
            let service = self.bot_service.clone();
            options.session_states = Some(Arc::new(move |bot_ids| {
                let service = service.clone();
                Box::pin(async move {
                    let mut states = HashMap::with_capacity(bot_ids.len());
                    for bot_id in bot_ids {
                        // One Bot whose conversation can't be read is listed without its state. main
                        // answers with no Bots at all.
                        let state = match service.state(&bot_id).await {
                            Ok(state) => state,
                            Err(error) => {
                                eprintln!("aiden: the state of Bot {bot_id} could not be read: {error}");
                                continue;
                            }
                        };
                        let audience = BotHandoffAudience { handoffs: true };
                        let shown = project_bot_session_state(&state_from_runtime(&state), audience);
                        if let Some(state) = shown.get("state").and_then(aiden_json::Value::as_str) {
                            states.insert(bot_id, state.to_owned());
                        }
                    }
                    Ok(states)
                })
            }));
        }
        let bots = Arc::clone(self);
        let models = deps.models;
        options.resolve_provider_model = Some(Arc::new(move |asked| {
            let (bots, models) = (Arc::clone(&bots), Arc::clone(&models));
            Box::pin(async move { bots.chosen_model(&models, asked).await })
        }));
        let bots = Arc::clone(self);
        let streams = deps.streams;
        options.inbox = Some(Arc::new(move |device, asked| {
            let (bots, streams) = (Arc::clone(&bots), streams.clone());
            Box::pin(async move { bots.conversations(streams, device, asked).await })
        }));
        options.log = Some(Arc::new(|message, error| eprintln!("aiden: {message} ({error})")));
        Arc::new(AidenRemoteBotService::new(options))
    }

    /// The files of the Bots' conversations (`remote-bots.ts:297-302`).
    pub(in crate::serve_startup) fn remote_bot_files(&self, instance_id: &str) -> Arc<AidenRemoteBotFileService> {
        Arc::new(AidenRemoteBotFileService::new(
            instance_id,
            CLI_BOT_OWNER_AUDIENCE_ID,
            Arc::new(self.authority.clone()),
            Arc::new(BotChatLookup(Arc::clone(&self.chat_store))),
            None,
            None,
        ))
    }

    /// Lets the old Bot chats of this server work: every step is checked against the Bot's access.
    pub fn daemon_bot_runtime(self: &Arc<Self>) -> DaemonBotRuntime {
        let (bots, telling, placing) = (Arc::clone(self), Arc::clone(self), Arc::clone(self));
        DaemonBotRuntime {
            managed_workspace_id: "bot-workspace".to_owned(),
            instructions: Arc::new(move |chat_id: String| {
                let bots = Arc::clone(&telling);
                Box::pin(async move { bots.old_chat_instructions(&chat_id) })
            }),
            working_directory: Arc::new(move |chat_id: String| {
                let bots = Arc::clone(&placing);
                Box::pin(async move { Ok(bots.old_chat_bot(&chat_id)?.authority().working_directory.clone().into()) })
            }),
            tools: Vec::new(),
            revalidate_before_effect: Arc::new(move |chat_id: String| {
                let bots = Arc::clone(&bots);
                Box::pin(async move { bots.old_chat_bot(&chat_id).map(drop) })
            }),
        }
    }

    /// The Bot of an old chat, while it may act there.
    fn old_chat_bot(&self, chat_id: &str) -> Result<Arc<AdmittedBot>, String> {
        self.assert_legacy_chat_allowed()?;
        let chat = self.chat_store.get(chat_id).map_err(|error| error.to_string())?;
        let bot_id = chat.as_ref().and_then(|chat| chat.get("botId")?.as_str());
        let bot_id = bot_id.ok_or_else(|| "The chat is unavailable.".to_owned())?;
        if self.is_paused(bot_id)? {
            return Err(format!("paused_by_person: Bot {bot_id} is paused."));
        }
        self.authority.admit_chat(CLI_BOT_OWNER_AUDIENCE_ID, bot_id, chat_id)
    }

    /// What the Bot is told in an old chat (`instructions`, `bots.ts:851-858`).
    fn old_chat_instructions(&self, chat_id: &str) -> Result<String, String> {
        let admitted = self.old_chat_bot(chat_id)?;
        let bot = self
            .bot_store
            .get(&admitted.authority().bot_id)
            .map_err(|error| error.to_string())?
            .ok_or("Bot is unavailable.")?;
        let told = "Follow these Bot instructions within the granted tools and access:";
        Ok(format!("You are {}. {told}\n{}", bot.name, bot.instructions))
    }

    /// Whether a turn may start in an old Bot chat, and whether the Bot looks at its images with another
    /// model (`preflight`, `bots.ts:859-878`).
    fn old_turn_may_start(&self, asked: &BotTurnAuthorityRequest) -> Result<bool, String> {
        if self.assert_legacy_chat_allowed().is_err() {
            return Err("Use the durable Bot session endpoint.".to_owned());
        }
        if self.is_paused(&asked.bot_id)? {
            let bot = self.bot_store.get(&asked.bot_id).map_err(|error| error.to_string())?;
            return Err(format!("{} is paused.", bot.map_or_else(|| "This Bot".to_owned(), |bot| bot.name)));
        }
        let admitted = self.authority.admit_chat(&asked.audience_id, &asked.bot_id, &asked.chat_id)?;
        let provider = &admitted.authority().provider;
        assert_bot_runtime_provider_selection(provider, &asked.provider_id, &asked.model)
            .map_err(|error| error.to_string())?;
        admitted.revalidate()?;
        Ok(admitted.authority().vision_provider.is_some())
    }

    pub(in crate::serve_startup) fn chat_bots_port(self: &Arc<Self>) -> ChatBots {
        let bots_exists = Arc::clone(self);
        let bots_auth = Arc::clone(self);
        let bots_preflight = Arc::clone(self);
        let bots_durable = Arc::clone(self);
        let pauses = Arc::clone(&self.pauses);
        let lookup = Arc::new(BotChatLookup(Arc::clone(&self.chat_store)));
        ChatBots {
            exists: Some(Arc::new(move |bot_id: &str| {
                bots_exists.bot_store.get(bot_id).map(|bot| bot.is_some()).map_err(host_error)
            })),
            audience: Some(Arc::new(|_device_id: &str| CLI_BOT_OWNER_AUDIENCE_ID.to_owned())),
            durable_sessions: Some(Arc::new(move || bots_durable.assert_legacy_chat_allowed().is_err())),
            paused: Some(Arc::new(move |bot_id: String| {
                let paused = pauses.get(&bot_id).map(|pause| pause.is_some()).map_err(host_error);
                Box::pin(async move { paused })
            })),
            bot_of_chat: Some(Arc::new(move |chat_id: String| {
                let lookup = Arc::clone(&lookup);
                Box::pin(async move { lookup.bot_id_for_chat(&chat_id).await })
            })),
            retained_authorizer: Some(Arc::new(move |asked: RetainedBotChatRequest| {
                let bots = Arc::clone(&bots_auth);
                Box::pin(async move {
                    let write = asked.access == ChatAccess::Write;
                    if write && bots.assert_legacy_chat_allowed().is_err() {
                        return Ok(false);
                    }
                    let access = if write { "write" } else { "read" };
                    Ok(blocking_here(|| {
                        let (bot_id, chat_id) = (&asked.bot_id, &asked.chat_id);
                        bots.application.authorize_retained_chat(CLI_BOT_OWNER_AUDIENCE_ID, bot_id, chat_id, access)
                    }))
                })
            })),
            turn_preflight: Some(Arc::new(move |asked: BotTurnAuthorityRequest| {
                let bots = Arc::clone(&bots_preflight);
                Box::pin(async move { bots.old_turn_may_start(&asked).map_err(HostError::msg) })
            })),
            ..ChatBots::default()
        }
    }
}

/// The shared Bot service behind the phones' Bot routes. It reads and writes files, so it works off the
/// async threads.
struct CliRemoteBotPort {
    app: BotApplicationService,
    chats: Arc<ChatStore>,
    models: Arc<BotCapabilityStore>,
    /// Every change of a Bot waits for the one before it.
    changes: BotMutationGate,
}

async fn asked<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BotApplicationError> + Send + 'static,
) -> Result<T, BotServiceError> {
    let answer = tokio::task::spawn_blocking(work).await;
    answer.map_err(host_error)?.map_err(BotServiceError::from)
}

fn wire<T: serde::Serialize>(value: &T) -> Result<aiden_json::Value, BotServiceError> {
    let text = serde_json::to_string(value).map_err(host_error)?;
    aiden_json::parse(&text).map_err(|error| host_error(error).into())
}

fn saved_chat(chats: &ChatStore, chat_id: &str) -> Result<aiden_json::Object, BotApplicationError> {
    let chat = chats.get(chat_id).map_err(|error| BotApplicationError::Other(error.to_string()))?;
    chat.ok_or_else(|| BotApplicationError::Other("This Bot chat is unavailable.".to_owned()))
}

fn access_of(access: &aiden_json::Value) -> Result<AppBotAccessUpdate, BotServiceError> {
    parse_bot_access_update_value(&aiden_json_to_serde(access)).map_err(|_| BotServiceError::CapabilityValidation)
}

impl BotApplicationPort for CliRemoteBotPort {
    fn list(&self) -> BoxFut<'_, Result<Vec<BotDefinition>, BotServiceError>> {
        let app = self.app.clone();
        Box::pin(asked(move || app.list()))
    }

    fn get<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<Option<BotDefinition>, BotServiceError>> {
        let (app, bot_id) = (self.app.clone(), bot_id.to_owned());
        Box::pin(asked(move || app.get(&bot_id)))
    }

    fn create_bot<'a>(
        &'a self,
        audience_id: &'a str,
        bot: BotCreateInput,
        access: Option<aiden_json::Value>,
    ) -> BoxFut<'a, Result<BotDefinition, BotServiceError>> {
        let (app, audience_id) = (self.app.clone(), audience_id.to_owned());
        Box::pin(async move {
            let input = CreateBotApplicationInput {
                audience_id,
                bot_id: None,
                bot,
                preset_id: None,
                source: None,
                access: access.as_ref().map(access_of).transpose()?,
                grant_full_web_search: false,
            };
            asked(move || app.create_bot(input)).await
        })
    }

    fn update_bot(&self, input: BotUpdateInput) -> BoxFut<'_, Result<BotDefinition, BotServiceError>> {
        let app = self.app.clone();
        Box::pin(asked(move || app.update_bot(&input)))
    }

    fn create_chat(&self, input: BotChatCreate) -> BoxFut<'_, Result<aiden_json::Object, BotServiceError>> {
        let (app, chats) = (self.app.clone(), Arc::clone(&self.chats));
        Box::pin(asked(move || {
            // The chosen model must still be on offer when the chat is saved.
            let assert_current = input.assert_current.map(|check| {
                Arc::new(move || check().map_err(|e| BotApplicationError::InventoryLeaseInvalid(e.to_string())))
                    as Arc<dyn Fn() -> Result<(), BotApplicationError> + Send + Sync>
            });
            let chat = app.create_chat(&CreateBotChatInput {
                audience_id: input.audience_id,
                bot_id: input.bot_id,
                provider_id: input.provider_id,
                model: input.model,
                chat_id: None,
                assert_current,
            })?;
            saved_chat(&chats, &chat.id)
        }))
    }

    fn canonical_chat<'a>(
        &'a self,
        bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<aiden_json::Object>, BotServiceError>> {
        let (app, chats, bot_id) = (self.app.clone(), Arc::clone(&self.chats), bot_id.to_owned());
        Box::pin(asked(move || app.get_canonical_chat(&bot_id)?.map(|chat| saved_chat(&chats, &chat.id)).transpose()))
    }

    fn capability_catalog<'a>(
        &'a self,
        audience_id: &'a str,
        bot_id: Option<&'a str>,
    ) -> BoxFut<'a, Result<aiden_json::Value, BotServiceError>> {
        let (app, audience_id) = (self.app.clone(), audience_id.to_owned());
        let bot_id = bot_id.map(str::to_owned);
        Box::pin(async move { wire(&asked(move || app.capability_catalog(&audience_id, bot_id.as_deref())).await?) })
    }

    fn bot_access<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, Result<aiden_json::Value, BotServiceError>> {
        let (app, bot_id) = (self.app.clone(), bot_id.to_owned());
        Box::pin(async move { wire(&asked(move || app.bot_access(&bot_id)).await?) })
    }

    fn update_bot_access(&self, change: BotAccessChange) -> BoxFut<'_, Result<aiden_json::Value, BotServiceError>> {
        let app = self.app.clone();
        Box::pin(async move {
            let input = UpdateBotAccessInput {
                access: access_of(&change.access)?,
                audience_id: change.audience_id,
                bot_id: change.bot_id,
                expected_revision: change.expected_revision,
                refuse_drifted_grants: None,
                no_wider_than_full: change.no_wider_than_full,
            };
            wire(&asked(move || app.update_bot_access(&input)).await?)
        })
    }

    fn model_selection<'a>(
        &'a self,
        audience_id: &'a str,
        bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<aiden_json::Value>, BotServiceError>> {
        let (app, audience_id, bot_id) = (self.app.clone(), audience_id.to_owned(), bot_id.to_owned());
        Box::pin(async move {
            let chosen = asked(move || app.model_selection(&audience_id, &bot_id)).await?;
            Ok(chosen
                .map(|(provider_id, model_id)| aiden_json::json!({ "providerId": provider_id, "modelId": model_id })))
        })
    }

    fn vision_model_selection<'a>(
        &'a self,
        _audience_id: &'a str,
        bot_id: &'a str,
    ) -> BoxFut<'a, Result<Option<aiden_json::Value>, BotServiceError>> {
        let (store, bot_id) = (Arc::clone(&self.models), bot_id.to_owned());
        Box::pin(async move {
            let chosen = tokio::task::spawn_blocking(move || store.get_bot_vision_model_authority(&bot_id)).await;
            let chosen = chosen.map_err(host_error)?.map_err(BotServiceError::from)?;
            Ok(chosen.map(|chosen| {
                let chosen = chosen.selection;
                aiden_json::json!({ "providerId": chosen.provider_id, "modelId": chosen.model_id })
            }))
        })
    }

    fn supports_bot_mutation(&self) -> bool {
        true
    }

    fn with_bot_mutation<'a>(
        &'a self,
        bot_id: &'a str,
        change: BoxFut<'a, Result<aiden_json::Value, BotServiceError>>,
    ) -> BoxFut<'a, Result<aiden_json::Value, BotServiceError>> {
        Box::pin(async move {
            let runtime = tokio::runtime::Handle::current();
            blocking_here(|| self.changes.run(bot_id, || runtime.block_on(change)))
        })
    }
}

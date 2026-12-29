//! The Bots a phone can make from a template (`presets` in packages/cli/src/bot-durable.ts:736-767).

use aiden_bot_runtime::bot_starter::creation_keys::{BotCreationKeyStore, find_bot_by_creation_key};
use aiden_bot_runtime::bot_starter::{BotStartOptions, BotStarterBot, BotStarterDeps, create_bot_starter};
use aiden_bots::application_service::new_bot_id;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{PresetCreateOutcome, PresetData, PresetsPort, builtin_presets};

use super::super::*;

/// The starter of `bots`: its locks stop two phones from making the same template twice.
fn starter(bots: &Arc<CliBots>) -> BotStarter {
    let keys = Arc::new(BotCreationKeyStore::at(&bots.agent_dir));
    let (reserve, store, app) = (Arc::clone(&keys), Arc::clone(&bots.bot_store), bots.application.clone());
    create_bot_starter(BotStarterDeps {
        find_bot_by_creation_key: Arc::new(move |key| {
            let found = find_bot_by_creation_key(&keys, &store, &key);
            Box::pin(async move { found })
        }),
        mint_bot_id: Arc::new(new_bot_id),
        reserve_creation: Arc::new(move |key, bot_id| {
            let reserved = reserve.set(&key, &bot_id);
            Box::pin(async move { reserved })
        }),
        create_bot: Arc::new(move |bot, access, bot_id, preset_id| {
            let input = CreateBotApplicationInput {
                audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
                bot_id: Some(bot_id),
                bot,
                preset_id,
                source: None,
                access,
                grant_full_web_search: false,
            };
            Box::pin(create(app.clone(), input))
        }),
        // Main's server adds none (bot-durable.ts:737-749).
        add_paused_routine: None,
        session: bots.bot_service.clone(),
        on_intro_error: Some(Arc::new(|bot_id, error| {
            let error = aiden_shared::redaction::redact_diagnostic_text(error);
            eprintln!("aiden: Bot {bot_id} could not introduce itself: {error}");
        })),
        on_routine_error: None,
    })
}

async fn create(app: BotApplicationService, input: CreateBotApplicationInput) -> Result<BotStarterBot, String> {
    let made = tokio::task::spawn_blocking(move || app.create_bot(input)).await.map_err(|error| error.to_string())?;
    let bot = made.map_err(|error| error.to_string())?;
    Ok(BotStarterBot { id: bot.id, name: bot.name, instructions: bot.instructions })
}

pub(super) struct ServePresets(pub(super) Arc<CliBots>);

impl PresetsPort for ServePresets {
    fn list(&self) -> Vec<PresetData> {
        builtin_presets()
    }

    fn create(
        &self,
        preset_id: String,
        audience_id: String,
        version: Option<u64>,
    ) -> BoxFut<'static, HostResult<PresetCreateOutcome>> {
        let (starter, app) = (self.0.starter.get_or_init(|| starter(&self.0)).clone(), self.0.application.clone());
        let options = BotStartOptions {
            access: None,
            version: version.map(|version| u32::try_from(version).unwrap_or(u32::MAX)),
            introduce: true,
            // The phone that asks is the one whose answer to the access notice counts.
            create_bot: Some(Arc::new(move |bot, bot_id, preset_id| {
                let input = CreateBotApplicationInput {
                    audience_id: audience_id.clone(),
                    bot_id: Some(bot_id),
                    bot,
                    preset_id: Some(preset_id),
                    source: None,
                    access: None,
                    grant_full_web_search: false,
                };
                Box::pin(create(app.clone(), input))
            })),
        };
        Box::pin(async move {
            let started = starter.start_from_preset(&preset_id, options).await.map_err(|error| {
                if !error.contains("requires an available provider and model") {
                    return HostError::msg(error);
                }
                let message = "Some selected Bot access is unavailable. Refresh and review it on your computer.";
                aiden_remote_host::ServiceError::new(ErrorCode::OperationStale, message, 409).retryable().into()
            })?;
            Ok(PresetCreateOutcome { bot_id: started.bot.id, created: started.created })
        })
    }
}

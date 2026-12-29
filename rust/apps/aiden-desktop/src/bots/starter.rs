//! Templates, the silent first Bot and the self-intro (`main/services/bot-runtime/bot-starter-main.ts`
//! and `main/services/bot-creation-keys.ts`): repeating a creation opens the Bot it already made.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bot_runtime::bot_session_service::BotSessionService;
use aiden_bot_runtime::bot_starter::creation_keys::{BotCreationKeyStore, find_bot_by_creation_key};
use aiden_bot_runtime::bot_starter::{BotPresetRoutine, BotStarter, BotStarterBot, BotStarterDeps, create_bot_starter};
use aiden_bots::application_service::{BotApplicationService, CreateBotApplicationInput, new_bot_id};
use aiden_bots::bot_store::BotStore;
use aiden_bots::scheduled_routines::BotRoutineCreateInput;

use super::routine_events::host_for_profile;
use super::runtime::{DESKTOP_AUDIENCE_ID, DesktopBotRuntime};

/// The starter and its creation keys, one per app.
#[derive(Clone)]
pub struct SharedBotStarter {
    pub keys: Arc<BotCreationKeyStore>,
    pub starter: BotStarter,
}

/// The one starter of this app: its per-key locks are what stop a tap on the Mac and a tap on a
/// phone from making the same template twice.
pub fn shared_starter(runtime: &DesktopBotRuntime) -> SharedBotStarter {
    runtime
        .starter
        .get_or_init(|| {
            let keys = Arc::new(BotCreationKeyStore::at(&runtime.profile_dir));
            let starter = desktop_bot_starter(
                &runtime.profile_dir,
                Arc::clone(&keys),
                Arc::clone(&runtime.bot_store),
                runtime.app_service.clone(),
                runtime.sessions.clone(),
            );
            SharedBotStarter { keys, starter }
        })
        .clone()
}

/// A template's routine, off until the person turns it on (`addPausedRoutine`).
async fn add_paused_routine(profile_dir: PathBuf, bot_id: String, routine: BotPresetRoutine) -> Result<(), String> {
    let host = host_for_profile(&profile_dir).ok_or("Bot routines are still starting.")?;
    tokio::task::spawn_blocking(move || {
        host.routines()
            .create(BotRoutineCreateInput {
                bot_id,
                name: routine.name,
                schedule: routine.schedule,
                prompt: routine.prompt,
                timezone: None,
                source_proposal_id: None,
                wake_up: None,
                enabled: Some(false),
            })
            .map(drop)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn desktop_bot_starter(
    profile_dir: &Path,
    keys: Arc<BotCreationKeyStore>,
    bots: Arc<BotStore>,
    app_service: BotApplicationService,
    session: BotSessionService,
) -> BotStarter {
    let profile_dir = profile_dir.to_path_buf();
    let reserve = Arc::clone(&keys);
    create_bot_starter(BotStarterDeps {
        find_bot_by_creation_key: Arc::new(move |key| {
            let found = find_bot_by_creation_key(&keys, &bots, &key);
            Box::pin(async move { found })
        }),
        mint_bot_id: Arc::new(new_bot_id),
        reserve_creation: Arc::new(move |key, bot_id| {
            let reserved = reserve.set(&key, &bot_id);
            Box::pin(async move { reserved })
        }),
        create_bot: Arc::new(move |bot, access, bot_id, preset_id| {
            let source = if preset_id.is_some() { "template" } else { "onboarding" };
            let created = app_service
                .create_bot(CreateBotApplicationInput {
                    audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                    bot_id: Some(bot_id),
                    bot,
                    preset_id,
                    source: Some(source.to_owned()),
                    access,
                    // Templates and the first Bot say every Bot can search the web.
                    grant_full_web_search: true,
                })
                .map(|bot| BotStarterBot { id: bot.id, name: bot.name, instructions: bot.instructions })
                .map_err(|e| e.to_string());
            Box::pin(async move { created })
        }),
        add_paused_routine: Some(Arc::new(move |bot_id, routine| {
            Box::pin(add_paused_routine(profile_dir.clone(), bot_id, routine))
        })),
        session,
        on_intro_error: Some(Arc::new(|bot_id, error| {
            eprintln!(
                "[bots] Bot {bot_id} could not introduce itself: {}",
                aiden_shared::redaction::redact_diagnostic_text(error)
            );
        })),
        on_routine_error: Some(Arc::new(|bot_id, error| {
            eprintln!(
                "[bots] Bot {bot_id}'s template routine could not be added: {}",
                aiden_shared::redaction::redact_diagnostic_text(error)
            );
        })),
    })
}

//! IPC handler for a Bot's canonical profile photo (`bots:getCanonicalPhoto`).
//! Port of `main/handlers/bots.ts`'s read-only photo projection.
//!
//! The renderer never sees the private avatar store path or manifest: the handler returns only
//! the revision and PNG data URL from [`project_bot_avatar_for_renderer`].

use std::sync::Arc;

use aiden_bots::avatar_store::{
    BotAvatarApplicationAdapter, BotAvatarContent, BotAvatarProjectionSource, BotAvatarView, BotRendererCanonicalPhoto,
    project_bot_avatar_for_renderer,
};
use aiden_bots::types::BotDefinition;
use aiden_json::{Value, json};

use crate::bot_params::parse_bot_id;
use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel name for a Bot's renderer-safe canonical photo.
pub const BOT_CANONICAL_PHOTO_CHANNEL: &str = "bots:getCanonicalPhoto";

/// Bot identity lookup used by [`register_bot_photo_handlers`].
pub trait BotPhotoBotLookup: Send + Sync {
    /// Get the persisted Bot definition, if it still exists.
    fn get(&self, bot_id: &str) -> IpcResult<Option<BotDefinition>>;
}

/// Dependencies for [`register_bot_photo_handlers`].
pub struct BotPhotoHandlerDeps {
    /// Persisted Bot definitions (`BotApplicationService` / `BotStore`).
    pub bots: Arc<dyn BotPhotoBotLookup>,
    /// Canonical avatar adapter over the real `BotAvatarStore`.
    pub avatar: Arc<BotAvatarApplicationAdapter>,
}

struct AvatarProjectionSource<'a> {
    bot: Option<BotDefinition>,
    avatar: &'a BotAvatarApplicationAdapter,
}

impl BotAvatarProjectionSource for AvatarProjectionSource<'_> {
    fn get_bot(&self, _bot_id: &str) -> Result<Option<BotDefinition>, String> {
        Ok(self.bot.clone())
    }

    fn view(&self, bot_id: &str, semantic: aiden_bots::types::BotAvatarAppearance) -> Result<BotAvatarView, String> {
        self.avatar.view(bot_id, semantic).map_err(|error| error.to_string())
    }

    fn content(&self, bot_id: &str, asset_revision: &str) -> Result<BotAvatarContent, String> {
        self.avatar.content(bot_id, asset_revision).map_err(|error| error.to_string())
    }
}

/// Register `bots:getCanonicalPhoto`.
///
/// Matches `projectBotAvatarForRenderer`: a missing Bot, a missing or corrupt photo, or a
/// concurrently replaced one resolves to `null` so the renderer keeps the semantic avatar.
pub fn register_bot_photo_handlers<R: HandlerRegistrar>(registrar: &mut R, deps: BotPhotoHandlerDeps) {
    let bots = deps.bots;
    let avatar = deps.avatar;
    registrar.register(
        BOT_CANONICAL_PHOTO_CHANNEL,
        Arc::new(move |_owner, input| {
            let bots = Arc::clone(&bots);
            let avatar = Arc::clone(&avatar);
            Box::pin(async move {
                let bot_id = parse_bot_id(&input)?;
                let bot = match bots.get(&bot_id) {
                    Ok(bot) => bot,
                    Err(_) => return Ok(Value::Null),
                };
                let source = AvatarProjectionSource { bot, avatar: avatar.as_ref() };
                Ok(projected_photo_value(project_bot_avatar_for_renderer(&bot_id, &source)))
            })
        }),
    );
}

fn projected_photo_value(photo: Option<BotRendererCanonicalPhoto>) -> Value {
    match photo {
        Some(photo) => json!({
            "assetRevision": photo.asset_revision,
            "dataUrl": photo.data_url,
        }),
        None => Value::Null,
    }
}

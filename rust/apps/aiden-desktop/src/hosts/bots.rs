//! `BotsHost` implementation on [`App`].
//!
//! Bridges `aiden-feature-bots` (create flow, profile photo) onto [`crate::bots::DesktopBots`].

use std::collections::BTreeMap;

use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
use aiden_bots::avatar_store::BotAvatarSourceMimeType;
use aiden_bots::capability::shared::BotNoticeStatus;
use aiden_feature_bots::bot_create_flow::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotAccessNotice, BotAccessUpdate, BotCapabilityCatalog, BotCreateHost,
    BotCreateInput, BotCreateUi, BotDefinition as UiBotDefinition, BotModelOption as UiBotModelOption,
    BotProviderOption as UiBotProviderOption, CreateFromPresetInput, NoticeAcknowledgement, PresetCreateResult,
};
use aiden_feature_bots::bot_profile_photo::{
    BotAvatarUploadRequest, BotPhotoUi, BotProfilePhotoHost, BotRendererCanonicalPhoto,
};
use aiden_feature_bots::host::BotsHost;
use aiden_shell_core::route::Route;
use aiden_theme::AppliedAppearance;

use crate::app::App;

/// The UI and the store keep one avatar recipe with the same JSON shape.
fn same_shape<A: serde::Serialize, B: serde::de::DeserializeOwned + Default>(value: &A) -> B {
    serde_json::to_value(value).ok().and_then(|value| serde_json::from_value(value).ok()).unwrap_or_default()
}

fn access_for_service(access: BotAccessUpdate) -> AppBotAccessUpdate {
    AppBotAccessUpdate {
        access_mode: access.access_mode,
        catalog_revision: access.catalog_revision,
        confirmed_foreground: Some(access.confirmed_foreground),
        web_search_enabled: Some(access.web_search_enabled),
        provider_id: access.provider_id,
        model_id: access.model_id,
        custom: None,
        vision_model: access.vision_model.map(|model| Some((model.provider_id, model.model_id))),
    }
}

/// A saved look, as the Bots views draw it.
pub(crate) fn ui_avatar(avatar: &aiden_bots::types::BotAvatarAppearance) -> aiden_feature_bots::sprite::BotAvatar {
    same_shape(avatar)
}

fn map_bot_to_ui(bot: &aiden_bots::types::BotDefinition) -> UiBotDefinition {
    UiBotDefinition {
        id: bot.id.clone(),
        revision: bot.revision.clone(),
        name: bot.name.clone(),
        description: bot.description.clone().unwrap_or_default(),
        instructions: bot.instructions.clone(),
        avatar: same_shape(&bot.avatar),
        created_at: bot.created_at,
        updated_at: bot.updated_at,
    }
}

impl BotCreateHost for App {
    fn create_ui(&self) -> &BotCreateUi {
        &self.bots_ui.create
    }

    fn create_ui_mut(&mut self) -> &mut BotCreateUi {
        &mut self.bots_ui.create
    }

    fn bots_list(&self) -> Vec<UiBotDefinition> {
        self.services.bots.list_bots().unwrap_or_default().iter().map(map_bot_to_ui).collect()
    }

    fn connection_connected(&self, plugin_id: &str) -> bool {
        crate::bots::settings_links::connection_connected(self, plugin_id)
    }

    fn capability_catalog(&self) -> Option<BotCapabilityCatalog> {
        let snap = self
            .services
            .bots
            .runtime
            .capability_catalog_snapshot()
            .inspect_err(|e| eprintln!("[bots] the capability list could not be read: {e}"))
            .ok()?;
        let providers = snap
            .catalog
            .providers
            .into_iter()
            .map(|p| UiBotProviderOption {
                id: p.id,
                label: p.label,
                available: p.available,
                models: p
                    .models
                    .into_iter()
                    .map(|m| UiBotModelOption {
                        id: m.id,
                        label: m.label,
                        available: m.available,
                        supports_images: m.supports_images.unwrap_or(false),
                    })
                    .collect(),
            })
            .collect();
        Some(BotCapabilityCatalog {
            revision: snap.catalog.revision,
            providers,
            notice: match self
                .services
                .bots
                .access_notice()
                .inspect_err(|e| eprintln!("[bots] the access notice could not be read: {e}"))
                .ok()?
            {
                BotNoticeStatus::Pending => BotAccessNotice {
                    version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
                    requires_acknowledgement: true,
                    accepted_at: None,
                    accepted_decision: None,
                },
                BotNoticeStatus::Acknowledged { accepted_at, accepted_decision } => BotAccessNotice {
                    version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
                    requires_acknowledgement: false,
                    accepted_at: Some(accepted_at),
                    accepted_decision: Some(accepted_decision.as_str().to_owned()),
                },
            },
        })
    }

    fn acknowledge_access_notice(&mut self, ack: NoticeAcknowledgement) -> Option<Result<(), String>> {
        if ack.version != BOT_FULL_ACCESS_NOTICE_VERSION || !ack.confirmed_foreground {
            return Some(Err("Review Bot access again before continuing.".to_owned()));
        }
        Some(self.services.bots.acknowledge_notice(&ack.decision, false).map(|_| ()))
    }

    fn create_bot(
        &mut self,
        input: BotCreateInput,
        access: BotAccessUpdate,
    ) -> Option<Result<UiBotDefinition, String>> {
        self.bots_ui.create_calls += 1;
        #[cfg(any(test, debug_assertions))]
        if let Some(err) = self.bots_ui.fail_next_create_error.take() {
            return Some(Err(err));
        }
        let mut bot = aiden_bots::types::BotCreateInput::new(input.name.clone(), input.instructions.clone());
        bot.description = input.description.clone();
        bot.avatar = same_shape(&input.avatar);
        let create = CreateBotApplicationInput {
            audience_id: "desktop:local".to_owned(),
            bot_id: None,
            bot,
            access: Some(access_for_service(access.clone())),
            grant_full_web_search: access.web_search_enabled,
            preset_id: None,
            source: Some("new".to_owned()),
        };
        let res = self
            .services
            .bots
            .runtime
            .app_service
            .create_bot(create)
            .map(|b| {
                self.bots_ui.recorded_creates.push(crate::bots::ui::RecordedBotCreate {
                    bot_id: b.id.clone(),
                    name: input.name,
                    description: input.description,
                    access_mode: access.access_mode,
                    catalog_revision: access.catalog_revision,
                    provider_id: access.provider_id,
                    model_id: access.model_id,
                });
                map_bot_to_ui(&b)
            })
            .map_err(|e| e.to_string());
        if res.is_ok() {
            self.sync();
        }
        Some(res)
    }

    fn introduce(&mut self, bot_id: &str) -> bool {
        self.services.bots.introduce_async(bot_id);
        true
    }

    fn preset_bots(&self) -> BTreeMap<String, String> {
        self.services.bots.preset_bots()
    }

    fn create_from_preset(&mut self, input: CreateFromPresetInput) -> Option<Result<PresetCreateResult, String>> {
        let result = self
            .services
            .bots
            .create_from_preset(&input.preset_id, input.version, input.access.map(access_for_service))
            .map(|(bot, created)| PresetCreateResult { bot: map_bot_to_ui(&bot), created });
        if result.is_ok() {
            self.sync();
        }
        Some(result)
    }

    fn get_bot(&mut self, bot_id: &str) -> Option<Result<Option<UiBotDefinition>, String>> {
        Some(self.services.bots.get_bot(bot_id).map(|opt| opt.as_ref().map(map_bot_to_ui)))
    }

    fn open_chat(&mut self, bot_id: &str) {
        self.bots_ui.create_dialog_open = false;
        self.open_bot_route(bot_id);
    }

    fn navigate_settings(&mut self, section: &str) {
        self.bots_ui.create_dialog_open = false;
        self.navigate(Route::Settings { section: Some(section.to_owned()) });
    }
}

/// A change to the Bot's photo as it is now.
fn photo_mutation(app: &App, bot_id: &str) -> aiden_bots::avatar_store::BotAvatarApplicationMutation {
    aiden_bots::avatar_store::BotAvatarApplicationMutation {
        bot_id: bot_id.to_owned(),
        expected_asset_revision: app.services.bots.photo_revision(bot_id),
        operation_id: app.env.ids.uuid(),
    }
}

impl BotProfilePhotoHost for App {
    fn photo_ui(&self) -> &BotPhotoUi {
        &self.bots_ui.photo_ui
    }

    fn photo_ui_mut(&mut self) -> &mut BotPhotoUi {
        &mut self.bots_ui.photo_ui
    }

    fn bot(&self) -> Option<UiBotDefinition> {
        let id = self.bots_ui.active_bot_id.as_deref()?;
        self.services.bots.get_bot(id).ok().flatten().as_ref().map(map_bot_to_ui)
    }

    fn canonical_photo(&self, bot_id: &str) -> Option<BotRendererCanonicalPhoto> {
        let photo = self.bots_ui.feeds.photo(bot_id)?;
        Some(BotRendererCanonicalPhoto {
            asset_revision: photo.asset_revision.clone(),
            data_url: photo.data_url.clone(),
        })
    }

    fn photo_pixels(&self, bot_id: &str) -> Option<rune::Pixels> {
        self.bots_ui.feeds.photo(bot_id).map(|photo| photo.image.pixels().clone())
    }

    fn set_photo(&mut self, bot_id: &str, upload: BotAvatarUploadRequest) -> Option<Result<(), String>> {
        let mime_type = match upload.mime_type.as_str() {
            "image/png" => BotAvatarSourceMimeType::ImagePng,
            _ => BotAvatarSourceMimeType::ImageJpeg,
        };
        let mutation = photo_mutation(self, bot_id);
        let upload = aiden_bots::avatar_store::BotAvatarUploadRequest { mime_type, data: upload.data };
        Some(self.services.bots.photos().put(mutation, upload).map(|_| ()).map_err(|error| error.to_string()))
    }

    fn remove_photo(&mut self, bot_id: &str) -> Option<Result<(), String>> {
        let mutation = photo_mutation(self, bot_id);
        if mutation.expected_asset_revision.is_none() {
            return Some(Ok(()));
        }
        Some(self.services.bots.photos().delete(mutation).map_err(|error| error.to_string()))
    }

    fn invalidate_bot_canonical_photos(&mut self) {
        self.bots_ui.feeds.forget_photos();
        self.sync();
    }

    fn open_photo_picker(&mut self) {
        self.bots_ui.pick_photo_for = self.bots_ui.active_bot_id.clone();
    }

    fn save_look(&mut self, bot_id: &str, avatar: aiden_feature_bots::sprite::BotAvatar) {
        let avatar = same_shape(&avatar);
        if let Err(error) = self.services.bots.update_bot(bot_id, |input| input.avatar = avatar) {
            self.toast_error_now(&error, None);
        }
        self.sync();
    }

    fn toast_error(&mut self, message: &str) {
        self.toast_error_now(message, None);
    }
}

impl BotsHost for App {
    fn appearance(&self) -> Option<&AppliedAppearance> {
        Some(&self.applied)
    }
}

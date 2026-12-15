//! `FakeBotsHost`: an in-memory [`BotsHost`] for tests, goldens and offscreen renders. Every
//! write is recorded; Data reads answer from the in-memory Bot list, photo map and live snapshot.

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_core::Platform;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};

use crate::bot_create_flow::{
    BOT_PRESETS, BotAccessUpdate, BotCapabilityCatalog, BotCreateHost, BotCreateInput, BotCreateUi, BotDefinition,
    BotPreset, CreateFromPresetInput, NoticeAcknowledgement, PresetCreateResult,
};
use crate::bot_panel::BotLiveSnapshot;
use crate::bot_panel::{
    BotDeleteHost, BotFilesHost, BotLiveHost, BotMemoryHost, BotRoutine, BotRoutinesHost, FilesReply,
    LiveSubscribeReply, MemoryEditInput, RoutineUpdateInput, WorkspaceFileDocument, WorkspaceFileIndex,
    WorkspaceImageDocument,
};
use crate::bot_profile_photo::{BotAvatarUploadRequest, BotPhotoUi, BotProfilePhotoHost, BotRendererCanonicalPhoto};
use crate::bot_sidebar::BotSidebarHost;
use crate::host::BotsHost;
use crate::sprite::BotAvatar;

/// An in-memory Bots host.
pub struct FakeBotsHost {
    /// Injected wall clock (ms).
    pub now: i64,
    /// Platform reported to the feature.
    pub platform: Platform,
    /// Reduce Motion.
    pub reduced: bool,
    /// The create flow's UI state.
    pub create_ui: BotCreateUi,
    /// The Bot list (`bots:list` / `bots:get`).
    pub bots: Vec<BotDefinition>,
    /// `bots:getCapabilityCatalog` (`None` while loading).
    pub catalog: Option<BotCapabilityCatalog>,
    /// `bots:presetBots` (template id -> the Bot it already made).
    pub preset_bots: BTreeMap<String, String>,
    /// Templates listed by the Templates dialog.
    pub templates: Vec<BotPreset>,
    /// Bots created through `create_bot` / `create_from_preset`.
    pub created: Vec<BotDefinition>,
    /// Every `open_chat` call, in order.
    pub opened_chats: Vec<String>,
    /// Every `navigate_settings` call, in order.
    pub navigated_settings: Vec<String>,
    /// The telemetry `introduce` calls.
    pub introduced: Vec<String>,
    /// Acknowledge notices recorded.
    pub acknowledged: Vec<NoticeAcknowledgement>,
    /// Errors for the next create/acknowledge/get calls.
    pub fail_create: Option<String>,
    /// The look/photo popover state.
    pub photo_ui: BotPhotoUi,
    /// Canonical photos by Bot id.
    pub photos: BTreeMap<String, BotRendererCanonicalPhoto>,
    /// Error toasts recorded.
    pub toasts: Vec<String>,
    /// Live subscribe/unsubscribe calls, in order.
    pub live_calls: Vec<String>,
    /// Optional live subscription failure per Bot id.
    pub live_fail: BTreeMap<String, String>,
    /// Routines by Bot id.
    pub routines: BTreeMap<String, Vec<BotRoutine>>,
    /// Files index status by Bot id (None: empty list).
    pub files_error: BTreeMap<String, String>,
}

impl FakeBotsHost {
    /// A host with an empty Bot list and no catalog.
    pub fn new() -> Self {
        Self {
            now: 1_000_000,
            platform: Platform::current(),
            reduced: false,
            create_ui: BotCreateUi::new(),
            bots: Vec::new(),
            catalog: None,
            preset_bots: BTreeMap::new(),
            templates: BOT_PRESETS.to_vec(),
            created: Vec::new(),
            opened_chats: Vec::new(),
            navigated_settings: Vec::new(),
            introduced: Vec::new(),
            acknowledged: Vec::new(),
            fail_create: None,
            photo_ui: BotPhotoUi::default(),
            photos: BTreeMap::new(),
            toasts: Vec::new(),
            live_calls: Vec::new(),
            live_fail: BTreeMap::new(),
            routines: BTreeMap::new(),
            files_error: BTreeMap::new(),
        }
    }

    /// A host with `bots` already listed.
    pub fn with_bots(bots: Vec<BotDefinition>) -> Self {
        let mut host = Self::new();
        host.bots = bots;
        host
    }

    /// The first listed Bot.
    pub fn first_bot(&self) -> Option<&BotDefinition> {
        self.bots.first()
    }
}

impl Default for FakeBotsHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AppEnv for FakeBotsHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn platform(&self) -> Platform {
        self.platform
    }

    fn reduced_motion(&self) -> bool {
        self.reduced
    }
}

impl AppFeedback for FakeBotsHost {}
impl AppOverlays for FakeBotsHost {}

impl BotSidebarHost for FakeBotsHost {}

impl BotCreateHost for FakeBotsHost {
    fn create_ui(&self) -> &BotCreateUi {
        &self.create_ui
    }

    fn create_ui_mut(&mut self) -> &mut BotCreateUi {
        &mut self.create_ui
    }

    fn bots_list(&self) -> Vec<BotDefinition> {
        self.bots.clone()
    }

    fn capability_catalog(&self) -> Option<BotCapabilityCatalog> {
        self.catalog.clone()
    }

    fn acknowledge_access_notice(&mut self, ack: NoticeAcknowledgement) -> Option<Result<(), String>> {
        self.acknowledged.push(ack);
        Some(Ok(()))
    }

    fn create_bot(&mut self, input: BotCreateInput, _access: BotAccessUpdate) -> Option<Result<BotDefinition, String>> {
        if let Some(error) = self.fail_create.clone() {
            return Some(Err(error));
        }
        let id = format!("bot-{}", self.bots.len() + 1);
        let bot = BotDefinition {
            id,
            revision: "rev-1".to_owned(),
            name: input.name,
            description: input.description.unwrap_or_default(),
            instructions: input.instructions,
            avatar: input.avatar,
            created_at: self.now,
            updated_at: self.now,
        };
        self.bots.push(bot.clone());
        self.created.push(bot.clone());
        Some(Ok(bot))
    }

    fn introduce(&mut self, bot_id: &str) -> bool {
        self.introduced.push(bot_id.to_owned());
        true
    }

    fn preset_bots(&self) -> BTreeMap<String, String> {
        self.preset_bots.clone()
    }

    fn create_from_preset(&mut self, input: CreateFromPresetInput) -> Option<Result<PresetCreateResult, String>> {
        if let Some(error) = self.fail_create.clone() {
            return Some(Err(error));
        }
        let preset_id = input.preset_id.clone();
        let Some(preset) = self.templates.iter().find(|p| p.id == preset_id).cloned() else {
            return Some(Err(format!("Unknown template: {preset_id}")));
        };
        let input = crate::bot_create_flow::bot_preset_create_input(&preset);
        let bot = BotDefinition {
            id: format!("bot-{}", self.bots.len() + 1),
            revision: "rev-1".to_owned(),
            name: input.name,
            description: input.description.unwrap_or_default(),
            instructions: input.instructions,
            avatar: input.avatar,
            created_at: self.now,
            updated_at: self.now,
        };
        self.bots.push(bot.clone());
        self.created.push(bot.clone());
        self.preset_bots.insert(preset_id, bot.id.clone());
        Some(Ok(PresetCreateResult { bot, created: true }))
    }

    fn get_bot(&mut self, bot_id: &str) -> Option<Result<Option<BotDefinition>, String>> {
        Some(Ok(self.bots.iter().find(|bot| bot.id == bot_id).cloned()))
    }

    fn open_chat(&mut self, bot_id: &str) {
        self.opened_chats.push(bot_id.to_owned());
    }

    fn navigate_settings(&mut self, section: &str) {
        self.navigated_settings.push(section.to_owned());
    }

    fn template_presets(&self) -> Vec<BotPreset> {
        self.templates.clone()
    }
}

impl BotProfilePhotoHost for FakeBotsHost {
    fn photo_ui(&self) -> &BotPhotoUi {
        &self.photo_ui
    }

    fn photo_ui_mut(&mut self) -> &mut BotPhotoUi {
        &mut self.photo_ui
    }

    fn bot(&self) -> Option<BotDefinition> {
        self.bots.first().cloned()
    }

    fn canonical_photo(&self, bot_id: &str) -> Option<BotRendererCanonicalPhoto> {
        self.photos.get(bot_id).cloned()
    }

    fn set_photo(&mut self, bot_id: &str, upload: BotAvatarUploadRequest) -> Option<Result<(), String>> {
        let revision = format!("photo-{}", self.photos.len() + 1);
        let data_url = format!("data:{};base64,{}", upload.mime_type, upload.data);
        self.photos.insert(bot_id.to_owned(), BotRendererCanonicalPhoto { asset_revision: revision, data_url });
        Some(Ok(()))
    }

    fn remove_photo(&mut self, bot_id: &str) -> Option<Result<(), String>> {
        self.photos.remove(bot_id);
        Some(Ok(()))
    }

    fn invalidate_bot_canonical_photos(&mut self) {}

    fn toast_error(&mut self, message: &str) {
        self.toasts.push(message.to_owned());
    }

    fn save_look(&mut self, bot_id: &str, avatar: BotAvatar) {
        if let Some(bot) = self.bots.iter_mut().find(|bot| bot.id == bot_id) {
            bot.avatar = avatar;
        }
    }
}

impl BotLiveHost for FakeBotsHost {
    fn subscribe(&mut self, bot_id: &str) -> LiveSubscribeReply {
        self.live_calls.push(format!("subscribe:{bot_id}"));
        if let Some(error) = self.live_fail.get(bot_id) {
            return LiveSubscribeReply::Ready(Err(error.clone()));
        }
        LiveSubscribeReply::Ready(Ok(BotLiveSnapshot::idle(bot_id)))
    }

    fn unsubscribe(&mut self, bot_id: &str) {
        self.live_calls.push(format!("unsubscribe:{bot_id}"));
    }
}

impl BotMemoryHost for FakeBotsHost {
    fn memory_edit(&mut self, _input: MemoryEditInput) -> Result<crate::bot_panel::BotMemoryView, String> {
        Err("No memory to edit.".to_owned())
    }
}

impl BotRoutinesHost for FakeBotsHost {
    fn routines_list(&mut self, bot_id: &str) -> Result<Vec<BotRoutine>, String> {
        Ok(self.routines.get(bot_id).cloned().unwrap_or_default())
    }

    fn routines_update(&mut self, input: RoutineUpdateInput) -> Result<BotRoutine, String> {
        let list = self.routines.entry(input.bot_id.clone()).or_default();
        let Some(routine) = list.iter_mut().find(|r| r.id == input.id) else {
            return Err("Routine not found.".to_owned());
        };
        routine.enabled = input.enabled;
        routine.updated_at += 1;
        Ok(routine.clone())
    }
}

impl BotFilesHost for FakeBotsHost {
    fn files_list(&mut self, bot_id: &str) -> FilesReply<WorkspaceFileIndex> {
        if let Some(error) = self.files_error.get(bot_id) {
            return FilesReply::Ready(Err(error.clone()));
        }
        FilesReply::Ready(Ok(WorkspaceFileIndex {
            entries: Vec::new(),
            truncated: false,
            skipped_directories: 0,
            root_path: None,
        }))
    }

    fn files_read(&mut self, _bot_id: &str, path: &str) -> FilesReply<WorkspaceFileDocument> {
        FilesReply::Ready(Err(format!("{path} is not readable.")))
    }

    fn files_read_image(&mut self, _bot_id: &str, path: &str) -> FilesReply<WorkspaceImageDocument> {
        FilesReply::Ready(Err(format!("{path} is not an image.")))
    }

    fn files_reveal(&mut self, _bot_id: &str, _path: &str) -> Result<String, String> {
        Err("Nothing to reveal.".to_owned())
    }
}

impl crate::bot_delete_dialog::BotDeleteHost for FakeBotsHost {
    fn bots_delete(&mut self, bot_id: &str, done: crate::bots_view::Completion<Result<(), String>>) {
        self.bots.retain(|bot| bot.id != bot_id);
        self.photos.remove(bot_id);
        done.complete(Ok(()));
    }

    fn bots_list(&mut self, done: crate::bots_view::Completion<Result<Vec<crate::bots_view::BotDefinition>, String>>) {
        done.complete(Ok(self.bots.clone()));
    }
}

impl BotDeleteHost for FakeBotsHost {
    fn delete_bot(&mut self, bot_id: &str) -> Result<(), String> {
        self.bots.retain(|bot| bot.id != bot_id);
        self.photos.remove(bot_id);
        Ok(())
    }
}

impl BotsHost for FakeBotsHost {}

/// Shared in-memory storage helper for tests that mount a host created once.
pub fn shared_host(host: FakeBotsHost) -> Rc<std::cell::RefCell<FakeBotsHost>> {
    Rc::new(std::cell::RefCell::new(host))
}

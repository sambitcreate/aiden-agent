//! Real production store adapters joining `aiden-bots` (`BotStore`, `BotManagedWorkspaceCore`,
//! `BotLifecycleJournalCore`, `BotAvatarStore`) and `aiden-chats` (`ChatStore`) to
//! [`BotApplicationService`](aiden_bots::application_service::BotApplicationService).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bots::application_service::{
    AppBotStorePort, AppChat, AppChatMessage, AppChatStorePort, AppLegacyTranscriptWipePort, AppLifecycleJournalPort,
    AppManagedWorkspacePort, AppMigrationSealPort, BotApplicationError, InspectedHome,
};
use aiden_bots::avatar_store::BotAvatarStore;
use aiden_bots::bot_store::{BotStore, BotStoreError};
use aiden_bots::capability_migration_seal::BotCapabilityMigrationSeal;
use aiden_bots::lifecycle_journal::{
    BotLifecycleBeginInput, BotLifecycleJournalCore, BotLifecycleJournalError, BotLifecycleLookup,
    BotLifecycleOperation, BotLifecycleStage,
};
use aiden_bots::managed_workspace::{
    BotManagedWorkspaceCore, BotManagedWorkspaceError, BotManagedWorkspaceHandle, BotManagedWorkspaceReservation,
    BotManagedWorkspaceResolution,
};
use aiden_bots::types::{BotCreateInput, BotDefinition, BotUpdateInput};
use aiden_chats::{ChatStore, NewChat};
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_json::{Object, Value};

fn map_bot_store_err(err: BotStoreError) -> BotApplicationError {
    BotApplicationError::Other(err.to_string())
}

fn map_workspace_err(err: BotManagedWorkspaceError) -> BotApplicationError {
    BotApplicationError::Other(err.to_string())
}

fn map_journal_err(err: BotLifecycleJournalError) -> BotApplicationError {
    BotApplicationError::Other(err.to_string())
}

/// Real [`AppBotStorePort`] over [`BotStore`].
#[derive(Clone)]
pub struct BotStoreAdapter {
    store: Arc<BotStore>,
}

impl BotStoreAdapter {
    pub fn new(store: Arc<BotStore>) -> Self {
        Self { store }
    }
}

impl AppBotStorePort for BotStoreAdapter {
    fn list(&self) -> Result<Vec<BotDefinition>, BotApplicationError> {
        self.store.list().map_err(map_bot_store_err)
    }

    fn get(&self, id: &str) -> Result<Option<BotDefinition>, BotApplicationError> {
        self.store.get(id).map_err(map_bot_store_err)
    }

    fn create_with_id(&self, id: &str, input: &BotCreateInput) -> Result<BotDefinition, BotApplicationError> {
        self.store.create_with_id(id, input).map_err(map_bot_store_err)
    }

    fn update(&self, input: &BotUpdateInput) -> Result<BotDefinition, BotApplicationError> {
        self.store.update(input).map_err(map_bot_store_err)
    }

    fn delete(&self, id: &str) -> Result<bool, BotApplicationError> {
        self.store.delete(id).map_err(map_bot_store_err)
    }

    fn stored_ids(&self) -> Result<Vec<String>, BotApplicationError> {
        self.store.stored_ids().map_err(map_bot_store_err)
    }

    fn legacy_archived_ids(&self) -> Result<Vec<String>, BotApplicationError> {
        self.store.legacy_archived_ids().map_err(map_bot_store_err)
    }
}

fn chat_object_to_app_chat(obj: &Object) -> AppChat {
    let str_opt = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_owned);
    let i64_or = |k: &str| obj.get(k).and_then(Value::as_i64).unwrap_or(0);
    let messages = obj
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|m| AppChatMessage {
                    id: m.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                    role: m.get("role").and_then(Value::as_str).unwrap_or("user").to_owned(),
                    content: m.get("content").and_then(Value::as_str).unwrap_or("").to_owned(),
                    created_at: m.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    AppChat {
        id: str_opt("id").unwrap_or_default(),
        title: str_opt("title").unwrap_or_default(),
        workspace_id: str_opt("workspaceId"),
        bot_id: str_opt("botId"),
        provider_id: str_opt("providerId"),
        model: str_opt("model"),
        created_at: i64_or("createdAt"),
        updated_at: i64_or("updatedAt"),
        messages,
    }
}

/// Keeps the caller's own refusal while the chat store carries only its message: a lost inventory
/// lease is retried, and only its type says so.
#[derive(Default)]
struct Refusal(std::cell::RefCell<Option<BotApplicationError>>);

impl Refusal {
    fn keep(&self, outcome: Result<(), BotApplicationError>) -> Result<(), aiden_chats::ChatStoreError> {
        outcome.map_err(|error| {
            let message = error.to_string();
            self.0.replace(Some(error));
            aiden_chats::ChatStoreError::Refused(message)
        })
    }

    fn or(&self, error: aiden_chats::ChatStoreError) -> BotApplicationError {
        self.0.take().unwrap_or_else(|| BotApplicationError::Other(error.to_string()))
    }
}

/// Real [`AppChatStorePort`] over `aiden-chats`'s [`ChatStore`].
#[derive(Clone)]
pub struct ChatStoreAdapter {
    store: Arc<ChatStore>,
}

impl ChatStoreAdapter {
    pub fn new(store: Arc<ChatStore>) -> Self {
        Self { store }
    }
}

impl AppChatStorePort for ChatStoreAdapter {
    fn list(&self) -> Result<Vec<AppChat>, BotApplicationError> {
        let rows = self.store.list(None).map_err(|e| BotApplicationError::Other(e.to_string()))?;
        Ok(rows.iter().map(chat_object_to_app_chat).collect())
    }

    fn get(&self, id: &str) -> Result<Option<AppChat>, BotApplicationError> {
        let found = self.store.get(id).map_err(|e| BotApplicationError::Other(e.to_string()))?;
        Ok(found.as_ref().map(chat_object_to_app_chat))
    }

    fn create(
        &self,
        id: &str,
        title: &str,
        workspace_id: &str,
        bot_id: &str,
        provider_id: &str,
        model: &str,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChat, BotApplicationError> {
        assert_current()?;
        let input = NewChat {
            id: Some(id.to_owned()),
            title: Some(title.to_owned()),
            workspace_id: Some(workspace_id.to_owned()),
            bot_id: Some(bot_id.to_owned()),
            provider_id: (!provider_id.is_empty()).then(|| provider_id.to_owned()),
            model: (!model.is_empty()).then(|| model.to_owned()),
            ..Default::default()
        };
        let created = self.store.create(input).map_err(|e| BotApplicationError::Other(e.to_string()))?;
        Ok(chat_object_to_app_chat(&created))
    }

    fn remove(
        &self,
        id: &str,
        assert_current: &dyn Fn(Option<&AppChat>) -> Result<(), BotApplicationError>,
    ) -> Result<(), BotApplicationError> {
        // The fence reads the chat under the store's lock, so nothing can change it before it goes.
        let refused = Refusal::default();
        self.store
            .remove_if(id, Some(&|chat| refused.keep(assert_current(chat.map(chat_object_to_app_chat).as_ref()))))
            .map_err(|e| refused.or(e))
    }

    fn clear_messages(
        &self,
        id: &str,
        assert_current: &dyn Fn(&AppChat) -> Result<(), BotApplicationError>,
    ) -> Result<bool, BotApplicationError> {
        let Some(existing) = self.get(id)? else {
            return Ok(false);
        };
        assert_current(&existing)?;
        self.store.clear_messages(id).map_err(|e| BotApplicationError::Other(e.to_string()))
    }

    fn list_by_bot(&self, bot_id: &str) -> Result<Vec<AppChat>, BotApplicationError> {
        let all = self.list()?;
        Ok(all.into_iter().filter(|c| c.bot_id.as_deref() == Some(bot_id)).collect())
    }

    fn set_bot_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: &dyn Fn(&AppChat) -> Result<(), BotApplicationError>,
    ) -> Result<AppChat, BotApplicationError> {
        let refused = Refusal::default();
        let updated = self
            .store
            .set_bot_model_selection(id, provider_id, model, &|chat| {
                refused.keep(assert_current(&chat_object_to_app_chat(chat)))
            })
            .map_err(|e| refused.or(e))?;
        Ok(chat_object_to_app_chat(&updated))
    }
}

/// Real [`AppManagedWorkspacePort`] over [`BotManagedWorkspaceCore`].
#[derive(Clone)]
pub struct ManagedWorkspaceAdapter {
    service: Arc<BotManagedWorkspaceCore>,
}

impl ManagedWorkspaceAdapter {
    pub fn new(service: Arc<BotManagedWorkspaceCore>) -> Self {
        Self { service }
    }
}

impl AppManagedWorkspacePort for ManagedWorkspaceAdapter {
    fn reserve(&self, bot_id: &str) -> BotManagedWorkspaceReservation {
        self.service.reserve(bot_id).unwrap_or_else(|_| BotManagedWorkspaceReservation {
            bot_id: bot_id.to_owned(),
            workspace_id: uuid::Uuid::new_v4().to_string(),
            created_at: aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()),
        })
    }

    fn provision(
        &self,
        bot_id: &str,
        reservation: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotApplicationError> {
        self.service.provision(bot_id, Some(reservation)).map_err(map_workspace_err)
    }

    fn reconcile_provision(
        &self,
        reservation: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotApplicationError> {
        self.service.reconcile_provision(reservation).map_err(map_workspace_err)
    }

    fn resolve(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, BotApplicationError> {
        self.service.resolve(bot_id).map_err(map_workspace_err)
    }

    fn list_bindings(&self) -> Result<Vec<BotManagedWorkspaceHandle>, BotApplicationError> {
        self.service.list_bindings().map_err(map_workspace_err)
    }

    fn audit(&self) -> Result<(), BotApplicationError> {
        self.service.audit().map_err(map_workspace_err)
    }

    fn inspect_homes(&self) -> Result<Vec<InspectedHome>, BotApplicationError> {
        let homes = self.service.inspect_homes().map_err(map_workspace_err)?;
        Ok(homes.into_iter().map(|(home, problem)| (home, problem.map(map_workspace_err))).collect())
    }

    fn rollback_provision(&self, reservation: &BotManagedWorkspaceReservation) -> Result<(), BotApplicationError> {
        self.service
            .rollback_provision(&reservation.bot_id, &reservation.workspace_id, reservation.created_at, false)
            .map_err(map_workspace_err)
    }

    fn delete_home(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        self.service.delete_home(bot_id).map_err(map_workspace_err)
    }
}

/// Real [`AppLifecycleJournalPort`] over [`BotLifecycleJournalCore`].
#[derive(Clone)]
pub struct LifecycleJournalAdapter {
    journal: Arc<BotLifecycleJournalCore>,
}

impl LifecycleJournalAdapter {
    pub fn new(journal: Arc<BotLifecycleJournalCore>) -> Self {
        Self { journal }
    }
}

impl AppLifecycleJournalPort for LifecycleJournalAdapter {
    fn begin(&self, input: BotLifecycleBeginInput) -> Result<BotLifecycleLookup, BotApplicationError> {
        self.journal.begin(input).map_err(map_journal_err)
    }

    fn checkpoint(
        &self,
        operation_id: &str,
        expected: BotLifecycleStage,
        next: BotLifecycleStage,
    ) -> Result<BotLifecycleOperation, BotApplicationError> {
        self.journal.checkpoint(operation_id, expected, next).map_err(map_journal_err)
    }

    fn complete(&self, operation_id: &str, expected: BotLifecycleStage) -> Result<(), BotApplicationError> {
        self.journal.complete(operation_id, expected).map_err(map_journal_err)
    }

    fn rollback(&self, operation_id: &str, expected: BotLifecycleStage) -> Result<(), BotApplicationError> {
        self.journal.rollback(operation_id, expected).map_err(map_journal_err)
    }

    fn list_pending(&self) -> Result<Vec<BotLifecycleOperation>, BotApplicationError> {
        self.journal.list_pending().map_err(map_journal_err)
    }
}

/// `BOT_SERVICE_DIRECTORY`: the private folder under the profile for Bot policy files.
pub const BOT_SERVICE_DIRECTORY: &str = "bot-service";

/// Real [`AppMigrationSealPort`] over [`BotCapabilityMigrationSeal`], at the place the Electron app
/// keeps it. A seal that is missed reruns the migration, which gives every Bot full access again.
#[derive(Clone)]
pub struct FileMigrationSealAdapter {
    seal: Arc<BotCapabilityMigrationSeal>,
}

impl FileMigrationSealAdapter {
    /// The seal of the profile at `profile_dir`.
    pub fn new(profile_dir: &Path) -> Self {
        Self { seal: Arc::new(BotCapabilityMigrationSeal::at(profile_dir.join(BOT_SERVICE_DIRECTORY))) }
    }
}

impl AppMigrationSealPort for FileMigrationSealAdapter {
    fn is_sealed(&self) -> Result<bool, BotApplicationError> {
        self.seal.is_sealed().map_err(|e| BotApplicationError::Other(e.to_string()))
    }

    fn seal(&self) -> Result<(), BotApplicationError> {
        self.seal.seal().map_err(|e| BotApplicationError::Other(e.to_string()))
    }
}

/// `BOT_LEGACY_TRANSCRIPT_WIPE_MARKER`, shared with the Electron app: missing it wipes again.
pub const BOT_LEGACY_TRANSCRIPT_WIPE_MARKER: &str = "bot-legacy-transcripts-wiped.json";

/// Real file-backed [`AppLegacyTranscriptWipePort`].
#[derive(Clone)]
pub struct FileLegacyTranscriptWipeAdapter {
    seal_path: PathBuf,
    clear_journal: Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>,
}

impl FileLegacyTranscriptWipeAdapter {
    pub fn new(
        profile_dir: &Path,
        clear_journal: Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>,
    ) -> Self {
        Self { seal_path: profile_dir.join(BOT_LEGACY_TRANSCRIPT_WIPE_MARKER), clear_journal }
    }
}

impl AppLegacyTranscriptWipePort for FileLegacyTranscriptWipeAdapter {
    fn is_done(&self) -> Result<bool, BotApplicationError> {
        match std::fs::symlink_metadata(&self.seal_path) {
            Ok(info) => Ok(info.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            // Unknown is not "never wiped".
            Err(error) => Err(BotApplicationError::Other(error.to_string())),
        }
    }

    fn mark_done(&self) -> Result<(), BotApplicationError> {
        let wiped_at = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
        let marker = format!("{{\"version\":1,\"wipedAt\":{wiped_at}}}\n");
        write_file_atomic(
            &self.seal_path,
            marker.as_bytes(),
            WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() },
        )
        .map_err(|e| BotApplicationError::Other(e.to_string()))
    }

    fn clear_chat_journal(&self, chat_id: &str) -> Result<(), BotApplicationError> {
        (self.clear_journal)(chat_id)
    }
}

/// Build a `delete_bot_photo` hook for [`BotApplicationDeps`](aiden_bots::application_service::BotApplicationDeps)
/// backed by the real [`BotAvatarStore`].
pub fn avatar_delete_hook(
    store: Arc<BotAvatarStore>,
) -> Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync> {
    Arc::new(move |bot_id: &str| store.delete_bot(bot_id).map_err(|e| BotApplicationError::Other(e.to_string())))
}

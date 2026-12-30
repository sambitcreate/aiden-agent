//! Durable Bot capability store: `main/services/bot-capability-store.ts`.

use std::any::Any;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::{IdSource, RandomIds, SystemClock};
use aiden_fs::store::{DataStore, DataStoreOptions, Hook};
use serde_json::Value;

use crate::capability::bindings::{
    BoundBotConnection, BoundBotCustomSelection, BoundBotProviderModel, assert_bound_bot_provider_model_current,
    bound_bot_provider_model_fingerprint, parse_bound_bot_custom_selection, parse_bound_bot_provider_model,
};
use crate::capability::catalog_core::BotCapabilityCatalogSnapshot;
use crate::capability::errors::BotCapabilityUnavailableError;
use crate::capability::shared::{
    BotAccessView, BotCapabilityCatalog, BotChatAccessView, BotCustomSelection, BotModelSelection, BotNoticeStatus,
    CapResult, CapabilityError, SelectionValidationOptions, assert_bot_identity, bot_custom_selection_is_subset,
    bot_custom_selections_equal, parse_bot_access_update, parse_bot_chat_access_update,
    validate_selection_against_catalog, validate_vision_selection_against_catalog,
};
use crate::capability::state_checkpoint::{
    BotCapabilityPersistence, BotCapabilityStateCheckpoint, boxed_any, unbox_any, with_bot_capability_state_checkpoint,
};
use crate::capability::store_core::{
    AssertAuthorityBindingsCurrentInput, BotArchivedReadAuthoritySnapshot, BotCapabilityCoreDependencies,
    BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace, BotCapabilityRevisionKind, BotCapabilityState,
    BotCapabilityStateEditor, CreateBotPolicyInput, CreateChatPolicyInput, MigrateLegacyBotsInput,
    StoredBotCapabilityIncarnation, StoredBotCapabilityPolicy, StoredBotModelAuthority, UpdateBotPolicyInput,
    UpdateChatPolicyInput, bot_capability_state_to_value, bot_chat_transition_narrows, bot_policy_transition_narrows,
    empty_bot_capability_state, is_safe_bot_capability_state, parse_bot_capability_state, project_bot_notice_status,
};
use crate::capability_lease::{BotCapabilityAuthorityLease, BotCapabilityLeaseIdentity, BotCapabilityLeaseRegistry};
use crate::routine_models::{BotRoutineModelGrant, inspect_bot_routine_model_grant};

/// The default state file name.
pub const BOT_CAPABILITY_STATE_FILE: &str = "bot-capabilities.json";
/// The maximum state document bytes.
pub const MAX_BOT_CAPABILITY_STATE_BYTES: usize = 8 * 1024 * 1024;

fn store_error(error: aiden_fs::StoreError) -> CapabilityError {
    CapabilityError::Message(error.to_string())
}

fn unavailable(message: &str) -> CapabilityError {
    CapabilityError::Unavailable(message.to_owned())
}

fn lease_error(error: impl ToString) -> CapabilityError {
    CapabilityError::Message(error.to_string())
}

/// Root resolver for the default DataStore persistence.
pub type CapabilityRootResolver = Arc<dyn Fn() -> PathBuf + Send + Sync>;

/// Default `DataStore<BotCapabilityState>` persistence.
pub struct DataStoreCapabilityPersistence {
    store: DataStore<serde_json::Value>,
}

impl DataStoreCapabilityPersistence {
    /// Construct persistence backed by the shared `aiden_fs::DataStore`.
    pub fn new(root: CapabilityRootResolver, filename: &str, before_protected_publish: Option<Hook>) -> Self {
        let options = DataStoreOptions::<serde_json::Value> {
            max_bytes: Some(MAX_BOT_CAPABILITY_STATE_BYTES as u64),
            file_mode: Some(0o600),
            normalize: Some(Arc::new(|value: &aiden_json::Value| {
                let json_value: serde_json::Value = serde_json::to_value(value).unwrap_or(serde_json::Value::Null);
                match parse_bot_capability_state(&json_value) {
                    Ok(state) => bot_capability_state_to_value(&state),
                    Err(_) => bot_capability_state_to_value(&empty_bot_capability_state()),
                }
            })),
            is_safe: Some(Arc::new(|value: &aiden_json::Value| {
                let json_value: serde_json::Value = serde_json::to_value(value).unwrap_or(serde_json::Value::Null);
                is_safe_bot_capability_state(&json_value)
            })),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            reject_external_changes: true,
            before_protected_publish,
            clock: Arc::new(SystemClock::new()),
            ids: Arc::new(RandomIds),
            ..DataStoreOptions::default()
        };
        let store = DataStore::new(
            filename.to_owned(),
            bot_capability_state_to_value(&empty_bot_capability_state()),
            root,
            options,
        );
        Self { store }
    }
}

impl BotCapabilityPersistence for DataStoreCapabilityPersistence {
    fn load(&self) -> CapResult<BotCapabilityState> {
        let value = self.store.load().map_err(store_error)?;
        parse_bot_capability_state(&value).map_err(|e| CapabilityError::Message(e.to_string()))
    }

    fn save(&self, next: &BotCapabilityState, is_current: &dyn Fn() -> bool) -> CapResult<()> {
        let value = bot_capability_state_to_value(next);
        self.store.save(value, is_current).map_err(store_error)
    }

    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut BotCapabilityState) -> CapResult<Box<dyn Any + Send>>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<Box<dyn Any + Send>> {
        let failure: Mutex<Option<CapabilityError>> = Mutex::new(None);
        let result = self.store.update(
            |draft_value: &mut serde_json::Value| -> Result<Box<dyn Any + Send>, aiden_fs::StoreError> {
                let state_value = std::mem::take(draft_value);
                let mut state = match parse_bot_capability_state(&state_value) {
                    Ok(state) => state,
                    Err(error) => {
                        *draft_value = state_value;
                        return Err(aiden_fs::StoreError::other(error.to_string()));
                    }
                };
                match mutation(&mut state) {
                    Ok(value) => {
                        *draft_value = bot_capability_state_to_value(&state);
                        Ok(value)
                    }
                    Err(error) => {
                        *draft_value = state_value;
                        *failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error);
                        Err(aiden_fs::StoreError::other("Bot capability mutation failed."))
                    }
                }
            },
            is_current,
            None,
        );
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                let captured = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                match captured {
                    Some(captured) => Err(captured),
                    None => Err(store_error(error)),
                }
            }
        }
    }

    fn loaded_from_corrupt_file(&self) -> CapResult<bool> {
        self.store.loaded_from_corrupt_file().map_err(store_error)
    }

    fn loaded_from_unsafe_file(&self) -> CapResult<bool> {
        self.store.loaded_from_unsafe_file().map_err(store_error)
    }

    fn loaded_disk_contents(&self) -> CapResult<Option<Vec<u8>>> {
        self.store.loaded_disk_contents().map_err(store_error)
    }
}

/// `BotCapabilityStoreOptions`.
#[derive(Clone, Default)]
pub struct BotCapabilityStoreOptions {
    /// Service root directory resolver.
    pub root: Option<CapabilityRootResolver>,
    /// State filename.
    pub filename: Option<String>,
    /// Clock.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Revision minter.
    pub mint_revision: Option<Arc<dyn Fn(BotCapabilityRevisionKind, i64) -> String + Send + Sync>>,
    /// Incarnation minter.
    pub mint_incarnation: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Injected persistence.
    pub persistence: Option<Arc<dyn BotCapabilityPersistence>>,
    /// Lease registry.
    pub leases: Option<Arc<BotCapabilityLeaseRegistry>>,
    /// Rollback checkpoint.
    pub checkpoint: Option<Arc<dyn BotCapabilityStateCheckpoint>>,
    /// DataStore hook for tests.
    pub before_protected_publish: Option<Hook>,
}

impl BotCapabilityStoreOptions {
    /// Options rooted at one directory resolver.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { root: Some(Arc::new(root)), ..Self::default() }
    }

    /// Fixed clock.
    pub fn with_now(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Some(Arc::new(now));
        self
    }

    /// Fixed revision minter.
    pub fn with_mint_revision(
        mut self,
        mint: impl Fn(BotCapabilityRevisionKind, i64) -> String + Send + Sync + 'static,
    ) -> Self {
        self.mint_revision = Some(Arc::new(mint));
        self
    }

    /// Fixed incarnation minter.
    pub fn with_mint_incarnation(mut self, mint: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.mint_incarnation = Some(Arc::new(mint));
        self
    }

    /// Injected persistence.
    pub fn with_persistence(mut self, persistence: Arc<dyn BotCapabilityPersistence>) -> Self {
        self.persistence = Some(persistence);
        self
    }

    /// Lease registry.
    pub fn with_leases(mut self, leases: Arc<BotCapabilityLeaseRegistry>) -> Self {
        self.leases = Some(leases);
        self
    }

    /// Rollback checkpoint.
    pub fn with_checkpoint(mut self, checkpoint: Arc<dyn BotCapabilityStateCheckpoint>) -> Self {
        self.checkpoint = Some(checkpoint);
        self
    }

    /// DataStore protected-publication hook.
    pub fn with_before_protected_publish(mut self, hook: Hook) -> Self {
        self.before_protected_publish = Some(hook);
        self
    }
}

/// `BotCapabilityAdmission`.
pub struct BotCapabilityAdmission {
    /// Policy.
    pub policy: StoredBotCapabilityPolicy,
    /// Chat policy when given.
    pub chat: Option<crate::capability::store_core::StoredBotChatCapabilityPolicy>,
    /// Effective custom selection.
    pub effective_custom: Option<BotCustomSelection>,
    /// Model authority.
    pub model_authority: Option<crate::capability::store_core::StoredBotModelAuthority>,
    /// Vision model authority.
    pub vision_model_authority: Option<crate::capability::store_core::StoredBotModelAuthority>,
    /// Acquired authority lease.
    pub lease: BotCapabilityAuthorityLease,
}

/// `admitConnectorSource` result.
pub struct BotCapabilityConnectorAdmission {
    /// Policy.
    pub policy: StoredBotCapabilityPolicy,
    /// Chat policy.
    pub chat: Option<crate::capability::store_core::StoredBotChatCapabilityPolicy>,
    /// Effective custom selection.
    pub effective_custom: Option<BotCustomSelection>,
    /// Model authority.
    pub model_authority: Option<crate::capability::store_core::StoredBotModelAuthority>,
    /// Vision model authority.
    pub vision_model_authority: Option<crate::capability::store_core::StoredBotModelAuthority>,
    /// Acquired authority lease.
    pub lease: BotCapabilityAuthorityLease,
    /// Exact connector when granted.
    pub connection: Option<BoundBotConnection>,
}

/// `admit` input.
pub struct BotCapabilityAdmitInput<'a> {
    /// Audience id.
    pub audience_id: &'a str,
    /// Bot id.
    pub bot_id: &'a str,
    /// Optional chat id.
    pub chat_id: Option<&'a str>,
    /// Current catalog snapshot (required for custom/model authority).
    pub snapshot: Option<&'a BotCapabilityCatalogSnapshot>,
    /// Closed global skills gate.
    pub skills_enabled: Option<bool>,
    /// A host-issued model grant for this routine turn, replacing the Bot's own model.
    pub routine_model_grant: Option<&'a BotRoutineModelGrant>,
}

/// `admitConnectorSource` input.
pub struct BotCapabilityConnectorSourceInput<'a> {
    /// Audience id.
    pub audience_id: &'a str,
    /// Bot id.
    pub bot_id: &'a str,
    /// Chat id.
    pub chat_id: &'a str,
    /// Connector server source id.
    pub server_id: &'a str,
    /// Host-minted source selection ids.
    pub source_selection_ids: Option<(&'a str, &'a str)>,
}

/// `createBotPolicy` store input (with fence closure).
pub struct StoreCreateBotPolicyInput<'a> {
    /// Bot id.
    pub bot_id: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Access update JSON.
    pub access: &'a Value,
    /// Custom binding.
    pub binding: Option<&'a BoundBotCustomSelection>,
    /// Full model binding.
    pub model_binding: Option<&'a BoundBotProviderModel>,
    /// Vision model binding.
    pub vision_model_binding: Option<&'a BoundBotProviderModel>,
    /// Authority fence before publication.
    pub assert_current: Option<&'a dyn Fn() -> CapResult<()>>,
}

/// `updateBotPolicy` store input.
pub struct StoreUpdateBotPolicyInput<'a> {
    /// Bot id.
    pub bot_id: &'a str,
    /// Expected revision.
    pub expected_revision: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Access update JSON.
    pub access: &'a Value,
    /// Custom binding.
    pub binding: Option<&'a BoundBotCustomSelection>,
    /// Full model binding.
    pub model_binding: Option<&'a BoundBotProviderModel>,
    /// Vision model binding.
    pub vision_model_binding: Option<&'a BoundBotProviderModel>,
    /// Canonical chat id.
    pub canonical_chat_id: Option<&'a str>,
    /// Authority fence.
    pub assert_current: Option<&'a dyn Fn() -> CapResult<()>>,
}

/// `createChatPolicy` store input.
pub struct StoreCreateChatPolicyInput<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Bot id.
    pub bot_id: &'a str,
    /// Expected Bot policy revision.
    pub expected_bot_policy_revision: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Optional custom selection JSON.
    pub custom: Option<&'a Value>,
    /// Authority fence.
    pub assert_current: Option<&'a dyn Fn() -> CapResult<()>>,
}

/// `updateChatPolicy` store input.
pub struct StoreUpdateChatPolicyInput<'a> {
    /// Chat id.
    pub chat_id: &'a str,
    /// Expected chat revision.
    pub expected_revision: &'a str,
    /// Current catalog.
    pub catalog: &'a BotCapabilityCatalog,
    /// Chat access update JSON.
    pub access: &'a Value,
    /// Authority fence.
    pub assert_current: Option<&'a dyn Fn() -> CapResult<()>>,
}

/// Main-owned durable capability store.
pub struct BotCapabilityStore {
    persistence: Arc<dyn BotCapabilityPersistence>,
    dependencies: BotCapabilityCoreDependencies,
    leases: Arc<BotCapabilityLeaseRegistry>,
    initialized: Mutex<bool>,
}

impl BotCapabilityStore {
    /// Construct the store.
    pub fn new(options: BotCapabilityStoreOptions) -> Self {
        let persistence: Arc<dyn BotCapabilityPersistence> = match options.persistence {
            Some(persistence) => persistence,
            None => {
                let root = options.root.clone().unwrap_or_else(|| Arc::new(|| PathBuf::from("bot-capabilities")));
                Arc::new(DataStoreCapabilityPersistence::new(
                    root,
                    options.filename.as_deref().unwrap_or(BOT_CAPABILITY_STATE_FILE),
                    options.before_protected_publish.clone(),
                ))
            }
        };
        let persistence = match options.checkpoint {
            Some(checkpoint) => with_bot_capability_state_checkpoint(persistence, checkpoint),
            None => persistence,
        };
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = options.now.unwrap_or_else(|| {
            let clock = SystemClock::new();
            Arc::new(move || aiden_core::Clock::now_ms(&clock))
        });
        let mint_revision: Arc<dyn Fn(BotCapabilityRevisionKind, i64) -> String + Send + Sync> =
            options.mint_revision.unwrap_or_else(|| {
                Arc::new(|kind, sequence| format!("revision:{}:{sequence}:{}", kind.as_str(), RandomIds.uuid()))
            });
        let mint_incarnation: Arc<dyn Fn() -> String + Send + Sync> = options.mint_incarnation.unwrap_or_else(|| {
            Arc::new(|| {
                let mut bytes = [0u8; 32];
                let _filled = getrandom::fill(&mut bytes);
                crate::capability::shared::base64url_no_pad(&bytes)
            })
        });
        let dependencies = BotCapabilityCoreDependencies { now, mint_revision, mint_incarnation };
        let leases = options.leases.unwrap_or_else(|| Arc::new(BotCapabilityLeaseRegistry::new()));
        Self { persistence, dependencies, leases, initialized: Mutex::new(false) }
    }

    /// `createBotCapabilityStore`.
    pub fn create(options: BotCapabilityStoreOptions) -> Self {
        Self::new(options)
    }

    /// Whether [`Self::initialize`] has loaded the store. Until then every other call is refused.
    pub fn is_initialized(&self) -> bool {
        *self.initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn require_initialized(&self) -> CapResult<()> {
        if !self.is_initialized() {
            return Err(unavailable("Bot access storage is not initialized."));
        }
        Ok(())
    }

    fn editor_for(&self, state: BotCapabilityState) -> BotCapabilityStateEditor {
        BotCapabilityStateEditor::new(state, self.dependencies.clone())
    }

    fn mutate_state<R: Send + 'static>(
        &self,
        assert_current: Option<&dyn Fn() -> CapResult<()>>,
        operation: impl FnOnce(&mut BotCapabilityStateEditor) -> CapResult<R>,
    ) -> CapResult<R> {
        let deps = self.dependencies.clone();
        let failure: Mutex<Option<CapabilityError>> = Mutex::new(None);
        let is_current = || -> bool {
            match assert_current {
                None => true,
                Some(check) => match check() {
                    Ok(()) => true,
                    Err(error) => {
                        let mut slot = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if slot.is_none() {
                            *slot = Some(error);
                        }
                        false
                    }
                },
            }
        };
        let mut operation = Some(operation);
        let mut mutation = |draft: &mut BotCapabilityState| -> CapResult<Box<dyn Any + Send>> {
            let taken = std::mem::replace(draft, empty_bot_capability_state());
            let mut editor = BotCapabilityStateEditor::new(taken, deps.clone());
            let result = match operation.take() {
                Some(operation) => operation(&mut editor),
                None => Err(CapabilityError::Message("missing mutation".to_owned())),
            };
            *draft = editor.state;
            Ok(boxed_any(result?))
        };
        let outcome = self.persistence.update(&mut mutation, &is_current);
        let captured = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match (outcome, captured) {
            (Ok(boxed), None) => {
                unbox_any(boxed).ok_or_else(|| CapabilityError::Message("missing update result".to_owned()))
            }
            (_, Some(error)) => Err(error),
            (Err(error), None) => Err(error),
        }
    }

    /// `initialize`.
    pub fn initialize(&self) -> CapResult<()> {
        if *self.initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            return Ok(());
        }
        let loaded = self.persistence.load()?;
        if self.persistence.loaded_from_corrupt_file()? {
            return Err(unavailable("Bot access storage is unreadable and was preserved."));
        }
        if self.persistence.loaded_from_unsafe_file()? {
            return Err(unavailable("Bot access storage has an unsupported version and was preserved."));
        }
        let state = parse_bot_capability_state(&bot_capability_state_to_value(&loaded))?;
        for policy in &state.policies {
            self.leases.publish_bot_epoch(&policy.bot_id, policy.policy_epoch).map_err(lease_error)?;
        }
        for chat in &state.chats {
            self.leases.publish_chat_epoch(&chat.bot_id, &chat.chat_id, chat.policy_epoch).map_err(lease_error)?;
        }
        self.persistence.save(&state, &|| true)?;
        *self.initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        Ok(())
    }

    /// `noticeStatus`.
    pub fn notice_status(&self, audience_id: &str) -> CapResult<BotNoticeStatus> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        project_bot_notice_status(&state, audience_id)
    }

    /// `acknowledgeNotice`.
    pub fn acknowledge_notice(
        &self,
        audience_id: &str,
        acknowledgement: &Value,
        assert_current: Option<&dyn Fn() -> CapResult<()>>,
        keep_review_first: bool,
    ) -> CapResult<BotNoticeStatus> {
        self.require_initialized()?;
        let before = self.persistence.load()?;
        let prior = project_bot_notice_status(&before, audience_id)?;
        let next = self.mutate_state(assert_current, |editor| {
            editor.acknowledge_notice(audience_id, acknowledgement, keep_review_first)
        })?;
        if !prior.requires_acknowledgement()
            && !next.requires_acknowledgement()
            && match (&prior, &next) {
                (
                    BotNoticeStatus::Acknowledged { accepted_decision: left, .. },
                    BotNoticeStatus::Acknowledged { accepted_decision: right, .. },
                ) => left != right,
                _ => false,
            }
        {
            self.leases.invalidate_audience(audience_id).map_err(lease_error)?;
        }
        Ok(next)
    }

    /// `revokeNoticeAudience`.
    pub fn revoke_notice_audience(&self, audience_id: &str) -> CapResult<bool> {
        self.require_initialized()?;
        self.leases.invalidate_audience(audience_id).map_err(lease_error)?;
        let removed = self.mutate_state(None, |editor| editor.revoke_notice_audience(audience_id))?;
        self.leases.invalidate_audience(audience_id).map_err(lease_error)?;
        Ok(removed)
    }

    /// `auditBotInventory`.
    pub fn audit_bot_inventory(
        &self,
        bot_ids: &[String],
    ) -> CapResult<crate::capability::store_core::BotCapabilityPolicyAudit> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).audit_bot_inventory(bot_ids)
    }

    /// `migrateLegacyBotsToFull`.
    pub fn migrate_legacy_bots_to_full(&self, input: &MigrateLegacyBotsInput<'_>) -> CapResult<Vec<BotAccessView>> {
        self.require_initialized()?;
        self.mutate_state(None, |editor| editor.migrate_legacy_bots_to_full(input))
    }

    /// `getBotPolicy`.
    pub fn get_bot_policy(&self, bot_id: &str) -> CapResult<BotAccessView> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        crate::capability::store_core::project_bot_access_view(&state, bot_id)
    }

    /// `getBotWebSearchEnabled`.
    pub fn get_bot_web_search_enabled(&self, bot_id: &str) -> CapResult<bool> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        crate::capability::store_core::project_bot_web_search_enabled(&state, bot_id)
    }

    /// `getBotAuthorityStatus`.
    pub fn get_bot_authority_status(&self, bot_id: &str) -> CapResult<String> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).get_bot_authority_status(bot_id)
    }

    /// `assertBotAuthorityMatchesIdentity`.
    pub fn assert_bot_authority_matches_identity(&self, bot_id: &str, archived: bool) -> CapResult<()> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).assert_bot_authority_matches_identity(bot_id, archived)
    }

    /// `deleteBotAuthority`.
    pub fn delete_bot_authority(&self, bot_id: &str) -> CapResult<bool> {
        self.require_initialized()?;
        self.leases.invalidate_bot(bot_id).map_err(lease_error)?;
        let state = self.persistence.load()?;
        if !state.policies.iter().any(|entry| entry.bot_id == bot_id)
            && !state.chats.iter().any(|entry| entry.bot_id == bot_id)
        {
            return Ok(false);
        }
        let removed = self.mutate_state(None, |editor| editor.delete_bot_authority(bot_id))?;
        self.leases.invalidate_bot(bot_id).map_err(lease_error)?;
        Ok(removed)
    }

    /// `reconcileNamespace`.
    pub fn reconcile_namespace(
        &self,
        namespace: BotCapabilityIncarnationNamespace,
        resources: &[BotCapabilityIncarnationInput],
        partition: Option<&str>,
    ) -> CapResult<Vec<crate::capability::store_core::BotCapabilityIncarnation>> {
        self.require_initialized()?;
        let current = self.persistence.load()?;
        let mut probe_editor = self.editor_for(current.clone());
        let unchanged = probe_editor.reconcile_incarnation_namespace(namespace, resources, partition)?;
        if probe_editor.state == current {
            return Ok(unchanged);
        }
        let resources = resources.to_vec();
        let partition = partition.map(str::to_owned);
        self.mutate_state(None, move |editor| {
            editor.reconcile_incarnation_namespace(namespace, &resources, partition.as_deref())
        })
    }

    /// A provider that was approved while signed `other` counts as approved while signed `signature`:
    /// both stand for the same grant.
    pub fn adopt_provider_signature(&self, provider_id: &str, other: &str, signature: &str) -> CapResult<()> {
        self.require_initialized()?;
        let is_other = |entry: &StoredBotCapabilityIncarnation| {
            entry.source_id == provider_id && entry.credential_signature == other
        };
        if !self.persistence.load()?.incarnations.provider.iter().any(is_other) {
            return Ok(());
        }
        self.mutate_state(None, |editor| {
            for entry in editor.state.incarnations.provider.iter_mut().filter(|entry| is_other(entry)) {
                signature.clone_into(&mut entry.credential_signature);
            }
            editor.issue_deletion_commit()
        })
    }

    /// `getBotBinding`.
    pub fn get_bot_binding(&self, bot_id: &str) -> CapResult<Option<BoundBotCustomSelection>> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).get_bot_binding(bot_id)
    }

    /// `getBotModelAuthority`.
    pub fn get_bot_model_authority(
        &self,
        bot_id: &str,
    ) -> CapResult<Option<crate::capability::store_core::StoredBotModelAuthority>> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).get_bot_model_authority(bot_id)
    }

    /// `getBotVisionModelAuthority`.
    pub fn get_bot_vision_model_authority(
        &self,
        bot_id: &str,
    ) -> CapResult<Option<crate::capability::store_core::StoredBotModelAuthority>> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).get_bot_vision_model_authority(bot_id)
    }

    /// `getRoutineModelsState`.
    pub fn get_routine_models_state(&self) -> CapResult<Option<String>> {
        self.require_initialized()?;
        Ok(self.persistence.load()?.routine_models)
    }

    /// `getPeerMessagingState`.
    pub fn get_peer_messaging_state(&self) -> CapResult<Option<String>> {
        self.require_initialized()?;
        Ok(self.persistence.load()?.peer_messaging)
    }

    /// `getUrlWatchAuthorityState`.
    pub fn get_url_watch_authority_state(&self) -> CapResult<Option<String>> {
        self.require_initialized()?;
        Ok(self.persistence.load()?.url_watch_authority)
    }

    /// `absentBotAuthorities`.
    pub fn absent_bot_authorities(&self, bot_ids: &[String]) -> CapResult<Vec<String>> {
        self.require_initialized()?;
        if bot_ids.len() > 256 {
            return Err(unavailable("Too many Bot identities to inspect."));
        }
        for id in bot_ids {
            assert_bot_identity(id, "bot").map_err(|e| CapabilityError::Unavailable(e.to_string()))?;
        }
        let state = self.persistence.load()?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for id in bot_ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            if !state.policies.iter().any(|row| &row.bot_id == id) && !state.chats.iter().any(|row| &row.bot_id == id) {
                out.push(id.clone());
            }
        }
        Ok(out)
    }

    /// `saveRoutineModelsState`.
    pub fn save_routine_models_state(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> CapResult<()>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<()> {
        self.require_initialized()?;
        if next.len() > 4 * 1024 * 1024 {
            return Err(unavailable("Saved routine model history is full. No admitted work was discarded."));
        }
        self.publish_private_document("routineModels", previous, next, assert_current, is_current)
    }

    /// `savePeerMessagingState`.
    pub fn save_peer_messaging_state(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> CapResult<()>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<()> {
        self.require_initialized()?;
        if next.len() > 2 * 1024 * 1024 {
            return Err(unavailable("Protected Bot messaging history is full. No unfinished exchange was discarded."));
        }
        self.publish_private_document("peerMessaging", previous, next, assert_current, is_current)
    }

    /// `saveUrlWatchAuthorityState`.
    pub fn save_url_watch_authority_state(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> CapResult<()>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<()> {
        self.require_initialized()?;
        if next.len() > 1024 * 1024 {
            return Err(unavailable("Protected URL watch authority storage is full."));
        }
        self.publish_private_document("urlWatchAuthority", previous, next, assert_current, is_current)
    }

    fn publish_private_document(
        &self,
        key: &'static str,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> CapResult<()>,
        is_current: &dyn Fn() -> bool,
    ) -> CapResult<()> {
        for attempt in 0..8 {
            let sequence = self.persistence.load()?.sequence;
            assert_current()?;
            let invalidated = Mutex::new(false);
            let previous = previous.map(str::to_owned);
            let next = next.to_owned();
            let mutation = |state: &mut BotCapabilityState| -> CapResult<Box<dyn Any + Send>> {
                let current = match key {
                    "routineModels" => state.routine_models.as_deref(),
                    "peerMessaging" => state.peer_messaging.as_deref(),
                    _ => state.url_watch_authority.as_deref(),
                };
                if current != previous.as_deref() {
                    return Err(unavailable("Protected Bot authority changed concurrently."));
                }
                if state.sequence != sequence {
                    *invalidated.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                    return Err(unavailable("Bot authority changed during protected publication."));
                }
                if state.sequence >= 9_007_199_254_740_991 {
                    return Err(CapabilityError::Unavailable(
                        crate::capability::errors::BotCapabilityUnavailableError::new().message,
                    ));
                }
                state.sequence += 1;
                match key {
                    "routineModels" => state.routine_models = Some(next.clone()),
                    "peerMessaging" => state.peer_messaging = Some(next.clone()),
                    _ => state.url_watch_authority = Some(next.clone()),
                }
                let text = serde_json::to_string(&bot_capability_state_to_value(state))
                    .map_err(|e| CapabilityError::Message(e.to_string()))?;
                if text.len() > MAX_BOT_CAPABILITY_STATE_BYTES {
                    return Err(unavailable("Protected Bot history is full. No admitted work was discarded."));
                }
                Ok(boxed_any(()))
            };
            let mut mutation_fn = |state: &mut BotCapabilityState| mutation(state);
            let result = self.persistence.update(&mut mutation_fn, is_current);
            match result {
                Ok(_) => return Ok(()),
                Err(error) => {
                    let was_invalidated = *invalidated.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !was_invalidated || attempt == 7 {
                        return Err(error);
                    }
                }
            }
        }
        Err(CapabilityError::Message("protected publication did not settle".to_owned()))
    }

    /// `createBotPolicy`.
    pub fn create_bot_policy(&self, input: &StoreCreateBotPolicyInput<'_>) -> CapResult<BotAccessView> {
        self.require_initialized()?;
        let creation = CreateBotPolicyInput {
            bot_id: input.bot_id,
            catalog: input.catalog,
            access: input.access,
            binding: input.binding,
            model_binding: input.model_binding,
            vision_model_binding: input.vision_model_binding,
        };
        self.mutate_state(input.assert_current, |editor| editor.create_bot_policy(&creation))
    }

    /// `updateBotPolicy`.
    pub fn update_bot_policy(&self, input: &StoreUpdateBotPolicyInput<'_>) -> CapResult<BotAccessView> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        let policy = state
            .policies
            .iter()
            .find(|entry| entry.bot_id == input.bot_id)
            .ok_or_else(|| {
                CapabilityError::Unavailable(crate::capability::errors::BotCapabilityUnavailableError::new().message)
            })?
            .clone();
        if policy.revision != input.expected_revision {
            return Err(CapabilityError::RevisionConflict(policy.revision.clone()));
        }
        let access = parse_bot_access_update(input.access)?;
        if access.catalog_revision() != input.catalog.revision {
            return Err(CapabilityError::CatalogConflict(input.catalog.revision.clone()));
        }
        if let crate::capability::shared::BotAccessUpdate::Custom { custom, .. } = &access {
            let retained = if policy.is_custom() {
                policy.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else {
                Vec::new()
            };
            validate_selection_against_catalog(
                custom,
                input.catalog,
                &SelectionValidationOptions { require_available: None, retained_skill_ids: Some(retained) },
            )?;
            let binding_value = match input.binding {
                Some(binding) => serde_json::to_value(binding).map_err(|e| CapabilityError::Message(e.to_string()))?,
                None => Value::Null,
            };
            let binding = parse_bound_bot_custom_selection(&binding_value)
                .map_err(|e| CapabilityError::Message(e.to_string()))?;
            if binding.catalog_revision != *access.catalog_revision()
                || !bot_custom_selections_equal(&binding.selection, custom)
            {
                return Err(unavailable("Custom Bot access binding does not match the requested policy."));
            }
        } else if input.binding.is_some() {
            return Err(unavailable("Full Access cannot persist a Custom private binding."));
        }
        validate_vision_selection_against_catalog(access.vision_model().and_then(|v| v), input.catalog)?;
        let narrowing = bot_policy_transition_narrows(&policy, &access);
        let may_change_full_model = access.is_full()
            && match &access {
                crate::capability::shared::BotAccessUpdate::Full { provider_id, .. } => provider_id.is_some(),
                _ => false,
            };
        let companion_changes = match access.vision_model() {
            None => false,
            Some(None) => policy.vision_model.is_some(),
            Some(Some(selection)) => match (&policy.vision_model, input.vision_model_binding) {
                (Some(previous), Some(binding)) => {
                    let next = parse_bound_bot_provider_model(
                        &serde_json::to_value(binding).map_err(|e| CapabilityError::Message(e.to_string()))?,
                    )
                    .map_err(|e| CapabilityError::Message(e.to_string()))?;
                    previous.selection.provider_id != selection.provider_id
                        || previous.selection.model_id != selection.model_id
                        || bound_bot_provider_model_fingerprint(&previous.binding).ok()
                            != bound_bot_provider_model_fingerprint(&next).ok()
                }
                _ => true,
            },
        };
        let previous_full_web_search_enabled = policy.is_full() && policy.web_search_enabled == Some(true);
        let next_full_web_search_enabled = match &access {
            crate::capability::shared::BotAccessUpdate::Full { web_search_enabled, .. } => {
                web_search_enabled.unwrap_or(previous_full_web_search_enabled)
            }
            _ => false,
        };
        let web_search_changed = previous_full_web_search_enabled != next_full_web_search_enabled;
        if narrowing || may_change_full_model || companion_changes || web_search_changed {
            self.leases.invalidate_bot(&policy.bot_id).map_err(lease_error)?;
        }
        let update = UpdateBotPolicyInput {
            bot_id: input.bot_id,
            expected_revision: input.expected_revision,
            catalog: input.catalog,
            access: input.access,
            binding: input.binding,
            model_binding: input.model_binding,
            vision_model_binding: input.vision_model_binding,
            canonical_chat_id: input.canonical_chat_id,
        };
        let result = self.mutate_state(input.assert_current, |editor| editor.update_bot_policy(&update))?;
        if result.authority_changed {
            self.leases.publish_bot_epoch(&policy.bot_id, result.policy_epoch).map_err(lease_error)?;
            for (chat_id, epoch) in &result.narrowed_chats {
                self.leases.publish_chat_epoch(&policy.bot_id, chat_id, *epoch).map_err(lease_error)?;
            }
        }
        Ok(result.view)
    }

    /// `getChatPolicy`.
    pub fn get_chat_policy(&self, chat_id: &str) -> CapResult<BotChatAccessView> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        crate::capability::store_core::project_bot_chat_access_view(&state, chat_id)
    }

    /// `inspectArchivedReadAuthority`.
    pub fn inspect_archived_read_authority(
        &self,
        bot_id: &str,
        chat_id: &str,
    ) -> CapResult<BotArchivedReadAuthoritySnapshot> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).inspect_archived_read_authority(bot_id, chat_id)
    }

    /// `createChatPolicy`.
    pub fn create_chat_policy(&self, input: &StoreCreateChatPolicyInput<'_>) -> CapResult<BotChatAccessView> {
        self.require_initialized()?;
        let creation = CreateChatPolicyInput {
            chat_id: input.chat_id,
            bot_id: input.bot_id,
            expected_bot_policy_revision: input.expected_bot_policy_revision,
            catalog: input.catalog,
            custom: input.custom,
        };
        self.mutate_state(input.assert_current, |editor| editor.create_chat_policy(&creation))
    }

    /// `updateChatPolicy`.
    pub fn update_chat_policy(&self, input: &StoreUpdateChatPolicyInput<'_>) -> CapResult<BotChatAccessView> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        let chat = state
            .chats
            .iter()
            .find(|entry| entry.chat_id == input.chat_id)
            .ok_or_else(|| {
                CapabilityError::Unavailable(crate::capability::errors::BotCapabilityUnavailableError::new().message)
            })?
            .clone();
        if chat.revision != input.expected_revision {
            return Err(CapabilityError::RevisionConflict(chat.revision.clone()));
        }
        let policy = state
            .policies
            .iter()
            .find(|entry| entry.bot_id == chat.bot_id)
            .ok_or_else(|| {
                CapabilityError::Unavailable(crate::capability::errors::BotCapabilityUnavailableError::new().message)
            })?
            .clone();
        let access = parse_bot_chat_access_update(input.access)?;
        if access.catalog_revision() != input.catalog.revision {
            return Err(CapabilityError::CatalogConflict(input.catalog.revision.clone()));
        }
        if access.expected_bot_policy_revision() != policy.revision {
            return Err(CapabilityError::RevisionConflict(policy.revision.clone()));
        }
        if let crate::capability::shared::BotChatAccessUpdate::Custom { custom, .. } = &access {
            let retained = if chat.is_custom() {
                chat.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else if policy.is_custom() {
                policy.custom.as_ref().map(|c| c.skill_ids.clone()).unwrap_or_default()
            } else {
                Vec::new()
            };
            validate_selection_against_catalog(
                custom,
                input.catalog,
                &SelectionValidationOptions { require_available: None, retained_skill_ids: Some(retained) },
            )?;
            if policy.is_custom()
                && !policy
                    .custom
                    .as_ref()
                    .is_some_and(|policy_custom| bot_custom_selection_is_subset(custom, policy_custom, None))
            {
                return Err(CapabilityError::Subset);
            }
        }
        let narrowing = bot_chat_transition_narrows(&chat, &access);
        if narrowing {
            self.leases.invalidate_chat(&chat.bot_id, &chat.chat_id).map_err(lease_error)?;
        }
        let update = UpdateChatPolicyInput {
            chat_id: input.chat_id,
            expected_revision: input.expected_revision,
            catalog: input.catalog,
            access: input.access,
        };
        let result = self.mutate_state(input.assert_current, |editor| editor.update_chat_policy(&update))?;
        if result.narrowed {
            self.leases.publish_chat_epoch(&chat.bot_id, &chat.chat_id, result.policy_epoch).map_err(lease_error)?;
        }
        Ok(result.view)
    }

    /// `copyChatPolicy`.
    pub fn copy_chat_policy(
        &self,
        source_chat_id: &str,
        target_chat_id: &str,
        bot_id: &str,
    ) -> CapResult<BotChatAccessView> {
        self.require_initialized()?;
        self.mutate_state(None, |editor| editor.copy_chat_policy(source_chat_id, target_chat_id, bot_id))
    }

    /// `deleteChatPolicy`.
    pub fn delete_chat_policy(&self, chat_id: &str, bot_id: &str) -> CapResult<bool> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        if let Some(chat) = state.chats.iter().find(|entry| entry.chat_id == chat_id)
            && chat.bot_id != bot_id
        {
            return Err(CapabilityError::Unavailable(
                crate::capability::errors::BotCapabilityUnavailableError::new().message,
            ));
        }
        if !state.chats.iter().any(|entry| entry.chat_id == chat_id) {
            return Ok(false);
        }
        self.leases.invalidate_chat(bot_id, chat_id).map_err(lease_error)?;
        let deleted = self.mutate_state(None, |editor| editor.delete_chat_policy(chat_id, bot_id))?;
        self.leases.invalidate_chat(bot_id, chat_id).map_err(lease_error)?;
        Ok(deleted)
    }

    /// `rollbackUncommittedBotPolicy`.
    pub fn rollback_uncommitted_bot_policy(&self, bot_id: &str, identity_committed: bool) -> CapResult<bool> {
        self.require_initialized()?;
        if identity_committed {
            return Err(unavailable("A committed Bot identity cannot hard-delete its access policy."));
        }
        let state = self.persistence.load()?;
        if !state.policies.iter().any(|entry| entry.bot_id == bot_id) {
            return Ok(false);
        }
        self.leases.invalidate_bot(bot_id).map_err(lease_error)?;
        let removed = self.mutate_state(None, |editor| editor.rollback_uncommitted_bot_policy(bot_id, false))?;
        self.leases.invalidate_bot(bot_id).map_err(lease_error)?;
        Ok(removed)
    }

    /// `admit`.
    pub fn admit(&self, input: &BotCapabilityAdmitInput<'_>) -> CapResult<BotCapabilityAdmission> {
        self.require_initialized()?;
        let routine = match input.routine_model_grant {
            Some(grant) => Some(inspect_bot_routine_model_grant(grant).map_err(CapabilityError::Message)?),
            None => None,
        };
        if let Some(routine) = &routine {
            if routine.claim.bot_id != input.bot_id {
                return Err(BotCapabilityUnavailableError::new().into());
            }
            routine.assert_current().map_err(|error| CapabilityError::Message(error.to_string()))?;
        }
        let state = self.persistence.load()?;
        let editor = self.editor_for(state.clone());
        editor.assert_bot_may_act(input.audience_id, input.bot_id, input.chat_id)?;
        if routine.is_none()
            && let Some(snapshot) = input.snapshot
            && editor.has_stale_model_bindings(input.bot_id, snapshot)?
        {
            let snapshot = snapshot.clone();
            let bot_id = input.bot_id.to_owned();
            self.mutate_state(None, |editor| editor.refresh_stale_model_bindings(&bot_id, &snapshot))?;
        }
        let state = self.persistence.load()?;
        let editor = self.editor_for(state);
        let authority = editor.assert_bot_may_act(input.audience_id, input.bot_id, input.chat_id)?;
        let model_authority = match &routine {
            Some(routine) => Some(StoredBotModelAuthority {
                selection: BotModelSelection {
                    provider_id: routine.binding.provider_option.id.clone(),
                    model_id: routine.binding.model_option.id.clone(),
                },
                binding: routine.binding.clone(),
            }),
            None => editor.get_bot_model_authority(input.bot_id)?,
        };
        let vision_model_authority = editor.get_bot_vision_model_authority(input.bot_id)?.filter(|vision| {
            // A routine runs on its own model, so a drifted image model is dropped, not fatal.
            match (&routine, input.snapshot) {
                (Some(_), Some(snapshot)) => assert_bound_bot_provider_model_current(&vision.binding, snapshot).is_ok(),
                _ => true,
            }
        });
        if authority.effective_custom.is_some() || model_authority.is_some() || vision_model_authority.is_some() {
            let Some(snapshot) = input.snapshot else {
                return Err(unavailable("Current Bot capability bindings are required for Bot access."));
            };
            editor.assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
                bot_id: input.bot_id,
                chat_id: input.chat_id,
                snapshot,
                skills_enabled: input.skills_enabled,
                routine_model_grant: input.routine_model_grant,
            })?;
        }
        let lease = self
            .leases
            .acquire(&BotCapabilityLeaseIdentity {
                audience_id: input.audience_id.to_owned(),
                bot_id: authority.policy.bot_id.clone(),
                bot_policy_epoch: authority.policy.policy_epoch,
                chat_id: authority.chat.as_ref().map(|chat| chat.chat_id.clone()),
                chat_policy_epoch: authority.chat.as_ref().map(|chat| chat.policy_epoch),
            })
            .map_err(lease_error)?;
        Ok(BotCapabilityAdmission {
            policy: authority.policy,
            chat: authority.chat,
            effective_custom: authority.effective_custom,
            model_authority,
            vision_model_authority,
            lease,
        })
    }

    /// `admitConnectorSource`.
    pub fn admit_connector_source(
        &self,
        input: &BotCapabilityConnectorSourceInput<'_>,
    ) -> CapResult<BotCapabilityConnectorAdmission> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        let editor = self.editor_for(state);
        let authority = editor.assert_bot_may_act(input.audience_id, input.bot_id, Some(input.chat_id))?;
        let mut connection: Option<BoundBotConnection> = None;
        if let Some(effective) = &authority.effective_custom {
            let binding = editor.get_bot_binding(input.bot_id)?;
            let found_connection = binding.as_ref().and_then(|binding| {
                binding
                    .connections
                    .iter()
                    .find(|item| {
                        item.source_id == input.server_id && effective.connection_ids.contains(&item.option.id)
                    })
                    .cloned()
            });
            let schedules = binding.as_ref().is_some_and(|binding| {
                binding
                    .other_capabilities
                    .iter()
                    .any(|item| item.kind == "schedules" && effective.other_capability_ids.contains(&item.option.id))
            });
            let full_reduction = authority.policy.is_full()
                && input.source_selection_ids.is_some_and(|(connection_id, schedules_id)| {
                    effective.connection_ids.iter().any(|id| id == connection_id)
                        && effective.other_capability_ids.iter().any(|id| id == schedules_id)
                });
            if (found_connection.is_none() || !schedules) && !full_reduction {
                return Err(unavailable("Allow this exact connector and Schedules in this Bot's current access."));
            }
            connection = found_connection;
        }
        let Some(chat) = &authority.chat else {
            return Err(CapabilityError::Message("Connector source admission requires a chat policy.".to_owned()));
        };
        let lease = self
            .leases
            .acquire(&BotCapabilityLeaseIdentity {
                audience_id: input.audience_id.to_owned(),
                bot_id: input.bot_id.to_owned(),
                bot_policy_epoch: authority.policy.policy_epoch,
                chat_id: Some(input.chat_id.to_owned()),
                chat_policy_epoch: Some(chat.policy_epoch),
            })
            .map_err(lease_error)?;
        Ok(BotCapabilityConnectorAdmission {
            policy: authority.policy,
            chat: authority.chat,
            effective_custom: authority.effective_custom,
            model_authority: None,
            vision_model_authority: None,
            lease,
            connection,
        })
    }

    /// `invalidateBotAuthority`.
    pub fn invalidate_bot_authority(&self, bot_id: &str) -> CapResult<()> {
        self.leases.invalidate_bot(bot_id).map_err(lease_error)
    }

    /// `invalidateChatAuthority`.
    pub fn invalidate_chat_authority(&self, bot_id: &str, chat_id: &str) -> CapResult<()> {
        self.leases.invalidate_chat(bot_id, chat_id).map_err(lease_error)
    }

    /// `assertAuthorityBindingsCurrent`.
    pub fn assert_authority_bindings_current(
        &self,
        input: &AssertAuthorityBindingsCurrentInput<'_>,
    ) -> CapResult<Option<BoundBotCustomSelection>> {
        self.require_initialized()?;
        let state = self.persistence.load()?;
        self.editor_for(state).assert_authority_bindings_current(input)
    }
}

/// `createBotCapabilityStore`.
pub fn create_bot_capability_store(options: BotCapabilityStoreOptions) -> BotCapabilityStore {
    BotCapabilityStore::new(options)
}

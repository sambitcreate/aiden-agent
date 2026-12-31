//! port-of: main/services/bot-application-service.test.ts

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::application_service::{
    AppApprovedFoldersPort, AppBotAccessUpdate, AppBotAccessView, AppBotBinding, AppBotCreatedEvent, AppBotStorePort,
    AppBoundConnection, AppBoundFileScope, AppCapabilityStorePort, AppCatalogPort, AppCatalogSnapshot, AppChat,
    AppChatAccessUpdate, AppChatAccessView, AppChatMessage, AppChatStorePort, AppInventoryAudit, AppInventoryLease,
    AppInventoryLeasePort, AppLegacyTranscriptWipePort, AppLifecycleJournalPort, AppManagedWorkspacePort,
    AppMigrationSealPort, AppModelAuthority, AppRetainedProvider, ApprovedFolderRoot, BOT_FOLDER_GRANT_DRIFT_MESSAGE,
    BotAllowedFolderEntry, BotApplicationDeps, BotApplicationError, BotApplicationService, BotFolderApprovalReceipt,
    BotStartProblem, CreateBotApplicationInput, CreateBotChatInput, InspectedHome, UpdateBotAccessInput,
};
use aiden_bots::capability::shared::{
    BotCapabilityCatalog, BotCapabilityOption, BotCustomSelection, BotFileScopeKind, BotFileScopeOption,
    BotModelOption, BotNoticeDecision, BotNoticeStatus, BotProviderOption,
};
use aiden_bots::folder_grant_journal::{
    BOT_FOLDER_GRANT_JOURNAL_READ_ERROR, BotFolderApprovalTally, BotFolderGrantInput, BotFolderGrantJournal,
    BotFolderGrantRecord, FileBotFolderGrantJournal, FolderIdentity,
};
use aiden_bots::issues::service::{
    BotIssueActResult, BotIssueAllowFolderError, BotIssueAllowFolderRequest, BotIssueDeliveryFunnel,
    BotIssueDeliveryInput, BotIssueRaise, BotIssueResumeResult, BotIssueService, BotIssueServiceActions,
    BotIssueServiceDeps,
};
use aiden_bots::issues::store::{
    BotAccessAuthorization, BotAccessIdentity, BotIssueAccess, BotIssueAction, BotIssueKind, BotIssueResolution,
    BotIssueStore,
};
use aiden_bots::lifecycle_journal::{
    BotLifecycleBeginInput, BotLifecycleKind, BotLifecycleLookup, BotLifecycleOperation, BotLifecycleStage,
    BotLifecycleSubject,
};
use aiden_bots::managed_workspace::{
    BotManagedWorkspaceHandle, BotManagedWorkspaceIncarnation, BotManagedWorkspaceReservation,
    BotManagedWorkspaceResolution,
};
use aiden_bots::mutation_gate::BotMutationGate;
use aiden_bots::plans::domain::{ApprovedRoot, BotAccessResolution, BotAccessTargetDeps, resolve_bot_access_target};
use aiden_bots::types::{
    BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotCreateInput, BotDefinition, BotUpdateInput,
    DEFAULT_BOT_AVATAR,
};
use serde_json::{Value, json};
use tempfile::TempDir;

mod startup;

const WORKSPACE_ID: &str = "11111111-1111-4111-8111-111111111111";
const CATALOG_REVISION: &str = "catalog:1";

fn make_bot(id: &str) -> BotDefinition {
    BotDefinition {
        id: id.into(),
        revision: format!("botrev:{id}"),
        name: "Planner".into(),
        description: Some("Keeps projects moving".into()),
        instructions: "Help plan projects.".into(),
        avatar: DEFAULT_BOT_AVATAR,
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
        created_at: 1,
        updated_at: 1,
    }
}

fn make_create_input(name: &str) -> BotCreateInput {
    BotCreateInput { name: name.into(), description: None, instructions: "Plan.".into(), avatar: DEFAULT_BOT_AVATAR }
}

fn make_custom_sel() -> BotCustomSelection {
    BotCustomSelection {
        provider_id: "provider:opaque".into(),
        model_id: "model:opaque".into(),
        file_scope_ids: vec!["scope:home".into()],
        shell_enabled: false,
        connection_ids: Vec::new(),
        skill_ids: Vec::new(),
        other_capability_ids: Vec::new(),
    }
}

fn approval_tally() -> BotFolderApprovalTally {
    BotFolderApprovalTally {
        version: 1,
        authorization_fingerprint: "d".repeat(64),
        offered: true,
        decided_at: 1_793_793_600_000,
    }
}

// ---------------------------------------------------------------------------
// Shared fixture backing all 74 tests
// ---------------------------------------------------------------------------

struct FixtureState {
    events: Vec<String>,
    catalog_targets: Vec<Option<String>>,
    policy_catalog_revisions: Vec<String>,
    policy_accesses: Vec<AppBotAccessUpdate>,
    bind_catalog_revisions: Vec<String>,
    catalog_retained_providers: Vec<Vec<AppRetainedProvider>>,

    bots: Vec<BotDefinition>,
    archived_ids: HashSet<String>,
    chats: HashMap<String, AppChat>,
    policies: HashMap<String, AppBotAccessView>,
    authority_statuses: HashMap<String, String>,
    chat_policies: HashMap<String, AppChatAccessView>,
    bot_bindings: HashMap<String, AppBotBinding>,
    model_authorities: HashMap<String, AppModelAuthority>,
    homes: HashMap<String, BotManagedWorkspaceHandle>,
    pending: HashMap<String, BotLifecycleOperation>,

    revision: usize,
    identity_revision: usize,
    chat_seq: usize,
    op_seq: usize,
    migration_sealed: bool,
    fail_identity_create: bool,
    fail_model_write_remaining: usize,
    fail_journal_once_after: Option<(String, BotLifecycleStage)>,
    fail_pending_read_after_event: Option<String>,
    catalog_revision_plan: VecDeque<String>,
    catalog_refused: bool,
    missing_folders: HashSet<String>,
    last_planned_revision: String,
    connections: Vec<(String, String, bool)>, // (id, sourceId, available)
    inventory_invalidation_plan: VecDeque<bool>,
    inventory_lease_acquisitions: usize,
    web_search_enabled: HashMap<String, bool>,
    extra_other_caps: Vec<(String, String)>, // (id, kind)
    skills_enabled: Option<bool>,
    reconcile_states: HashMap<String, VecDeque<String>>,
    drifted_bots: HashSet<String>,

    // Folder state
    approved_roots: Vec<ApprovedFolderRoot>,
    folder_adds: usize,
    folder_removes: usize,
    folder_saves: usize,
    fail_update_bot_policy_msg: Option<String>,
    fail_update_bot_policy_after_publish: bool,
    fail_remove_owned_msg: Option<String>,
    fail_add_after_create_msg: Option<String>,
    fail_chat_remove_msg: Option<String>,
    fail_get_bot_policy_err: Option<BotApplicationError>,
    fail_approved_list_msg: Option<String>,
    on_add_hook:
        Option<Arc<dyn Fn(&ApprovedFolderRoot, &mut FixtureState) -> Result<(), BotApplicationError> + Send + Sync>>,
    on_bind_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    on_bot_update_hook: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    on_get_bot_binding_hook:
        Option<Arc<dyn Fn(&str, &mut FixtureState) -> Result<(), BotApplicationError> + Send + Sync>>,
}

impl FixtureState {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            catalog_targets: Vec::new(),
            policy_catalog_revisions: Vec::new(),
            policy_accesses: Vec::new(),
            bind_catalog_revisions: Vec::new(),
            catalog_retained_providers: Vec::new(),
            bots: Vec::new(),
            archived_ids: HashSet::new(),
            chats: HashMap::new(),
            policies: HashMap::new(),
            authority_statuses: HashMap::new(),
            chat_policies: HashMap::new(),
            bot_bindings: HashMap::new(),
            model_authorities: HashMap::new(),
            homes: HashMap::new(),
            pending: HashMap::new(),
            revision: 0,
            identity_revision: 0,
            chat_seq: 0,
            op_seq: 0,
            migration_sealed: false,
            fail_identity_create: false,
            fail_model_write_remaining: 0,
            fail_journal_once_after: None,
            fail_pending_read_after_event: None,
            catalog_revision_plan: VecDeque::new(),
            catalog_refused: false,
            missing_folders: HashSet::new(),
            last_planned_revision: CATALOG_REVISION.into(),
            connections: Vec::new(),
            inventory_invalidation_plan: VecDeque::new(),
            inventory_lease_acquisitions: 0,
            web_search_enabled: HashMap::new(),
            extra_other_caps: Vec::new(),
            skills_enabled: None,
            reconcile_states: HashMap::new(),
            drifted_bots: HashSet::new(),
            approved_roots: Vec::new(),
            folder_adds: 0,
            folder_removes: 0,
            folder_saves: 0,
            fail_update_bot_policy_msg: None,
            fail_update_bot_policy_after_publish: false,
            fail_remove_owned_msg: None,
            fail_add_after_create_msg: None,
            fail_chat_remove_msg: None,
            fail_get_bot_policy_err: None,
            fail_approved_list_msg: None,
            on_add_hook: None,
            on_bind_hook: None,
            on_bot_update_hook: None,
            on_get_bot_binding_hook: None,
        }
    }

    fn next_bot_policy(&mut self, bot_id: &str) -> AppBotAccessView {
        self.revision += 1;
        AppBotAccessView {
            bot_id: bot_id.into(),
            access_mode: "full".into(),
            revision: format!("revision:policy:{}", self.revision),
            policy_epoch: "epoch:1".into(),
            summary: "Full".into(),
            custom: None,
        }
    }

    fn next_chat_policy(&mut self, bot_id: &str, chat_id: &str) -> AppChatAccessView {
        self.revision += 1;
        let bp_rev =
            self.policies.get(bot_id).map(|p| p.revision.clone()).unwrap_or_else(|| "revision:policy:missing".into());
        AppChatAccessView {
            bot_id: bot_id.into(),
            chat_id: chat_id.into(),
            mode: "inherit".into(),
            revision: format!("revision:chat:{}", self.revision),
            bot_policy_revision: bp_rev,
            summary: "Full".into(),
            custom: None,
        }
    }

    fn build_catalog(&mut self, use_plan: bool) -> AppCatalogSnapshot {
        let rev = if use_plan {
            if let Some(next) = self.catalog_revision_plan.pop_front() {
                self.last_planned_revision = next;
            }
            self.last_planned_revision.clone()
        } else {
            CATALOG_REVISION.into()
        };
        let mut file_scopes = vec![BotFileScopeOption {
            id: "scope:home".into(),
            label: "Bot folder".into(),
            available: true,
            description: None,
            kind: BotFileScopeKind::BotHome,
        }];
        let mut file_scope_res = vec![("home".into(), "scope:home".into(), "bot_home".into(), true)];
        for root in &self.approved_roots {
            let opt_id = format!("scope:{}", root.id);
            file_scopes.push(BotFileScopeOption {
                id: opt_id.clone(),
                label: root.label.clone(),
                available: true,
                description: None,
                kind: BotFileScopeKind::ApprovedLocation,
            });
            file_scope_res.push((root.id.clone(), opt_id, "approved_location".into(), true));
        }
        let conn_opts: Vec<BotCapabilityOption> = self
            .connections
            .iter()
            .map(|(id, _, avail)| BotCapabilityOption {
                id: id.clone(),
                label: id.clone(),
                description: None,
                available: *avail,
            })
            .collect();
        let conn_res: Vec<(String, String, bool)> =
            self.connections.iter().map(|(id, src, avail)| (src.clone(), id.clone(), *avail)).collect();
        let other_opts: Vec<BotCapabilityOption> = self
            .extra_other_caps
            .iter()
            .map(|(id, _)| BotCapabilityOption {
                id: id.clone(),
                label: id.clone(),
                description: None,
                available: true,
            })
            .collect();
        let cat = BotCapabilityCatalog {
            revision: rev,
            providers: vec![BotProviderOption {
                id: "provider:opaque".into(),
                label: "Provider".into(),
                available: true,
                models: vec![BotModelOption {
                    id: "model:opaque".into(),
                    label: "Model".into(),
                    available: true,
                    supports_images: Some(false),
                }],
            }],
            file_scopes,
            shell_available: true,
            connections: conn_opts,
            skills: Vec::new(),
            skills_enabled: self.skills_enabled,
            other_capabilities: other_opts,
            notice: json!({
                "status": "acknowledged",
                "acceptedAt": "2026-08-23T00:00:00.000Z",
                "acceptedDecision": "continue_full",
            }),
        };
        AppCatalogSnapshot {
            catalog: cat,
            providers: vec![(
                "provider:opaque".into(),
                "provider:exact".into(),
                vec![("model:opaque".into(), "model:exact".into(), true)],
            )],
            file_scopes: file_scope_res,
            connections: conn_res,
            other_capabilities: self.extra_other_caps.clone(),
            full_snapshot: None,
        }
    }
}

struct MockPorts {
    st: Arc<Mutex<FixtureState>>,
    home_dir: PathBuf,
    private_root: PathBuf,
    journal: Arc<Mutex<Arc<dyn BotFolderGrantJournal>>>,
}

impl AppBotStorePort for MockPorts {
    fn list(&self) -> Result<Vec<BotDefinition>, BotApplicationError> {
        let g = self.st.lock().unwrap();
        Ok(g.bots.iter().filter(|b| !g.archived_ids.contains(&b.id)).cloned().collect())
    }
    fn get(&self, id: &str) -> Result<Option<BotDefinition>, BotApplicationError> {
        let g = self.st.lock().unwrap();
        if g.archived_ids.contains(id) {
            return Ok(None);
        }
        Ok(g.bots.iter().find(|b| b.id == id).cloned())
    }
    fn create_with_id(&self, id: &str, input: &BotCreateInput) -> Result<BotDefinition, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("identity:create".into());
        if g.fail_identity_create {
            return Err("identity failed".into());
        }
        let mut b = make_bot(id);
        b.name = input.name.clone();
        b.instructions = input.instructions.clone();
        b.avatar = input.avatar;
        g.bots.push(b.clone());
        Ok(b)
    }
    fn update(&self, input: &BotUpdateInput) -> Result<BotDefinition, BotApplicationError> {
        let hook = self.st.lock().unwrap().on_bot_update_hook.clone();
        if let Some(h) = hook {
            h(&input.name);
        }
        let mut g = self.st.lock().unwrap();
        let pos = g.bots.iter().position(|b| b.id == input.id).ok_or(BotApplicationError::MissingBot)?;
        if !input.expected_revision.is_empty() && g.bots[pos].revision != input.expected_revision {
            return Err("This Bot changed on another surface. Refresh it and try again.".into());
        }
        g.identity_revision += 1;
        let next_rev = format!("botrev:{}:{}", input.id, g.identity_revision);
        let b = &mut g.bots[pos];
        b.name = input.name.clone();
        b.description = input.description.clone();
        b.instructions = input.instructions.clone();
        b.avatar = input.avatar;
        b.revision = next_rev;
        b.updated_at += 1;
        let out = b.clone();
        g.events.push("identity:update".into());
        Ok(out)
    }
    fn delete(&self, id: &str) -> Result<bool, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("identity:delete".into());
        g.archived_ids.remove(id);
        if let Some(pos) = g.bots.iter().position(|b| b.id == id) {
            g.bots.remove(pos);
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn stored_ids(&self) -> Result<Vec<String>, BotApplicationError> {
        Ok(self.st.lock().unwrap().bots.iter().map(|b| b.id.clone()).collect())
    }
    fn legacy_archived_ids(&self) -> Result<Vec<String>, BotApplicationError> {
        let g = self.st.lock().unwrap();
        Ok(g.bots.iter().filter(|b| g.archived_ids.contains(&b.id)).map(|b| b.id.clone()).collect())
    }
}

impl AppChatStorePort for MockPorts {
    fn list(&self) -> Result<Vec<AppChat>, BotApplicationError> {
        Ok(self.st.lock().unwrap().chats.values().cloned().collect())
    }
    fn get(&self, id: &str) -> Result<Option<AppChat>, BotApplicationError> {
        Ok(self.st.lock().unwrap().chats.get(id).cloned())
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
        let mut g = self.st.lock().unwrap();
        g.events.push("chat:create".into());
        let chat = AppChat {
            id: id.into(),
            title: title.into(),
            workspace_id: Some(workspace_id.into()),
            bot_id: Some(bot_id.into()),
            provider_id: Some(provider_id.into()),
            model: Some(model.into()),
            created_at: 1,
            updated_at: 1,
            messages: Vec::new(),
        };
        g.chats.insert(chat.id.clone(), chat.clone());
        Ok(chat)
    }
    fn remove(
        &self,
        id: &str,
        assert_current: &dyn Fn(Option<&AppChat>) -> Result<(), BotApplicationError>,
    ) -> Result<(), BotApplicationError> {
        let cur = self.st.lock().unwrap().chats.get(id).cloned();
        assert_current(cur.as_ref())?;
        let mut g = self.st.lock().unwrap();
        if let Some(ref msg) = g.fail_chat_remove_msg {
            return Err(BotApplicationError::Other(msg.clone()));
        }
        g.events.push("chat:remove".into());
        g.chats.remove(id);
        Ok(())
    }
    fn clear_messages(
        &self,
        id: &str,
        assert_current: &dyn Fn(&AppChat) -> Result<(), BotApplicationError>,
    ) -> Result<bool, BotApplicationError> {
        let Some(cur) = self.st.lock().unwrap().chats.get(id).cloned() else {
            return Ok(false);
        };
        assert_current(&cur)?;
        let mut g = self.st.lock().unwrap();
        g.events.push("chat:clear".into());
        let c = g.chats.get_mut(id).unwrap();
        let changed = !c.messages.is_empty();
        c.messages.clear();
        Ok(changed)
    }
    fn list_by_bot(&self, bot_id: &str) -> Result<Vec<AppChat>, BotApplicationError> {
        Ok(self.st.lock().unwrap().chats.values().filter(|c| c.bot_id.as_deref() == Some(bot_id)).cloned().collect())
    }
    fn set_bot_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: &dyn Fn(&AppChat) -> Result<(), BotApplicationError>,
    ) -> Result<AppChat, BotApplicationError> {
        let cur = self.st.lock().unwrap().chats.get(id).cloned().ok_or("missing chat")?;
        assert_current(&cur)?;
        let mut g = self.st.lock().unwrap();
        if g.fail_model_write_remaining > 0 {
            g.fail_model_write_remaining -= 1;
            return Err("chat model write interrupted".into());
        }
        let c = g.chats.get_mut(id).unwrap();
        c.provider_id = Some(provider_id.into());
        c.model = Some(model.into());
        let out = c.clone();
        g.events.push("chat:model-update".into());
        Ok(out)
    }
}

impl AppCapabilityStorePort for MockPorts {
    fn initialize(&self) -> Result<(), BotApplicationError> {
        self.st.lock().unwrap().events.push("policy:initialize".into());
        Ok(())
    }
    fn notice_status(&self, _: &str) -> Result<BotNoticeStatus, BotApplicationError> {
        Ok(BotNoticeStatus::Acknowledged {
            accepted_at: "2026-08-23T00:00:00.000Z".into(),
            accepted_decision: BotNoticeDecision::ContinueFull,
        })
    }
    fn acknowledge_notice(&self, _: &str, _: &str) -> Result<BotNoticeStatus, BotApplicationError> {
        self.notice_status("")
    }
    fn revoke_notice_audience(&self, _: &str) -> Result<bool, BotApplicationError> {
        Ok(true)
    }
    fn audit_bot_inventory(&self, bot_ids: &[String]) -> Result<AppInventoryAudit, BotApplicationError> {
        let g = self.st.lock().unwrap();
        let missing: Vec<String> = bot_ids.iter().filter(|id| !g.policies.contains_key(*id)).cloned().collect();
        let orphaned: Vec<String> = g.policies.keys().filter(|id| !bot_ids.iter().any(|b| b == *id)).cloned().collect();
        Ok(AppInventoryAudit { complete: missing.is_empty(), missing_bot_ids: missing, orphaned_bot_ids: orphaned })
    }
    fn migrate_legacy_bots_to_full(
        &self,
        bot_ids: &[String],
        chats: &[(String, String)],
        _: &str,
    ) -> Result<(), BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("policy:migrate-full".into());
        for id in bot_ids {
            if !g.policies.contains_key(id) {
                let p = g.next_bot_policy(id);
                g.policies.insert(id.clone(), p);
                g.authority_statuses.insert(id.clone(), "active".into());
            } else if g.authority_statuses.get(id).map(String::as_str) != Some("active") {
                return Err(BotApplicationError::CapabilityUnavailable("authority mismatch".into()));
            }
        }
        for (cid, bid) in chats {
            if !g.chat_policies.contains_key(cid) {
                let cp = g.next_chat_policy(bid, cid);
                g.chat_policies.insert(cid.clone(), cp);
            }
        }
        Ok(())
    }
    fn get_bot_policy(&self, bot_id: &str) -> Result<AppBotAccessView, BotApplicationError> {
        let g = self.st.lock().unwrap();
        if let Some(ref e) = g.fail_get_bot_policy_err {
            return Err(e.clone());
        }
        g.policies
            .get(bot_id)
            .cloned()
            .ok_or_else(|| BotApplicationError::CapabilityUnavailable("missing policy".into()))
    }
    fn get_bot_web_search_enabled(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        Ok(self.st.lock().unwrap().web_search_enabled.get(bot_id).copied().unwrap_or(false))
    }
    fn assert_bot_authority_matches_identity(&self, bot_id: &str, archived: bool) -> Result<(), BotApplicationError> {
        let g = self.st.lock().unwrap();
        let expected = if archived { "archived" } else { "active" };
        if g.authority_statuses.get(bot_id).map(String::as_str) != Some(expected) {
            return Err(BotApplicationError::CapabilityUnavailable("authority mismatch".into()));
        }
        Ok(())
    }
    fn delete_bot_authority(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("policy:delete".into());
        let removed = g.policies.remove(bot_id).is_some();
        g.authority_statuses.remove(bot_id);
        g.bot_bindings.remove(bot_id);
        g.chat_policies.retain(|_, v| v.bot_id != bot_id);
        Ok(removed)
    }
    fn get_bot_binding(&self, bot_id: &str) -> Result<Option<AppBotBinding>, BotApplicationError> {
        let hook = self.st.lock().unwrap().on_get_bot_binding_hook.clone();
        if let Some(h) = hook {
            let mut g = self.st.lock().unwrap();
            h(bot_id, &mut g)?;
            return Ok(g.bot_bindings.get(bot_id).cloned());
        }
        Ok(self.st.lock().unwrap().bot_bindings.get(bot_id).cloned())
    }
    fn get_bot_model_authority(&self, bot_id: &str) -> Result<Option<AppModelAuthority>, BotApplicationError> {
        Ok(self.st.lock().unwrap().model_authorities.get(bot_id).cloned())
    }
    fn assert_authority_bindings_current(
        &self,
        bot_id: &str,
        _: &AppCatalogSnapshot,
    ) -> Result<(), BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        if !g.bot_bindings.contains_key(bot_id) {
            return Err(BotApplicationError::CapabilityUnavailable("missing binding".into()));
        }
        g.events.push("policy:validate-current-binding".into());
        Ok(())
    }
    fn admit(
        &self,
        _: &str,
        bot_id: &str,
        chat_id: Option<&str>,
        _: &AppCatalogSnapshot,
    ) -> Result<Box<dyn FnOnce()>, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        if g.authority_statuses.get(bot_id).map(String::as_str) != Some("active")
            || chat_id.is_some_and(|cid| !g.chat_policies.contains_key(cid))
        {
            return Err(BotApplicationError::CapabilityUnavailable("authority unavailable".into()));
        }
        g.events.push("policy:admit".into());
        let st_c = self.st.clone();
        Ok(Box::new(move || {
            st_c.lock().unwrap().events.push("policy:release".into());
        }))
    }
    fn create_bot_policy(
        &self,
        bot_id: &str,
        _: &BotCapabilityCatalog,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        model_binding: Option<(&str, &str)>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        assert_current()?;
        let mut g = self.st.lock().unwrap();
        g.policy_catalog_revisions.push(access.catalog_revision.clone());
        g.policy_accesses.push(access.clone());
        g.events.push(if binding.is_some() { "policy:create:bound".into() } else { "policy:create".into() });
        let mut val = g.next_bot_policy(bot_id);
        if access.access_mode == "custom" {
            val.access_mode = "custom".into();
            val.summary = "Custom".into();
            val.custom = access.custom.clone();
        }
        g.policies.insert(bot_id.into(), val.clone());
        g.authority_statuses.insert(bot_id.into(), "active".into());
        if let Some(b) = binding {
            g.bot_bindings.insert(bot_id.into(), b.clone());
        }
        let pair = if access.access_mode == "custom" {
            binding.map(|b| (b.source_provider_id.clone(), b.source_model_id.clone()))
        } else {
            model_binding.map(|(p, m)| (p.to_owned(), m.to_owned()))
        };
        let sel_ids = if access.access_mode == "custom" {
            access.custom.as_ref().map(|c| (c.provider_id.clone(), c.model_id.clone()))
        } else {
            access.provider_id.as_ref().zip(access.model_id.as_ref()).map(|(p, m)| (p.clone(), m.clone()))
        };
        if let (Some((sp, sm)), Some((op, om))) = (pair, sel_ids) {
            g.model_authorities.insert(
                bot_id.into(),
                AppModelAuthority {
                    selection_provider_id: op,
                    selection_model_id: om,
                    source_provider_id: sp,
                    source_model_id: sm,
                },
            );
        }
        Ok(val)
    }
    fn update_bot_policy(
        &self,
        bot_id: &str,
        expected_revision: &str,
        _: &BotCapabilityCatalog,
        access: &AppBotAccessUpdate,
        binding: Option<&AppBotBinding>,
        model_binding: Option<(&str, &str)>,
        _: Option<&str>,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppBotAccessView, BotApplicationError> {
        assert_current()?;
        let mut g = self.st.lock().unwrap();
        g.folder_saves += 1;
        if let Some(ref msg) = g.fail_update_bot_policy_msg {
            return Err(BotApplicationError::Other(msg.clone()));
        }
        g.policy_catalog_revisions.push(access.catalog_revision.clone());
        let current = g
            .policies
            .get(bot_id)
            .cloned()
            .ok_or_else(|| BotApplicationError::CapabilityUnavailable("missing policy".into()))?;
        if current.revision != expected_revision {
            return Err("This Bot access changed on another surface. Refresh it and try again.".into());
        }
        if access.access_mode == "custom" {
            assert_eq!(binding.unwrap().version, 1);
            g.events.push("policy:validate-binding".into());
        } else {
            assert!(binding.is_none());
        }
        g.events.push(if binding.is_some() { "policy:update:bound".into() } else { "policy:update".into() });
        let mut val = g.next_bot_policy(bot_id);
        if access.access_mode == "custom" {
            val.access_mode = "custom".into();
            val.summary = "Custom".into();
            val.custom = access.custom.clone();
        }
        if let Some(b) = binding {
            g.bot_bindings.insert(bot_id.into(), b.clone());
        } else {
            g.bot_bindings.remove(bot_id);
        }
        let existing_auth = g.model_authorities.get(bot_id).cloned();
        let pair = if access.access_mode == "custom" {
            binding.map(|b| (b.source_provider_id.clone(), b.source_model_id.clone()))
        } else {
            model_binding
                .map(|(p, m)| (p.to_owned(), m.to_owned()))
                .or_else(|| existing_auth.as_ref().map(|a| (a.source_provider_id.clone(), a.source_model_id.clone())))
        };
        let sel_ids = if access.access_mode == "custom" {
            access.custom.as_ref().map(|c| (c.provider_id.clone(), c.model_id.clone()))
        } else {
            access.provider_id.as_ref().zip(access.model_id.as_ref()).map(|(p, m)| (p.clone(), m.clone())).or_else(
                || existing_auth.as_ref().map(|a| (a.selection_provider_id.clone(), a.selection_model_id.clone())),
            )
        };
        if let (Some((sp, sm)), Some((op, om))) = (pair, sel_ids) {
            g.model_authorities.insert(
                bot_id.into(),
                AppModelAuthority {
                    selection_provider_id: op,
                    selection_model_id: om,
                    source_provider_id: sp,
                    source_model_id: sm,
                },
            );
        }
        g.policies.insert(bot_id.into(), val.clone());
        if g.fail_update_bot_policy_after_publish {
            g.fail_update_bot_policy_after_publish = false;
            return Err("crash after publish".into());
        }
        Ok(val)
    }
    fn get_chat_policy(&self, chat_id: &str) -> Result<AppChatAccessView, BotApplicationError> {
        self.st
            .lock()
            .unwrap()
            .chat_policies
            .get(chat_id)
            .cloned()
            .ok_or_else(|| BotApplicationError::CapabilityUnavailable("missing chat policy".into()))
    }
    fn create_chat_policy(
        &self,
        chat_id: &str,
        bot_id: &str,
        _: &str,
        _: &BotCapabilityCatalog,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        assert_current()?;
        let mut g = self.st.lock().unwrap();
        g.events.push("chat-policy:create".into());
        let val = g.next_chat_policy(bot_id, chat_id);
        g.chat_policies.insert(chat_id.into(), val.clone());
        Ok(val)
    }
    fn update_chat_policy(
        &self,
        chat_id: &str,
        _: &str,
        _: &BotCapabilityCatalog,
        access: &AppChatAccessUpdate,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        assert_current()?;
        let mut g = self.st.lock().unwrap();
        g.events.push("chat-policy:update".into());
        let cur = g.chat_policies.get(chat_id).cloned().ok_or("missing chat policy")?;
        let next = if access.mode == "custom" {
            g.revision += 1;
            AppChatAccessView {
                mode: "custom".into(),
                custom: access.custom.clone(),
                revision: format!("revision:chat:{}", g.revision),
                ..cur
            }
        } else {
            cur
        };
        g.chat_policies.insert(chat_id.into(), next.clone());
        Ok(next)
    }
    fn copy_chat_policy(
        &self,
        _: &str,
        target_chat_id: &str,
        bot_id: &str,
    ) -> Result<AppChatAccessView, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("chat-policy:copy".into());
        let val = g.next_chat_policy(bot_id, target_chat_id);
        g.chat_policies.insert(target_chat_id.into(), val.clone());
        Ok(val)
    }
    fn delete_chat_policy(&self, chat_id: &str, _: &str) -> Result<bool, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("chat-policy:delete".into());
        Ok(g.chat_policies.remove(chat_id).is_some())
    }
    fn rollback_uncommitted_bot_policy(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("policy:rollback".into());
        g.authority_statuses.remove(bot_id);
        Ok(g.policies.remove(bot_id).is_some())
    }
    fn invalidate_bot_authority(&self, _: &str) {
        self.st.lock().unwrap().events.push("policy:fence".into());
    }
    fn invalidate_chat_authority(&self, _: &str, _: &str) {
        self.st.lock().unwrap().events.push("chat-policy:fence".into());
    }
}

impl AppCatalogPort for MockPorts {
    fn snapshot(
        &self,
        _: &str,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.catalog_targets.push(bot_id.map(str::to_owned));
        g.catalog_retained_providers.push(retained_providers.to_vec());
        if !retained_bindings.is_empty() {
            g.events.push("catalog:retained-binding".into());
        }
        Ok(g.build_catalog(true))
    }
    fn snapshot_for_runtime(
        &self,
        bot_id: Option<&str>,
        _: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.catalog_targets.push(bot_id.map(str::to_owned));
        g.catalog_retained_providers.push(retained_providers.to_vec());
        if g.catalog_refused {
            return Err("The skill key can't be read.".into());
        }
        Ok(g.build_catalog(false))
    }
    fn bind_custom(
        &self,
        _: &str,
        _: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        let hook = {
            let mut g = self.st.lock().unwrap();
            g.bind_catalog_revisions.push(catalog_revision.to_owned());
            g.events.push("catalog:bind-custom".into());
            g.on_bind_hook.clone()
        };
        if let Some(h) = hook {
            h();
        }
        let file_scopes = snapshot
            .file_scopes
            .iter()
            .filter(|(_, opt, _, _)| selection.file_scope_ids.contains(opt))
            .map(|(src, opt, kind, _)| AppBoundFileScope {
                source_id: src.clone(),
                option_id: opt.clone(),
                kind: kind.clone(),
            })
            .collect();
        let connections = snapshot
            .connections
            .iter()
            .filter(|(_, opt, _)| selection.connection_ids.contains(opt))
            .map(|(src, opt, _)| AppBoundConnection { source_id: src.clone(), option_id: opt.clone() })
            .collect();
        Ok(AppBotBinding {
            version: 1,
            source_provider_id: "provider:exact".into(),
            source_model_id: "model:exact".into(),
            file_scopes,
            connections,
            extra: None,
        })
    }
    fn reconcile(
        &self,
        _: &AppBotBinding,
        _: &str,
        bot_id: &str,
        _: &AppCatalogSnapshot,
    ) -> Result<String, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        if let Some(q) = g.reconcile_states.get_mut(bot_id)
            && let Some(next) = q.pop_front()
        {
            return Ok(next);
        }
        if g.drifted_bots.contains(bot_id) { Ok("drifted".into()) } else { Ok("ready".into()) }
    }
}

impl AppManagedWorkspacePort for MockPorts {
    fn reserve(&self, bot_id: &str) -> BotManagedWorkspaceReservation {
        BotManagedWorkspaceReservation { bot_id: bot_id.into(), workspace_id: WORKSPACE_ID.into(), created_at: 1 }
    }
    fn provision(
        &self,
        bot_id: &str,
        res: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("home:provision".into());
        let b = BotManagedWorkspaceHandle {
            bot_id: bot_id.into(),
            workspace_id: res.workspace_id.clone(),
            created_at: res.created_at,
        };
        g.homes.insert(bot_id.into(), b.clone());
        Ok(BotManagedWorkspaceResolution {
            bot_id: b.bot_id,
            workspace_id: b.workspace_id.clone(),
            created_at: b.created_at,
            home_path: format!("/private/{}", b.workspace_id),
            incarnation: BotManagedWorkspaceIncarnation { device: "1".into(), inode: "1".into() },
        })
    }
    fn reconcile_provision(
        &self,
        res: &BotManagedWorkspaceReservation,
    ) -> Result<BotManagedWorkspaceResolution, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("home:reconcile".into());
        let b = BotManagedWorkspaceHandle {
            bot_id: res.bot_id.clone(),
            workspace_id: res.workspace_id.clone(),
            created_at: res.created_at,
        };
        g.homes.insert(res.bot_id.clone(), b.clone());
        Ok(BotManagedWorkspaceResolution {
            bot_id: b.bot_id,
            workspace_id: b.workspace_id.clone(),
            created_at: b.created_at,
            home_path: format!("/private/{}", b.workspace_id),
            incarnation: BotManagedWorkspaceIncarnation { device: "1".into(), inode: "1".into() },
        })
    }
    fn resolve(&self, bot_id: &str) -> Result<BotManagedWorkspaceResolution, BotApplicationError> {
        let g = self.st.lock().unwrap();
        let b = g.homes.get(bot_id).filter(|_| !g.missing_folders.contains(bot_id)).ok_or("missing home")?;
        if b.bot_id != bot_id {
            return Err("corrupt home".into());
        }
        Ok(BotManagedWorkspaceResolution {
            bot_id: b.bot_id.clone(),
            workspace_id: b.workspace_id.clone(),
            created_at: b.created_at,
            home_path: format!("/private/{}", b.workspace_id),
            incarnation: BotManagedWorkspaceIncarnation { device: "1".into(), inode: "1".into() },
        })
    }
    fn list_bindings(&self) -> Result<Vec<BotManagedWorkspaceHandle>, BotApplicationError> {
        Ok(self.st.lock().unwrap().homes.values().cloned().collect())
    }
    fn audit(&self) -> Result<(), BotApplicationError> {
        self.st.lock().unwrap().events.push("home:audit".into());
        Ok(())
    }
    fn inspect_homes(&self) -> Result<Vec<InspectedHome>, BotApplicationError> {
        let homes = self.list_bindings()?;
        Ok(homes.into_iter().map(|home| (home.clone(), self.resolve(&home.bot_id).err())).collect())
    }
    fn rollback_provision(&self, res: &BotManagedWorkspaceReservation) -> Result<(), BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("home:rollback".into());
        g.homes.remove(&res.bot_id);
        Ok(())
    }
    fn delete_home(&self, bot_id: &str) -> Result<bool, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.events.push("home:delete".into());
        Ok(g.homes.remove(bot_id).is_some())
    }
}

impl AppLifecycleJournalPort for MockPorts {
    fn begin(&self, input: BotLifecycleBeginInput) -> Result<BotLifecycleLookup, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        let op = BotLifecycleOperation {
            operation_id: input.operation_id.clone(),
            kind: input.kind,
            bot_id: input.bot_id,
            subject: input.subject,
            stage: BotLifecycleStage::Prepared,
            started_at: 1,
            updated_at: 1,
        };
        g.pending.insert(input.operation_id, op.clone());
        g.events.push(format!("journal:begin:{:?}", op.kind));
        Ok(BotLifecycleLookup::Pending(op))
    }
    fn checkpoint(
        &self,
        operation_id: &str,
        expected: BotLifecycleStage,
        next: BotLifecycleStage,
    ) -> Result<BotLifecycleOperation, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        let op = g.pending.get_mut(operation_id).unwrap();
        assert_eq!(op.stage, expected);
        op.stage = next;
        op.updated_at += 1;
        let out = op.clone();
        g.events.push(format!("journal:{next:?}"));
        if g.fail_journal_once_after.as_ref().is_some_and(|(m, st)| m == "checkpoint" && *st == next) {
            g.fail_journal_once_after = None;
            return Err("journal checkpoint committed then disconnected".into());
        }
        Ok(out)
    }
    fn complete(&self, operation_id: &str, expected: BotLifecycleStage) -> Result<(), BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        assert_eq!(g.pending.get(operation_id).map(|o| o.stage), Some(expected));
        g.pending.remove(operation_id);
        g.events.push("journal:complete".into());
        if g.fail_journal_once_after.as_ref().is_some_and(|(m, st)| m == "complete" && *st == expected) {
            g.fail_journal_once_after = None;
            return Err("journal completion committed then disconnected".into());
        }
        Ok(())
    }
    fn rollback(&self, operation_id: &str, expected: BotLifecycleStage) -> Result<(), BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        assert_eq!(g.pending.get(operation_id).map(|o| o.stage), Some(expected));
        g.pending.remove(operation_id);
        g.events.push("journal:rollback".into());
        Ok(())
    }
    fn list_pending(&self) -> Result<Vec<BotLifecycleOperation>, BotApplicationError> {
        let g = self.st.lock().unwrap();
        if let Some(ref ev) = g.fail_pending_read_after_event
            && g.events.iter().any(|e| e == ev)
        {
            return Err("journal unavailable during live recovery".into());
        }
        Ok(g.pending.values().cloned().collect())
    }
}

impl AppMigrationSealPort for MockPorts {
    fn is_sealed(&self) -> Result<bool, BotApplicationError> {
        Ok(self.st.lock().unwrap().migration_sealed)
    }
    fn seal(&self) -> Result<(), BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.migration_sealed = true;
        g.events.push("migration:seal".into());
        Ok(())
    }
}

impl AppInventoryLeasePort for MockPorts {
    fn acquire(&self) -> AppInventoryLease {
        let mut g = self.st.lock().unwrap();
        g.inventory_lease_acquisitions += 1;
        let invalid = g.inventory_invalidation_plan.pop_front().unwrap_or(false);
        AppInventoryLease {
            assert_current: Box::new(move || {
                if invalid {
                    Err(BotApplicationError::InventoryLeaseInvalid("inventory invalidated".into()))
                } else {
                    Ok(())
                }
            }),
            release: Box::new(|| {}),
        }
    }
}

impl AppApprovedFoldersPort for MockPorts {
    fn list(&self) -> Result<Vec<ApprovedFolderRoot>, BotApplicationError> {
        let g = self.st.lock().unwrap();
        if let Some(ref msg) = g.fail_approved_list_msg {
            return Err(BotApplicationError::Other(msg.clone()));
        }
        Ok(g.approved_roots.clone())
    }
    fn add(
        &self,
        folder_path: &str,
        operation_id: &str,
        root_id: &str,
        expected_identity: &FolderIdentity,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<ApprovedFolderRoot, BotApplicationError> {
        assert_current()?;
        let hook = {
            let mut g = self.st.lock().unwrap();
            g.folder_adds += 1;
            let root = ApprovedFolderRoot {
                id: root_id.into(),
                folder_path: folder_path.into(),
                label: PathBuf::from(folder_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Folder".into()),
                device: expected_identity.device.clone(),
                inode: expected_identity.inode.clone(),
                created_at: 1_700_000_000_000,
                bots_only: true,
                operation_id: Some(operation_id.into()),
            };
            g.approved_roots.push(root.clone());
            let fail = g.fail_add_after_create_msg.clone();
            let h = g.on_add_hook.clone();
            if let Some(msg) = fail {
                return Err(BotApplicationError::Other(msg));
            }
            (root, h)
        };
        if let Some(h) = hook.1 {
            let mut g = self.st.lock().unwrap();
            h(&hook.0, &mut g)?;
        }
        Ok(hook.0)
    }
    fn remove_owned(&self, root_id: &str, operation_id: &str) -> Result<bool, BotApplicationError> {
        let mut g = self.st.lock().unwrap();
        g.folder_removes += 1;
        if let Some(ref msg) = g.fail_remove_owned_msg {
            return Err(BotApplicationError::Other(msg.clone()));
        }
        let before = g.approved_roots.len();
        g.approved_roots
            .retain(|r| !(r.id == root_id && r.bots_only && r.operation_id.as_deref() == Some(operation_id)));
        Ok(g.approved_roots.len() != before)
    }
    fn home_directory(&self) -> PathBuf {
        self.home_dir.clone()
    }
    fn private_roots(&self) -> Vec<PathBuf> {
        vec![self.private_root.clone()]
    }
    fn journal(&self) -> Arc<dyn BotFolderGrantJournal> {
        self.journal.lock().unwrap().clone()
    }
}

fn captured_root(root: &ApprovedFolderRoot) -> ApprovedRoot {
    ApprovedRoot {
        id: root.id.clone(),
        folder_path: root.folder_path.clone(),
        device: Some(root.device.clone()),
        inode: Some(root.inode.clone()),
    }
}

struct AppFixture {
    _tmp: TempDir,
    directory: PathBuf,
    folder_path: PathBuf,
    private_root: PathBuf,
    ports: Arc<MockPorts>,
    st: Arc<Mutex<FixtureState>>,
    service: BotApplicationService,
}

impl AppFixture {
    fn new(bots: Vec<BotDefinition>, with_folders: bool, with_leases: bool) -> Self {
        let tmp = TempDir::new().unwrap();
        let directory = fs::canonicalize(tmp.path()).unwrap();
        let folder_path = directory.join("Taxes");
        let private_root = directory.join("private");
        fs::create_dir_all(&folder_path).unwrap();
        fs::create_dir_all(&private_root).unwrap();

        let mut st = FixtureState::new();
        for b in bots {
            st.authority_statuses.insert(b.id.clone(), "active".into());
            st.bots.push(b);
        }
        let st = Arc::new(Mutex::new(st));
        let journal: Arc<dyn BotFolderGrantJournal> = Arc::new(FileBotFolderGrantJournal::new(private_root.clone()));
        let ports = Arc::new(MockPorts {
            st: st.clone(),
            home_dir: directory.clone(),
            private_root: private_root.clone(),
            journal: Arc::new(Mutex::new(journal)),
        });
        let service = Self::build_service(&ports, with_folders, with_leases, None, None, None, None, None, None);
        Self { _tmp: tmp, directory, folder_path, private_root, ports, st, service }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_service(
        ports: &Arc<MockPorts>,
        with_folders: bool,
        with_leases: bool,
        thinking: Option<Arc<dyn Fn(&str, &str) -> Result<Vec<String>, String> + Send + Sync>>,
        delete_photo: Option<Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>>,
        forget_rules: Option<Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>>,
        delete_browser: Option<Arc<dyn Fn(&str) -> Result<(), BotApplicationError> + Send + Sync>>,
        legacy_wipe: Option<Arc<dyn AppLegacyTranscriptWipePort>>,
        capture_analytics: Option<Arc<dyn Fn() -> Arc<dyn Fn(AppBotCreatedEvent) + Send + Sync> + Send + Sync>>,
    ) -> BotApplicationService {
        let st_c = ports.st.clone();
        let st_o = ports.st.clone();
        BotApplicationService::new(BotApplicationDeps {
            bot_store: ports.clone(),
            chat_store: ports.clone(),
            capability_store: ports.clone(),
            catalog: ports.clone(),
            managed_workspace: ports.clone(),
            lifecycle_journal: ports.clone(),
            migration_seal: ports.clone(),
            mutation_gate: BotMutationGate::new(),
            inventory_leases: with_leases.then(|| ports.clone() as Arc<dyn AppInventoryLeasePort>),
            approved_folders: with_folders.then(|| ports.clone() as Arc<dyn AppApprovedFoldersPort>),
            model_thinking_levels: thinking,
            delete_chat_with_effects: None,
            delete_bot_photo: delete_photo,
            forget_bot_approval_rules: forget_rules,
            delete_bot_browser_profile: delete_browser,
            legacy_transcript_wipe: legacy_wipe,
            known_preset_ids: ["chief-of-staff".into()].into_iter().collect(),
            capture_analytics_reporter: capture_analytics,
            mint_bot_id: Some(Arc::new(|| "bot:new".into())),
            mint_chat_id: Some(Arc::new(move || {
                let mut g = st_c.lock().unwrap();
                g.chat_seq += 1;
                format!("chat:{}", g.chat_seq)
            })),
            mint_operation_id: Some(Arc::new(move || {
                let mut g = st_o.lock().unwrap();
                g.op_seq += 1;
                format!("operation:{}", g.op_seq)
            })),
        })
    }

    fn folder_setup(extra_bots: Vec<BotDefinition>) -> (Self, BotFolderGrantInput) {
        let mut bots = vec![make_bot("bot:folder")];
        bots.extend(extra_bots);
        let app = Self::new(bots, true, false);
        app.service.initialize().unwrap();
        let rev = app.st.lock().unwrap().policies.get("bot:folder").unwrap().revision.clone();
        let mut custom = make_custom_sel();
        custom.connection_ids = vec!["keep:connection".into()];
        custom.skill_ids = vec!["keep:skill".into()];
        let policy = app
            .service
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: "device:a".into(),
                bot_id: "bot:folder".into(),
                expected_revision: rev,
                refuse_drifted_grants: None,
                no_wider_than_full: false,
                access: AppBotAccessUpdate {
                    access_mode: "custom".into(),
                    catalog_revision: CATALOG_REVISION.into(),
                    confirmed_foreground: None,
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: Some(custom),
                    vision_model: None,
                },
            })
            .unwrap();
        app.st.lock().unwrap().folder_saves = 0;
        let meta = fs::metadata(&app.folder_path).unwrap();
        let input = BotFolderGrantInput {
            audience_id: "device:a".into(),
            bot_id: "bot:folder".into(),
            folder_path: app.folder_path.to_string_lossy().into_owned(),
            root_id: None,
            expected_revision: policy.revision,
            expected_inventory_revision: None,
            expected_identity: FolderIdentity { device: meta.dev().to_string(), inode: meta.ino().to_string() },
            operation_id: "folder-attempt-1".into(),
            approval_tally: None,
        };
        (app, input)
    }

    fn add_local_root(&self, folder: &PathBuf) -> ApprovedFolderRoot {
        let meta = fs::metadata(folder).unwrap();
        let id = format!("local-root-{}", self.st.lock().unwrap().approved_roots.len() + 1);
        let root = ApprovedFolderRoot {
            id,
            folder_path: folder.to_string_lossy().into_owned(),
            label: folder.file_name().unwrap().to_string_lossy().into_owned(),
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
            created_at: 1_700_000_000_000,
            bots_only: false,
            operation_id: None,
        };
        self.st.lock().unwrap().approved_roots.push(root.clone());
        root
    }

    fn seed_chat(&self, id: &str, bot_id: &str, updated_at: i64, msg_count: usize) -> AppChat {
        let chat = AppChat {
            id: id.into(),
            title: id.into(),
            workspace_id: Some(WORKSPACE_ID.into()),
            bot_id: Some(bot_id.into()),
            provider_id: None,
            model: None,
            created_at: 1,
            updated_at,
            messages: (0..msg_count)
                .map(|i| AppChatMessage {
                    id: format!("{id}:m{i}"),
                    role: if i % 2 == 0 { "user".into() } else { "assistant".into() },
                    content: format!("message {i}"),
                    created_at: (i + 1) as i64,
                })
                .collect(),
        };
        let mut g = self.st.lock().unwrap();
        g.chats.insert(id.into(), chat.clone());
        let bp_rev =
            g.policies.get(bot_id).map(|p| p.revision.clone()).unwrap_or_else(|| "revision:policy:missing".into());
        g.chat_policies.insert(
            id.into(),
            AppChatAccessView {
                bot_id: bot_id.into(),
                chat_id: id.into(),
                mode: "inherit".into(),
                revision: format!("revision:chat:{id}"),
                bot_policy_revision: bp_rev,
                summary: "Full".into(),
                custom: None,
            },
        );
        chat
    }
}

/// ts: grantBotFolder adds exactly one Bot-only root, preserves selection and returns its publication receipt
#[test]
fn grant_bot_folder_adds_exactly_one_bot_only_root_preserves_selection_and_returns_its_publication_receipt() {
    let (app, input) = AppFixture::folder_setup(vec![]);
    assert_eq!(app.service.grant_bot_folder(input.clone(), None).unwrap(), "added");
    let roots = app.st.lock().unwrap().approved_roots.clone();
    assert_eq!(roots.len(), 1);
    assert!(roots[0].bots_only);
    let policy = app.st.lock().unwrap().policies.get("bot:folder").unwrap().clone();
    assert_eq!(
        policy.custom.as_ref().unwrap().file_scope_ids,
        vec!["scope:home".to_owned(), format!("scope:{}", roots[0].id)]
    );
    assert_eq!(policy.custom.as_ref().unwrap().connection_ids, vec!["keep:connection"]);
    assert_eq!(policy.custom.as_ref().unwrap().skill_ids, vec!["keep:skill"]);
    assert_eq!(
        app.service.bot_folder_grant_policy_revision("bot:folder", &input.operation_id).unwrap(),
        policy.revision
    );
    assert_eq!(app.service.grant_bot_folder(input.clone(), None).unwrap(), "already_allowed");
    {
        let g = app.st.lock().unwrap();
        assert_eq!((g.folder_adds, g.folder_removes, g.folder_saves), (1, 0, 1));
    }
    let mut different = input;
    different.folder_path = app.directory.to_string_lossy().into_owned();
    assert!(app.service.grant_bot_folder(different, None).unwrap_err().to_string().contains("another request"));
}

/// ts: a malformed on-disk folder journal fences only grants and preserves its repair evidence
#[test]
fn a_malformed_on_disk_folder_journal_fences_only_grants_and_preserves_its_repair_evidence() {
    for malformed in ["{not-json", "null", r#"{"unexpected":"object"}"#] {
        let (app, mut input) = AppFixture::folder_setup(vec![]);
        let file = app.private_root.join("bot-folder-grants.json");
        fs::write(&file, malformed).unwrap();
        let svc = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
        assert_eq!(svc.list().unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>(), vec!["bot:folder"]);
        assert!(svc.get_canonical_chat("bot:folder").unwrap().is_none());
        let chat = svc
            .create_chat(&CreateBotChatInput {
                audience_id: "device:a".into(),
                bot_id: "bot:folder".into(),
                provider_id: None,
                model: None,
                chat_id: None,
                assert_current: None,
            })
            .unwrap();
        assert_eq!(svc.get_canonical_chat("bot:folder").unwrap().unwrap().id, chat.id);
        let policy = app.st.lock().unwrap().policies.get("bot:folder").unwrap().clone();
        let updated = svc
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: "device:a".into(),
                bot_id: "bot:folder".into(),
                expected_revision: policy.revision.clone(),
                refuse_drifted_grants: None,
                no_wider_than_full: false,
                access: AppBotAccessUpdate {
                    access_mode: "custom".into(),
                    catalog_revision: CATALOG_REVISION.into(),
                    confirmed_foreground: None,
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: policy.custom,
                    vision_model: None,
                },
            })
            .unwrap();
        input.expected_revision = updated.revision;
        let err = svc.grant_bot_folder(input.clone(), None).unwrap_err().to_string();
        assert!(err.contains("journal") && err.contains("repair") && err.contains("preserved"), "{err}");
        assert!(
            svc.bot_folder_grant_committed("bot:folder", &input.operation_id)
                .unwrap_err()
                .to_string()
                .contains("journal needs repair")
        );
        assert_eq!(app.st.lock().unwrap().folder_adds, 0);
        assert_eq!(fs::read_to_string(&file).unwrap(), malformed);
    }
}

/// ts: committed folder receipts acknowledge only the original Bot and desktop operation after access removal
#[test]
fn committed_folder_receipts_acknowledge_only_the_original_bot_and_desktop_operation_after_access_removal() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    input.audience_id = "desktop:local".into();
    assert!(!app.service.bot_folder_grant_committed("bot:folder", &input.operation_id).unwrap());
    app.service.grant_bot_folder(input.clone(), None).unwrap();
    assert!(app.service.bot_folder_grant_committed("bot:folder", &input.operation_id).unwrap());
    assert!(!app.service.bot_folder_grant_committed("bot:other", &input.operation_id).unwrap());
    assert!(!app.service.bot_folder_grant_committed("bot:folder", "different-operation").unwrap());

    let policy = app.st.lock().unwrap().policies.get("bot:folder").unwrap().clone();
    let mut custom = policy.custom.unwrap();
    custom.file_scope_ids = vec!["scope:home".into()];
    app.service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "desktop:local".into(),
            bot_id: "bot:folder".into(),
            expected_revision: policy.revision,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(custom),
                vision_model: None,
            },
        })
        .unwrap();
    assert!(app.service.bot_folder_grant_committed("bot:folder", &input.operation_id).unwrap());
    let err = app.service.grant_bot_folder(input.clone(), None).unwrap_err();
    assert!(matches!(err, BotApplicationError::FolderGrantReplayStale(_)));

    let mut rec = app.ports.journal().list().unwrap()[0].clone();
    rec.input.audience_id = "device:phone".into();
    assert!(app.ports.journal().put(rec).unwrap_err().contains("identity changed"));

    let (phone, mut p_in) = AppFixture::folder_setup(vec![]);
    p_in.audience_id = "device:phone".into();
    phone.service.grant_bot_folder(p_in.clone(), None).unwrap();
    assert!(!phone.service.bot_folder_grant_committed("bot:folder", &p_in.operation_id).unwrap());
}

struct NoopIssueFunnel;
impl BotIssueDeliveryFunnel for NoopIssueFunnel {
    fn deliver(&self, _: BotIssueDeliveryInput) -> Result<String, String> {
        Ok("sent".into())
    }
}

/// ts: a committed issue replay settles without restoring authority after ${drift}
#[test]
fn a_committed_issue_replay_settles_without_restoring_authority_after_drift() {
    for drift in ["grant removed", "directory replaced"] {
        let (app, input) = AppFixture::folder_setup(vec![]);
        let interrupt = Arc::new(AtomicBool::new(true));
        let statuses = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let make_issues = |svc: BotApplicationService| {
            let st_c = statuses.clone();
            let int_c = interrupt.clone();
            let priv_c = app.private_root.clone();
            BotIssueService::new(BotIssueServiceDeps {
                store: BotIssueStore::new(Arc::new(move || priv_c.clone())),
                append_entry: Arc::new(move |_, kind, data| {
                    st_c.lock().unwrap().push((kind.to_owned(), data));
                    Ok(())
                }),
                funnel: Arc::new(NoopIssueFunnel),
                now: Arc::new(|| 1_700_000_000_000),
                on_error: None,
                actions: BotIssueServiceActions {
                    resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
                    stop_run: Arc::new(|_| Ok(())),
                    snooze_stall: Arc::new(|_| {}),
                    open_settings: Arc::new(|_, _| {}),
                    allow_folder: Some(Arc::new(move |bot_id, req: BotIssueAllowFolderRequest, op_id| {
                        let auth = req.authorization;
                        let id = auth.identity.unwrap();
                        let res = svc
                            .grant_bot_folder(
                                BotFolderGrantInput {
                                    audience_id: "desktop:local".into(),
                                    bot_id: bot_id.to_owned(),
                                    folder_path: auth.root,
                                    root_id: None,
                                    expected_revision: auth.policy_revision,
                                    expected_inventory_revision: None,
                                    expected_identity: FolderIdentity { device: id.device, inode: id.inode },
                                    operation_id: op_id.to_owned(),
                                    approval_tally: None,
                                },
                                None,
                            )
                            .map_err(|e| match e {
                                BotApplicationError::AccessRequestStale(m) => BotIssueAllowFolderError::Stale(
                                    aiden_bots::issues::service::BotAccessRequestStaleError(m),
                                ),
                                BotApplicationError::FolderGrantReplayStale(m) => {
                                    BotIssueAllowFolderError::ReplayStale(
                                        aiden_bots::issues::service::BotFolderGrantReplayStaleError(m),
                                    )
                                }
                                other => BotIssueAllowFolderError::Other(other.to_string()),
                            })?;
                        if int_c.swap(false, Ordering::SeqCst) {
                            return Err(BotIssueAllowFolderError::Other(
                                "interrupted after publication before issue settlement".into(),
                            ));
                        }
                        Ok(res.to_owned())
                    })),
                },
            })
        };
        let first = make_issues(app.service.clone());
        let issue = first
            .raise(&BotIssueRaise {
                bot_id: "bot:folder".into(),
                kind: BotIssueKind::AccessNeeded,
                dedupe_key: "access:Taxes".into(),
                title: "Needs Taxes".into(),
                body: "Prepare a return".into(),
                routine_id: None,
                actions: vec![BotIssueAction::DismissAccess, BotIssueAction::AllowFolder],
                quiet: false,
                access: Some(BotIssueAccess {
                    label: "Taxes".into(),
                    folder_path: Some(input.folder_path.clone()),
                    root_id: None,
                    authorization: BotAccessAuthorization {
                        policy_revision: input.expected_revision.clone(),
                        request_ids: vec!["routine:r1:1".into()],
                        target: "folder".into(),
                        root: input.folder_path.clone(),
                        root_id: None,
                        identity: Some(BotAccessIdentity {
                            device: input.expected_identity.device.clone(),
                            inode: input.expected_identity.inode.clone(),
                        }),
                        inventory_revision: None,
                        choices: vec!["not_now".into(), "always".into(), "once".into()],
                    },
                }),
            })
            .unwrap();
        assert!(
            first
                .act("bot:folder", &issue.id, &BotIssueAction::AllowFolder)
                .unwrap_err()
                .to_string()
                .contains("interrupted after publication")
        );
        assert_eq!(app.ports.journal().list().unwrap()[0].state, "committed");

        if drift == "grant removed" {
            let p = app.st.lock().unwrap().policies.get("bot:folder").unwrap().clone();
            let mut c = p.custom.unwrap();
            c.file_scope_ids = vec!["scope:home".into()];
            app.service
                .update_bot_access(&UpdateBotAccessInput {
                    audience_id: "desktop:local".into(),
                    bot_id: "bot:folder".into(),
                    expected_revision: p.revision,
                    refuse_drifted_grants: None,
                    no_wider_than_full: false,
                    access: AppBotAccessUpdate {
                        access_mode: "custom".into(),
                        catalog_revision: CATALOG_REVISION.into(),
                        confirmed_foreground: None,
                        web_search_enabled: None,
                        provider_id: None,
                        model_id: None,
                        custom: Some(c),
                        vision_model: None,
                    },
                })
                .unwrap();
        } else {
            fs::rename(&app.folder_path, format!("{}-original", app.folder_path.display())).unwrap();
            fs::create_dir_all(&app.folder_path).unwrap();
        }
        let policy_before = app.st.lock().unwrap().policies.get("bot:folder").cloned();
        let svc2 = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
        let reopened = make_issues(svc2.clone());
        assert_eq!(
            reopened.act("bot:folder", &issue.id, &BotIssueAction::AllowFolder).unwrap(),
            BotIssueActResult::NotOpen
        );
        assert!(reopened.list("bot:folder", true).unwrap().is_empty());
        assert_eq!(reopened.list("bot:folder", false).unwrap()[0].resolution, Some(BotIssueResolution::Superseded));
        assert_eq!(app.st.lock().unwrap().policies.get("bot:folder").cloned(), policy_before);
        assert_eq!(app.st.lock().unwrap().folder_adds, 1);
        assert!(svc2.bot_folder_grant_committed("bot:folder", &issue.id).unwrap());
    }
}

/// ts: committed issue replay preserves the open issue and publication on folder-validation I/O
#[test]
fn committed_issue_replay_preserves_the_open_issue_and_publication_on_folder_validation_io() {
    let (app, input) = AppFixture::folder_setup(vec![]);
    let interrupt = Arc::new(AtomicBool::new(true));
    let svc_c = app.service.clone();
    let priv_c = app.private_root.clone();
    let issues = BotIssueService::new(BotIssueServiceDeps {
        store: BotIssueStore::new(Arc::new(move || priv_c.clone())),
        append_entry: Arc::new(|_, _, _| Ok(())),
        funnel: Arc::new(NoopIssueFunnel),
        now: Arc::new(|| 1_700_000_000_000),
        on_error: None,
        actions: BotIssueServiceActions {
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
            allow_folder: Some(Arc::new(move |bot_id, req, op_id| {
                let id = req.authorization.identity.unwrap();
                let res = svc_c
                    .grant_bot_folder(
                        BotFolderGrantInput {
                            audience_id: "device:a".into(),
                            bot_id: bot_id.to_owned(),
                            folder_path: req.authorization.root,
                            root_id: None,
                            expected_revision: req.authorization.policy_revision,
                            expected_inventory_revision: None,
                            expected_identity: FolderIdentity { device: id.device, inode: id.inode },
                            operation_id: op_id.to_owned(),
                            approval_tally: None,
                        },
                        None,
                    )
                    .map_err(|e| BotIssueAllowFolderError::Other(e.to_string()))?;
                if interrupt.swap(false, Ordering::SeqCst) {
                    return Err(BotIssueAllowFolderError::Other("interrupted after publication".into()));
                }
                Ok(res.to_owned())
            })),
        },
    });
    let issue = issues
        .raise(&BotIssueRaise {
            bot_id: "bot:folder".into(),
            kind: BotIssueKind::AccessNeeded,
            dedupe_key: "access:Taxes".into(),
            title: "Needs Taxes".into(),
            body: "Prepare a return".into(),
            routine_id: None,
            actions: vec![BotIssueAction::DismissAccess, BotIssueAction::AllowFolder],
            quiet: false,
            access: Some(BotIssueAccess {
                label: "Taxes".into(),
                folder_path: Some(input.folder_path.clone()),
                root_id: None,
                authorization: BotAccessAuthorization {
                    policy_revision: input.expected_revision,
                    request_ids: vec!["routine:r1:1".into()],
                    target: "folder".into(),
                    root: input.folder_path,
                    root_id: None,
                    identity: Some(BotAccessIdentity {
                        device: input.expected_identity.device,
                        inode: input.expected_identity.inode,
                    }),
                    inventory_revision: None,
                    choices: vec!["not_now".into(), "always".into(), "once".into()],
                },
            }),
        })
        .unwrap();
    assert!(issues.act("bot:folder", &issue.id, &BotIssueAction::AllowFolder).is_err());
    app.st.lock().unwrap().fail_approved_list_msg = Some("approved folder inventory I/O".into());
    assert!(
        issues
            .act("bot:folder", &issue.id, &BotIssueAction::AllowFolder)
            .unwrap_err()
            .to_string()
            .contains("approved folder inventory I/O")
    );
    assert_eq!(issues.list("bot:folder", true).unwrap().len(), 1);
    app.st.lock().unwrap().fail_approved_list_msg = None;
    assert_eq!(issues.act("bot:folder", &issue.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::Done);
    assert!(issues.list("bot:folder", true).unwrap().is_empty());
    let g = app.st.lock().unwrap();
    assert_eq!((g.folder_adds, g.folder_removes, g.folder_saves), (1, 0, 1));
}

/// ts: an unavailable folder journal read leaves ordinary Bot operations available without inferring a committed receipt
#[test]
fn an_unavailable_folder_journal_read_leaves_ordinary_bot_operations_available_without_inferring_a_committed_receipt() {
    struct BrokenJournal(Arc<AtomicUsize>);
    impl BotFolderGrantJournal for BrokenJournal {
        fn list(&self) -> Result<Vec<BotFolderGrantRecord>, String> {
            Err(BOT_FOLDER_GRANT_JOURNAL_READ_ERROR.into())
        }
        fn put(&self, _: BotFolderGrantRecord) -> Result<(), String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    let (app, input) = AppFixture::folder_setup(vec![]);
    let writes = Arc::new(AtomicUsize::new(0));
    *app.ports.journal.lock().unwrap() = Arc::new(BrokenJournal(writes.clone()));
    let svc = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
    assert_eq!(svc.list().unwrap()[0].id, "bot:folder");
    let chat = svc
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: "bot:folder".into(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    assert_eq!(svc.get_canonical_chat("bot:folder").unwrap().unwrap().id, chat.id);
    assert!(svc.grant_bot_folder(input.clone(), None).unwrap_err().to_string().contains("journal could not be read"));
    assert!(
        svc.bot_folder_grant_committed("bot:folder", &input.operation_id)
            .unwrap_err()
            .to_string()
            .contains("journal could not be read")
    );
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    assert_eq!(app.st.lock().unwrap().folder_adds, 0);
}

/// ts: a failure after folder recovery starts mutating keeps the existing global lifecycle fence
#[test]
fn a_failure_after_folder_recovery_starts_mutating_keeps_the_existing_global_lifecycle_fence() {
    let (app, input) = AppFixture::folder_setup(vec![]);
    app.st.lock().unwrap().fail_update_bot_policy_msg = Some("save failed".into());
    app.st.lock().unwrap().fail_remove_owned_msg = Some("compensation unavailable".into());
    assert!(app.service.grant_bot_folder(input, None).unwrap_err().to_string().contains("compensation unavailable"));
    assert_eq!(app.ports.journal().list().unwrap()[0].state, "pending");

    app.st.lock().unwrap().fail_remove_owned_msg = None;
    struct FailPutJournal(Arc<dyn BotFolderGrantJournal>);
    impl BotFolderGrantJournal for FailPutJournal {
        fn list(&self) -> Result<Vec<BotFolderGrantRecord>, String> {
            self.0.list()
        }
        fn put(&self, _: BotFolderGrantRecord) -> Result<(), String> {
            Err("recovery receipt write unavailable".into())
        }
    }
    let orig_j = app.ports.journal();
    *app.ports.journal.lock().unwrap() = Arc::new(FailPutJournal(orig_j.clone()));
    let svc = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
    assert!(svc.list().unwrap_err().to_string().contains("recovery receipt write unavailable"));
    assert!(
        svc.get_canonical_chat("bot:folder").unwrap_err().to_string().contains("recovery receipt write unavailable")
    );
    assert!(app.st.lock().unwrap().approved_roots.is_empty());
    assert_eq!(orig_j.list().unwrap()[0].state, "pending");
}

/// ts: unrelated root changes leave a captured folder grant valid and phone parents never widen its Bot binding
#[test]
fn unrelated_root_changes_leave_a_captured_folder_grant_valid_and_phone_parents_never_widen_its_bot_binding() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    // Exactly what the Bot's access request captured: the request and the grant share one resolver.
    let (home, private) = (app.directory.clone(), app.private_root.clone());
    let roots: Vec<ApprovedRoot> = app.st.lock().unwrap().approved_roots.iter().map(captured_root).collect();
    let target =
        BotAccessTargetDeps::new(move || home.clone(), move || vec![private.clone()], move || Ok(roots.clone()));
    let BotAccessResolution::Folder { inventory_revision, .. } =
        resolve_bot_access_target(&input.folder_path, &target).unwrap()
    else {
        panic!("the folder resolves")
    };
    let unrelated = app.directory.join("Music");
    fs::create_dir_all(&unrelated).unwrap();
    let unrelated_root = app.add_local_root(&unrelated);
    input.expected_inventory_revision = inventory_revision;
    assert_eq!(app.service.grant_bot_folder(input, None).unwrap(), "added");
    let hidden = app
        .st
        .lock()
        .unwrap()
        .approved_roots
        .iter()
        .find(|r| r.folder_path == app.folder_path.to_string_lossy())
        .unwrap()
        .clone();
    let before = app.st.lock().unwrap().bot_bindings.get("bot:folder").cloned();
    app.st.lock().unwrap().approved_roots.retain(|r| r.id != unrelated_root.id);
    app.add_local_root(&app.directory);
    assert_eq!(app.st.lock().unwrap().bot_bindings.get("bot:folder").cloned(), before);
    assert_eq!(
        app.st.lock().unwrap().policies.get("bot:folder").unwrap().custom.as_ref().unwrap().file_scope_ids,
        vec!["scope:home".to_owned(), format!("scope:{}", hidden.id)]
    );
}

/// ts: grantBotFolder reuses an exact root and never compensates a reused root on save failure
#[test]
fn grant_bot_folder_reuses_an_exact_root_and_never_compensates_a_reused_root_on_save_failure() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    let root = app.add_local_root(&app.folder_path);
    app.st.lock().unwrap().fail_update_bot_policy_msg = Some("save failed".into());
    input.root_id = Some(root.id.clone());
    assert!(app.service.grant_bot_folder(input, None).unwrap_err().to_string().contains("save failed"));
    let g = app.st.lock().unwrap();
    assert_eq!((g.folder_adds, g.folder_removes), (0, 0));
    assert_eq!(g.approved_roots[0].id, root.id);
}

/// ts: drift, stale policy, Files off, private links, directory replacement and overlap write nothing
#[test]
fn drift_stale_policy_files_off_private_links_directory_replacement_and_overlap_write_nothing() {
    for scenario in ["drift", "stale", "off", "full", "private", "inode", "covered", "overlap"] {
        let (app, input) = AppFixture::folder_setup(vec![]);
        match scenario {
            "drift" => {
                app.st.lock().unwrap().drifted_bots.insert("bot:folder".into());
            }
            "stale" => {
                app.st.lock().unwrap().policies.get_mut("bot:folder").unwrap().revision = "different".into();
            }
            "off" => {
                app.st
                    .lock()
                    .unwrap()
                    .policies
                    .get_mut("bot:folder")
                    .unwrap()
                    .custom
                    .as_mut()
                    .unwrap()
                    .file_scope_ids
                    .clear();
            }
            "full" => {
                let mut g = app.st.lock().unwrap();
                let p = g.policies.get_mut("bot:folder").unwrap();
                p.access_mode = "full".into();
                p.custom = None;
            }
            "private" => {
                fs::rename(&app.folder_path, format!("{}old", app.folder_path.display())).unwrap();
                symlink(&app.private_root, &app.folder_path).unwrap();
            }
            "inode" => {
                fs::rename(&app.folder_path, format!("{}old", app.folder_path.display())).unwrap();
                fs::create_dir_all(&app.folder_path).unwrap();
            }
            "covered" => {
                app.add_local_root(&app.directory);
            }
            "overlap" => {
                let sub = app.folder_path.join("sub");
                fs::create_dir_all(&sub).unwrap();
                app.add_local_root(&sub);
            }
            _ => unreachable!(),
        }
        let err = app.service.grant_bot_folder(input, None).unwrap_err().to_string();
        if scenario == "drift" {
            assert!(err.contains(BOT_FOLDER_GRANT_DRIFT_MESSAGE), "{scenario}: {err}");
        } else {
            assert!(err.contains("changed"), "{scenario}: {err}");
        }
        let g = app.st.lock().unwrap();
        assert_eq!((g.folder_adds, g.folder_saves), (0, 0), "{scenario}");
    }
}

/// ts: a failed save compensates its new root; a crash before publication recovers the preallocated root exactly once
#[test]
fn a_failed_save_compensates_its_new_root_a_crash_before_publication_recovers_the_preallocated_root_exactly_once() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    app.st.lock().unwrap().fail_update_bot_policy_msg = Some("save failed".into());
    assert!(app.service.grant_bot_folder(input.clone(), None).unwrap_err().to_string().contains("save failed"));
    assert!(app.st.lock().unwrap().approved_roots.is_empty());
    assert_eq!(app.ports.journal().list().unwrap()[0].state, "rolled_back");

    app.st.lock().unwrap().fail_update_bot_policy_msg = None;
    app.st.lock().unwrap().fail_add_after_create_msg = Some("crash after root creation".into());
    app.st.lock().unwrap().fail_remove_owned_msg = Some("process stopped before compensation".into());
    input.operation_id = "crash-attempt".into();
    assert!(app.service.grant_bot_folder(input, None).unwrap_err().to_string().contains("process stopped"));
    assert_eq!(app.st.lock().unwrap().approved_roots.len(), 1);
    let owner = app.st.lock().unwrap().bots[0].clone();
    assert!(
        app.service
            .update_bot(&BotUpdateInput {
                id: owner.id,
                expected_revision: owner.revision,
                name: "Should not save".into(),
                description: owner.description,
                instructions: owner.instructions,
                avatar: owner.avatar,
                chat_activity: None,
                interruptions: None,
                self_wake_ups: None,
                accepts_bot_messages: None,
                messages_other_bots: None,
                thinking_level: None,
            })
            .unwrap_err()
            .to_string()
            .contains("paused until Aiden restarts")
    );
    app.st.lock().unwrap().fail_add_after_create_msg = None;
    app.st.lock().unwrap().fail_remove_owned_msg = None;
    let restarted = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
    restarted.initialize().unwrap();
    assert!(app.st.lock().unwrap().approved_roots.is_empty());
    assert_eq!(
        app.ports
            .journal()
            .list()
            .unwrap()
            .into_iter()
            .find(|r| r.input.operation_id == "crash-attempt")
            .unwrap()
            .state,
        "rolled_back"
    );
}

/// ts: a crash after policy publication retains the committed root and never issues another policy save
#[test]
fn a_crash_after_policy_publication_retains_the_committed_root_and_never_issues_another_policy_save() {
    let (app, input) = AppFixture::folder_setup(vec![]);
    app.st.lock().unwrap().fail_update_bot_policy_after_publish = true;
    assert_eq!(app.service.grant_bot_folder(input.clone(), None).unwrap(), "added");
    assert_eq!(app.ports.journal().list().unwrap()[0].state, "committed");
    assert_eq!(app.st.lock().unwrap().approved_roots.len(), 1);
    assert_eq!(app.service.grant_bot_folder(input, None).unwrap(), "already_allowed");
    let g = app.st.lock().unwrap();
    assert_eq!((g.folder_saves, g.folder_removes), (1, 0));
    let mode = fs::metadata(app.private_root.join("bot-folder-grants.json")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

/// ts: D folder receipts retain original desktop tally context after removal and never restore authority
#[test]
fn d_folder_receipts_retain_original_desktop_tally_context_after_removal_and_never_restore_authority() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    input.audience_id = "desktop:local".into();
    input.approval_tally = Some(approval_tally());
    app.service.grant_bot_folder(input.clone(), None).unwrap();
    let expected = vec![BotFolderApprovalReceipt {
        bot_id: "bot:folder".into(),
        decision_id: input.operation_id.clone(),
        path: input.folder_path.clone(),
        authorization_fingerprint: approval_tally().authorization_fingerprint,
        offered: true,
        decided_at: approval_tally().decided_at,
        answer: "always".into(),
        source: "person".into(),
    }];
    assert_eq!(app.service.bot_folder_approval_receipts(None, None).unwrap(), expected);
    assert!(app.service.bot_folder_approval_receipts(Some("bot:other"), None).unwrap().is_empty());
    assert!(app.service.bot_folder_approval_receipts(None, Some("different")).unwrap().is_empty());
    let root_id = app.st.lock().unwrap().approved_roots[0].id.clone();
    assert!(app.service.revoke_bot_folder("desktop:local", "bot:folder", &root_id).unwrap());
    let before = {
        let g = app.st.lock().unwrap();
        (g.folder_adds, g.folder_removes, g.folder_saves)
    };
    let fresh = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
    assert_eq!(fresh.bot_folder_approval_receipts(Some("bot:folder"), Some(&input.operation_id)).unwrap(), expected);
    let after = {
        let g = app.st.lock().unwrap();
        (g.folder_adds, g.folder_removes, g.folder_saves)
    };
    assert_eq!(after, before);
}

/// ts: D folder history excludes legacy, phone, rolled-back and deleted Bot publications
#[test]
fn d_folder_history_excludes_legacy_phone_rolled_back_and_deleted_bot_publications() {
    for mode in ["legacy", "phone", "rollback", "deleted", "deleting"] {
        let (app, mut input) = AppFixture::folder_setup(vec![]);
        input.audience_id = if mode == "phone" { "device:phone".into() } else { "desktop:local".into() };
        if mode != "legacy" {
            input.approval_tally = Some(approval_tally());
        }
        if mode == "rollback" {
            app.st.lock().unwrap().fail_update_bot_policy_msg = Some("save failed".into());
            assert!(app.service.grant_bot_folder(input, None).is_err());
        } else {
            app.service.grant_bot_folder(input, None).unwrap();
        }
        if mode == "deleted" {
            app.st.lock().unwrap().bots.clear();
        }
        if mode == "deleting" {
            app.st.lock().unwrap().pending.insert(
                "delete-intent".into(),
                BotLifecycleOperation {
                    operation_id: "delete-intent".into(),
                    kind: BotLifecycleKind::DeleteBot,
                    bot_id: "bot:folder".into(),
                    subject: BotLifecycleSubject::Empty {},
                    stage: BotLifecycleStage::Prepared,
                    started_at: 1,
                    updated_at: 1,
                },
            );
        }
        assert!(app.service.bot_folder_approval_receipts(None, None).unwrap().is_empty(), "{mode}");
    }
}

/// ts: D folder journal validates and preserves immutable tally context through roll-forward
#[test]
fn d_folder_journal_validates_and_preserves_immutable_tally_context_through_roll_forward() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    input.audience_id = "desktop:local".into();
    input.approval_tally = Some(approval_tally());
    app.service.grant_bot_folder(input.clone(), None).unwrap();
    let mut rec = app.ports.journal().list().unwrap()[0].clone();
    let mut mutated = rec.clone();
    mutated.input.approval_tally.as_mut().unwrap().offered = false;
    assert!(app.ports.journal().put(mutated).unwrap_err().contains("changed"));

    let expected = app.service.bot_folder_approval_receipts(None, None).unwrap();
    rec.state = "pending".into();
    struct MemJournal(Mutex<Vec<BotFolderGrantRecord>>);
    impl BotFolderGrantJournal for MemJournal {
        fn list(&self) -> Result<Vec<BotFolderGrantRecord>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn put(&self, r: BotFolderGrantRecord) -> Result<(), String> {
            let mut g = self.0.lock().unwrap();
            if let Some(ex) = g.iter_mut().find(|x| x.input.operation_id == r.input.operation_id) {
                *ex = r;
            } else {
                g.push(r);
            }
            Ok(())
        }
    }
    let mj = Arc::new(MemJournal(Mutex::new(vec![rec])));
    *app.ports.journal.lock().unwrap() = mj.clone();
    let recovered = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
    recovered.initialize().unwrap();
    assert_eq!(mj.list().unwrap()[0].state, "committed");
    assert_eq!(mj.list().unwrap()[0].input.approval_tally, input.approval_tally);
    assert_eq!(recovered.bot_folder_approval_receipts(None, None).unwrap(), expected);
    assert_eq!(app.st.lock().unwrap().folder_saves, 1);
}

/// ts: D folder publication snapshots tally metadata before its first asynchronous check
#[test]
fn d_folder_publication_snapshots_tally_metadata_before_its_first_asynchronous_check() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    let original = approval_tally();
    input.audience_id = "desktop:local".into();
    input.approval_tally = Some(original.clone());
    app.service.grant_bot_folder(input, None).unwrap();
    let receipt = &app.service.bot_folder_approval_receipts(None, None).unwrap()[0];
    assert_eq!(receipt.offered, original.offered);
    assert_eq!(receipt.decided_at, original.decided_at);
    assert_eq!(receipt.authorization_fingerprint, original.authorization_fingerprint);
}

/// ts: D malformed folder tally context is refused without poisoning valid journal evidence
#[test]
fn d_malformed_folder_tally_context_is_refused_without_poisoning_valid_journal_evidence() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    input.approval_tally = Some(approval_tally());
    app.service.grant_bot_folder(input, None).unwrap();
    let file = app.private_root.join("bot-folder-grants.json");
    let before = fs::read_to_string(&file).unwrap();
    let record = app.ports.journal().list().unwrap()[0].clone();
    let refused = |error: String| assert!(error.contains("journal needs repair"), "{error}");
    for (index, tally) in [
        BotFolderApprovalTally { version: 2, ..approval_tally() },
        BotFolderApprovalTally { authorization_fingerprint: "not-a-hash".into(), ..approval_tally() },
        BotFolderApprovalTally { decided_at: -1, ..approval_tally() },
    ]
    .into_iter()
    .enumerate()
    {
        let mut invalid = record.clone();
        invalid.input.operation_id = format!("invalid-{index}");
        invalid.input.approval_tally = Some(tally);
        refused(app.ports.journal().put(invalid).unwrap_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
    }
    // The shapes a typed record cannot hold are refused from disk, and the evidence stays.
    for (key, value) in [
        ("version", json!(2)),
        ("extra", json!("private")),
        ("authorizationFingerprint", json!(["d".repeat(64)])),
        ("offered", json!("yes")),
        ("decidedAt", json!(null)),
    ] {
        let mut damaged: Value = serde_json::from_str(&before).unwrap();
        damaged[0]["input"]["approvalTally"][key] = value;
        fs::write(&file, damaged.to_string()).unwrap();
        refused(app.ports.journal().list().unwrap_err());
        refused(app.ports.journal().put(record.clone()).unwrap_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), damaged.to_string());
    }
    let mut unset: Value = serde_json::from_str(&before).unwrap();
    unset[0]["input"]["approvalTally"] = Value::Null;
    fs::write(&file, unset.to_string()).unwrap();
    refused(app.ports.journal().list().unwrap_err());
    fs::write(&file, &before).unwrap();
    assert_eq!(app.ports.journal().list().unwrap().len(), 1);
}

/// ts: D folder rows remove only the selected Bot binding and keep shared approved roots
#[test]
fn d_folder_rows_remove_only_the_selected_bot_binding_and_keep_shared_approved_roots() {
    let (app, input) = AppFixture::folder_setup(vec![]);
    app.service.grant_bot_folder(input, None).unwrap();
    let root_id = app.st.lock().unwrap().approved_roots[0].id.clone();
    {
        let mut g = app.st.lock().unwrap();
        g.bots.push(make_bot("bot:shared"));
        g.authority_statuses.insert("bot:shared".into(), "active".into());
        let mut p = g.policies.get("bot:folder").unwrap().clone();
        p.bot_id = "bot:shared".into();
        g.policies.insert("bot:shared".into(), p);
        let b = g.bot_bindings.get("bot:folder").unwrap().clone();
        g.bot_bindings.insert("bot:shared".into(), b);
    }
    let mut rows: Vec<(String, String, String)> = app
        .service
        .bot_folder_entries(None)
        .unwrap()
        .into_iter()
        .map(|r: BotAllowedFolderEntry| (r.id, r.bot_id, r.what))
        .collect();
    rows.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        rows,
        vec![
            (format!("folder_{root_id}"), "bot:folder".into(), "Folder · ~/Taxes".into()),
            (format!("folder_{root_id}"), "bot:shared".into(), "Folder · ~/Taxes".into()),
        ]
    );
    assert!(app.service.revoke_bot_folder("desktop:local", "bot:folder", &root_id).unwrap());
    assert!(!app.service.revoke_bot_folder("desktop:local", "bot:folder", &root_id).unwrap());
    assert!(app.service.bot_folder_entries(Some("bot:folder")).unwrap().is_empty());
    assert_eq!(app.service.bot_folder_entries(Some("bot:shared")).unwrap().len(), 1);
    assert_eq!(app.st.lock().unwrap().approved_roots.len(), 1);
}

/// ts: D folder rows sanitize bidi and whitespace while Remove keeps the exact root identity
#[test]
fn d_folder_rows_sanitize_bidi_and_whitespace_while_remove_keeps_the_exact_root_identity() {
    let (app, mut input) = AppFixture::folder_setup(vec![]);
    let bidi_path = app.directory.join("bidi\u{202e}\tfolder\nnotes\u{007f}");
    fs::rename(&app.folder_path, &bidi_path).unwrap();
    input.folder_path = bidi_path.to_string_lossy().into_owned();
    app.service.grant_bot_folder(input, None).unwrap();
    let root = app.st.lock().unwrap().approved_roots[0].clone();
    assert_eq!(root.folder_path, bidi_path.to_string_lossy());
    let entry = &app.service.bot_folder_entries(Some("bot:folder")).unwrap()[0];
    assert_eq!(entry.what, "Folder · ~/bidi folder notes");
    assert_eq!(entry.id, format!("folder_{}", root.id));
    assert!(app.service.revoke_bot_folder("desktop:local", "bot:folder", &root.id).unwrap());
    assert!(app.service.bot_folder_entries(Some("bot:folder")).unwrap().is_empty());
    assert_eq!(app.st.lock().unwrap().approved_roots[0].folder_path, bidi_path.to_string_lossy());
}

/// ts: inventory changes and path replacement at binding refuse publication and compensate only owned roots
#[test]
fn inventory_changes_and_path_replacement_at_binding_refuse_publication_and_compensate_only_owned_roots() {
    for scenario in ["inventory", "inode"] {
        let (app, input) = AppFixture::folder_setup(vec![]);
        if scenario == "inventory" {
            let stale = Arc::new(AtomicBool::new(false));
            let s1 = stale.clone();
            app.st.lock().unwrap().on_add_hook = Some(Arc::new(move |_, _| {
                s1.store(true, Ordering::SeqCst);
                Ok(())
            }));
            let s2 = stale.clone();
            let err = app
                .service
                .grant_bot_folder(
                    input,
                    Some(&move || {
                        if s2.load(Ordering::SeqCst) {
                            Err(BotApplicationError::Other("inventory revoked".into()))
                        } else {
                            Ok(())
                        }
                    }),
                )
                .unwrap_err()
                .to_string();
            assert!(err.contains("revoked"), "{err}");
        } else {
            let fp = app.folder_path.clone();
            app.st.lock().unwrap().on_bind_hook = Some(Arc::new(move || {
                let _ = fs::rename(&fp, format!("{}old", fp.display()));
                let _ = fs::create_dir_all(&fp);
            }));
            let err = app.service.grant_bot_folder(input, None).unwrap_err().to_string();
            assert!(err.contains("changed"), "{err}");
        }
        let g = app.st.lock().unwrap();
        assert_eq!((g.folder_saves, g.approved_roots.len(), g.folder_removes), (0, 0, 1));
    }
}

/// ts: compensation preserves an operation-owned root already committed to another Bot
#[test]
fn compensation_preserves_an_operation_owned_root_already_committed_to_another_bot() {
    let (app, input) = AppFixture::folder_setup(vec![make_bot("bot:shared")]);
    app.st.lock().unwrap().on_add_hook = Some(Arc::new(|root, g| {
        let mut p = g.policies.get("bot:folder").unwrap().clone();
        p.bot_id = "bot:shared".into();
        p.custom.as_mut().unwrap().file_scope_ids = vec!["scope:home".into(), format!("scope:{}", root.id)];
        g.policies.insert("bot:shared".into(), p);
        g.bot_bindings.insert(
            "bot:shared".into(),
            AppBotBinding {
                version: 1,
                source_provider_id: "provider:exact".into(),
                source_model_id: "model:exact".into(),
                file_scopes: vec![AppBoundFileScope {
                    source_id: root.id.clone(),
                    option_id: format!("scope:{}", root.id),
                    kind: "approved_location".into(),
                }],
                connections: Vec::new(),
                extra: None,
            },
        );
        Err("save interrupted".into())
    }));
    assert!(app.service.grant_bot_folder(input, None).unwrap_err().to_string().contains("save interrupted"));
    let g = app.st.lock().unwrap();
    assert_eq!(g.approved_roots.len(), 1);
    assert_eq!(g.folder_removes, 0);
    assert_eq!(app.ports.journal().list().unwrap()[0].state, "rolled_back");
}

/// ts: initialization migrates legacy Bots to explicit Full and gives each exactly one hidden home
#[test]
fn initialization_migrates_legacy_bots_to_explicit_full_and_gives_each_exactly_one_hidden_home() {
    let app = AppFixture::new(vec![make_bot("bot:legacy")], false, false);
    app.service.initialize().unwrap();
    let g = app.st.lock().unwrap();
    assert_eq!(g.policies.get("bot:legacy").unwrap().access_mode, "full");
    assert_eq!(g.homes.len(), 1);
    assert_eq!(g.homes.get("bot:legacy").unwrap().workspace_id, WORKSPACE_ID);
    assert!(g.events.contains(&"policy:migrate-full".to_owned()));
    assert!(g.events.contains(&"home:reconcile".to_owned()));
    assert!(g.events.contains(&"home:audit".to_owned()));
    assert!(g.events.contains(&"migration:seal".to_owned()));
}

/// ts: identity updates require a live Bot, exact revision, managed home, and policy
#[test]
fn identity_updates_require_a_live_bot_exact_revision_managed_home_and_policy() {
    let active = make_bot("bot:update");
    let archived = make_bot("bot:archived-update");
    let app = AppFixture::new(vec![active.clone(), archived.clone()], false, false);
    app.st.lock().unwrap().archived_ids.insert(archived.id.clone());
    app.st.lock().unwrap().authority_statuses.insert(archived.id.clone(), "archived".into());
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();

    let inp = BotUpdateInput {
        id: active.id.clone(),
        expected_revision: active.revision.clone(),
        name: "Updated planner".into(),
        description: Some("Keeps the current plan moving".into()),
        instructions: "Keep the plan current.".into(),
        avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Orb, color: BotAvatarColor::Sky },
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    };
    let updated = app.service.update_bot(&inp).unwrap();
    assert_eq!(updated.name, "Updated planner");
    assert_ne!(updated.revision, active.revision);
    assert_eq!(app.st.lock().unwrap().events, vec!["identity:update"]);

    assert!(
        app.service
            .update_bot(&BotUpdateInput { name: "Stale writer".into(), ..inp.clone() })
            .unwrap_err()
            .to_string()
            .contains("changed on another surface")
    );
    assert!(
        app.service
            .update_bot(&BotUpdateInput { id: archived.id, expected_revision: archived.revision, ..inp.clone() })
            .unwrap_err()
            .to_string()
            .contains("no longer available")
    );
    assert!(
        app.service
            .update_bot(&BotUpdateInput { id: "bot:missing".into(), ..inp.clone() })
            .unwrap_err()
            .to_string()
            .contains("no longer available")
    );

    app.st.lock().unwrap().homes.remove(&active.id);
    assert!(
        app.service
            .update_bot(&BotUpdateInput { expected_revision: updated.revision.clone(), ..inp.clone() })
            .unwrap_err()
            .to_string()
            .contains("missing home")
    );

    app.st.lock().unwrap().homes.insert(
        active.id.clone(),
        BotManagedWorkspaceHandle {
            bot_id: "bot:wrong-owner".into(),
            workspace_id: WORKSPACE_ID.into(),
            created_at: 1,
        },
    );
    assert!(
        app.service
            .update_bot(&BotUpdateInput { expected_revision: updated.revision.clone(), ..inp.clone() })
            .unwrap_err()
            .to_string()
            .contains("corrupt home")
    );

    app.st.lock().unwrap().homes.insert(
        active.id.clone(),
        BotManagedWorkspaceHandle { bot_id: active.id.clone(), workspace_id: WORKSPACE_ID.into(), created_at: 1 },
    );
    app.st.lock().unwrap().policies.remove(&active.id);
    assert!(
        app.service
            .update_bot(&BotUpdateInput { expected_revision: updated.revision, ..inp })
            .unwrap_err()
            .to_string()
            .contains("missing policy")
    );
}

/// ts: identity updates serialize under the Bot mutation gate
#[test]
fn identity_updates_serialize_under_the_bot_mutation_gate() {
    let owner = make_bot("bot:serialized-update");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();

    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let g1 = gate.clone();
    let st_c = app.st.clone();
    app.st.lock().unwrap().on_bot_update_hook = Some(Arc::new(move |name| {
        st_c.lock().unwrap().events.push(format!("identity:update-start:{name}"));
        if name == "First" {
            let (m, cv) = &*g1;
            let mut l = m.lock().unwrap();
            l.0 = true;
            cv.notify_all();
            while !l.1 {
                l = cv.wait(l).unwrap();
            }
        }
    }));

    let base = BotUpdateInput {
        id: owner.id.clone(),
        expected_revision: owner.revision.clone(),
        name: "First".into(),
        description: None,
        instructions: owner.instructions.clone(),
        avatar: owner.avatar,
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    };
    let svc1 = app.service.clone();
    let b1 = base.clone();
    let t1 = std::thread::spawn(move || svc1.update_bot(&b1));
    {
        let (m, cv) = &*gate;
        let mut l = m.lock().unwrap();
        while !l.0 {
            l = cv.wait(l).unwrap();
        }
    }
    let svc2 = app.service.clone();
    let b2 = BotUpdateInput { name: "Second".into(), ..base };
    let t2 = std::thread::spawn(move || svc2.update_bot(&b2));
    // Give t2 a moment to queue on the mutation gate
    std::thread::yield_now();
    assert_eq!(app.st.lock().unwrap().events, vec!["identity:update-start:First"]);
    {
        let (m, cv) = &*gate;
        let mut l = m.lock().unwrap();
        l.1 = true;
        cv.notify_all();
    }
    assert_eq!(t1.join().unwrap().unwrap().name, "First");
    assert!(t2.join().unwrap().unwrap_err().to_string().contains("changed on another surface"));
}

/// ts: Bot access updates use a scoped catalog and publish only a validated private binding
#[test]
fn bot_access_updates_use_a_scoped_catalog_and_publish_only_a_validated_private_binding() {
    let owner = make_bot("bot:access-update");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();
    app.st.lock().unwrap().catalog_targets.clear();

    let orig_rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let custom_res = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: orig_rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(make_custom_sel()),
                vision_model: None,
            },
        })
        .unwrap();
    assert_eq!(custom_res.access_mode, "custom");
    assert_eq!(app.st.lock().unwrap().catalog_targets, vec![Some(owner.id.clone())]);

    app.st.lock().unwrap().events.clear();
    app.st.lock().unwrap().catalog_targets.clear();
    let full_res = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: custom_res.revision.clone(),
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    assert_eq!(full_res.access_mode, "full");
    assert_eq!(app.st.lock().unwrap().events, vec!["policy:update"]);

    assert!(
        app.service
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: "device:a".into(),
                bot_id: owner.id.clone(),
                expected_revision: custom_res.revision,
                refuse_drifted_grants: None,
                no_wider_than_full: false,
                access: AppBotAccessUpdate {
                    access_mode: "full".into(),
                    catalog_revision: CATALOG_REVISION.into(),
                    confirmed_foreground: Some(true),
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: None,
                    vision_model: None,
                },
            })
            .unwrap_err()
            .to_string()
            .contains("changed on another surface")
    );
}

/// ts: Add to this Bot grants one connected app to Custom access and nothing else
#[test]
fn add_to_this_bot_grants_one_connected_app_to_custom_access_and_nothing_else() {
    let owner = make_bot("bot:add-connection");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().connections = vec![
        ("connection:notion".into(), "mcp-preset-notion".into(), true),
        ("connection:github".into(), "mcp-preset-github".into(), false),
    ];
    app.service.initialize().unwrap();

    assert_eq!(
        app.service.grant_bot_connection("device:a", &owner.id, "mcp-preset-notion").unwrap(),
        "already_allowed"
    );
    assert!(!app.service.bot_lacks_connection(&owner.id, "mcp-preset-notion").unwrap());

    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let custom = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(make_custom_sel()),
                vision_model: None,
            },
        })
        .unwrap();
    assert!(app.service.bot_lacks_connection(&owner.id, "mcp-preset-notion").unwrap());
    assert!(
        app.service
            .grant_bot_connection("device:a", &owner.id, "mcp-preset-github")
            .unwrap_err()
            .to_string()
            .contains("Connect this app in Aiden first")
    );
    assert_eq!(app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision, custom.revision);

    assert_eq!(app.service.grant_bot_connection("device:a", &owner.id, "mcp-preset-notion").unwrap(), "added");
    let added = app.st.lock().unwrap().policies.get(&owner.id).unwrap().clone();
    assert_eq!(added.custom.as_ref().unwrap().connection_ids, vec!["connection:notion"]);
    assert_eq!(
        app.service.grant_bot_connection("device:a", &owner.id, "mcp-preset-notion").unwrap(),
        "already_allowed"
    );
    assert_eq!(app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision, added.revision);
}

/// ts: Add to this Bot refuses to re-approve another app whose tools changed since access was saved
#[test]
fn add_to_this_bot_refuses_to_re_approve_another_app_whose_tools_changed_since_access_was_saved() {
    let owner = make_bot("bot:add-connection-drift");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().connections = vec![
        ("connection:notion".into(), "mcp-preset-notion".into(), true),
        ("connection:linear".into(), "mcp-preset-linear".into(), true),
    ];
    app.service.initialize().unwrap();
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let mut sel = make_custom_sel();
    sel.connection_ids = vec!["connection:linear".into()];
    let custom = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(sel),
                vision_model: None,
            },
        })
        .unwrap();
    app.st.lock().unwrap().drifted_bots.insert(owner.id.clone());
    assert!(
        app.service
            .grant_bot_connection("device:a", &owner.id, "mcp-preset-notion")
            .unwrap_err()
            .to_string()
            .contains("changed since you last saved it")
    );
    assert_eq!(app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision, custom.revision);

    app.st.lock().unwrap().drifted_bots.remove(&owner.id);
    assert_eq!(app.service.grant_bot_connection("device:a", &owner.id, "mcp-preset-notion").unwrap(), "added");
    assert_eq!(
        app.st.lock().unwrap().policies.get(&owner.id).unwrap().custom.as_ref().unwrap().connection_ids,
        vec!["connection:linear", "connection:notion"]
    );
}

/// ts: Add to this Bot checks the other apps' approvals again when the save retries on fresh inventory
#[test]
fn add_to_this_bot_checks_the_other_apps_approvals_again_when_the_save_retries_on_fresh_inventory() {
    let owner = make_bot("bot:add-connection-race");
    let app = AppFixture::new(vec![owner.clone()], false, true);
    {
        let mut g = app.st.lock().unwrap();
        g.connections = vec![
            ("connection:notion".into(), "mcp-preset-notion".into(), true),
            ("connection:linear".into(), "mcp-preset-linear".into(), true),
        ];
        g.inventory_invalidation_plan = VecDeque::from([false, true, false]);
    }
    app.service.initialize().unwrap();
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let mut sel = make_custom_sel();
    sel.connection_ids = vec!["connection:linear".into()];
    let custom = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(sel),
                vision_model: None,
            },
        })
        .unwrap();
    app.st
        .lock()
        .unwrap()
        .reconcile_states
        .insert(owner.id.clone(), VecDeque::from(["ready".into(), "drifted".into()]));
    assert!(
        app.service
            .grant_bot_connection("device:a", &owner.id, "mcp-preset-notion")
            .unwrap_err()
            .to_string()
            .contains("changed since you last saved it")
    );
    assert_eq!(app.st.lock().unwrap().inventory_lease_acquisitions, 3);
    assert_eq!(app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision, custom.revision);
}

/// ts: Edit Bot model updates the one persistent Full Access chat without rewriting history
#[test]
fn edit_bot_model_updates_the_one_persistent_full_access_chat_without_rewriting_history() {
    let owner = make_bot("bot:model-edit");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().model_authorities.insert(
        owner.id.clone(),
        AppModelAuthority {
            selection_provider_id: "provider:old".into(),
            selection_model_id: "model:old".into(),
            source_provider_id: "provider:old".into(),
            source_model_id: "model:old".into(),
        },
    );
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: Some("provider:old".into()),
            model: Some("model:old".into()),
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    app.st.lock().unwrap().chats.get_mut(&chat.id).unwrap().messages.push(AppChatMessage {
        id: "existing-message".into(),
        role: "user".into(),
        content: "Keep this history".into(),
        created_at: 2,
    });
    let prev_updated = chat.updated_at;
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    app.service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: Some("provider:opaque".into()),
                model_id: Some("model:opaque".into()),
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    let updated = app.st.lock().unwrap().chats.get(&chat.id).unwrap().clone();
    assert_eq!(updated.provider_id.as_deref(), Some("provider:exact"));
    assert_eq!(updated.model.as_deref(), Some("model:exact"));
    assert_eq!(updated.updated_at, prev_updated);
    assert!(updated.messages.iter().any(|m| m.content == "Keep this history"));
    assert_eq!(
        app.service.model_selection("device:a", &owner.id).unwrap(),
        Some(("provider:opaque".into(), "model:opaque".into()))
    );
}

/// ts: an interrupted Bot model mirror is recovered from durable Bot settings
#[test]
fn an_interrupted_bot_model_mirror_is_recovered_from_durable_bot_settings() {
    let owner = make_bot("bot:model-recovery");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().fail_model_write_remaining = 1;
    app.service.initialize().unwrap();
    app.st.lock().unwrap().model_authorities.insert(
        owner.id.clone(),
        AppModelAuthority {
            selection_provider_id: "provider:old".into(),
            selection_model_id: "model:old".into(),
            source_provider_id: "provider:old".into(),
            source_model_id: "model:old".into(),
        },
    );
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: Some("provider:old".into()),
            model: Some("model:old".into()),
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    app.service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: Some("provider:opaque".into()),
                model_id: Some("model:opaque".into()),
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    let g = app.st.lock().unwrap();
    assert_eq!(g.chats.get(&chat.id).unwrap().provider_id.as_deref(), Some("provider:exact"));
    assert_eq!(g.chats.get(&chat.id).unwrap().model.as_deref(), Some("model:exact"));
    assert!(g.pending.is_empty());
}

/// ts: Bot model save retries the complete transaction after runtime inventory invalidation
#[test]
fn bot_model_save_retries_the_complete_transaction_after_runtime_inventory_invalidation() {
    let owner = make_bot("bot:inventory-race");
    let app = AppFixture::new(vec![owner.clone()], false, true);
    app.st.lock().unwrap().inventory_invalidation_plan = VecDeque::from([false, true, false]);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().model_authorities.insert(
        owner.id.clone(),
        AppModelAuthority {
            selection_provider_id: "provider:old".into(),
            selection_model_id: "model:old".into(),
            source_provider_id: "provider:old".into(),
            source_model_id: "model:old".into(),
        },
    );
    app.service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: Some("provider:old".into()),
            model: Some("model:old".into()),
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    app.st.lock().unwrap().catalog_targets.clear();
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let res = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: Some("provider:opaque".into()),
                model_id: Some("model:opaque".into()),
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    assert_eq!(res.access_mode, "full");
    let g = app.st.lock().unwrap();
    assert_eq!(g.inventory_lease_acquisitions, 3);
    assert_eq!(g.catalog_targets, vec![Some(owner.id.clone()), Some(owner.id)]);
}

/// ts: Bot access save fails closed after bounded inventory retries
#[test]
fn bot_access_save_fails_closed_after_bounded_inventory_retries() {
    let owner = make_bot("bot:inventory-keeps-changing");
    let app = AppFixture::new(vec![owner.clone()], false, true);
    app.st.lock().unwrap().inventory_invalidation_plan = VecDeque::from([true, true, true]);
    app.service.initialize().unwrap();
    let orig_rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let err = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: orig_rev.clone(),
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: None,
                vision_model: None,
            },
        })
        .unwrap_err();
    assert!(matches!(err, BotApplicationError::InventoryLeaseInvalid(_)));
    assert_eq!(app.st.lock().unwrap().inventory_lease_acquisitions, 3);
    assert_eq!(app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision, orig_rev);
}

/// ts: Bot access save re-bases a stale client catalog revision onto the current snapshot
#[test]
fn bot_access_save_re_bases_a_stale_client_catalog_revision_onto_the_current_snapshot() {
    let owner = make_bot("bot:stale-catalog");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().catalog_revision_plan = VecDeque::from(["catalog:churned".into()]);
    app.service.initialize().unwrap();
    app.seed_chat("chat:canonical", &owner.id, 1, 0);
    {
        let mut g = app.st.lock().unwrap();
        let chat = g.chats.get_mut("chat:canonical").unwrap();
        (chat.provider_id, chat.model) = (Some("provider:old".into()), Some("model:old".into()));
    }
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let result = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: Some("provider:opaque".into()),
                model_id: Some("model:opaque".into()),
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    assert_eq!(result.access_mode, "full");
    let g = app.st.lock().unwrap();
    assert_eq!(g.catalog_targets.last().cloned().flatten(), Some(owner.id));
    assert_eq!(g.policy_catalog_revisions.last().map(String::as_str), Some("catalog:churned"));
    assert_eq!(g.chats.get("chat:canonical").unwrap().provider_id.as_deref(), Some("provider:exact"));
    assert_eq!(g.chats.get("chat:canonical").unwrap().model.as_deref(), Some("model:exact"));
    assert_eq!(g.events.iter().filter(|event| *event == "chat:model-update").count(), 1);
}

/// ts: Bot access save still re-bases and commits when catalog churn persists
#[test]
fn bot_access_save_still_re_bases_and_commits_when_catalog_churn_persists() {
    let owner = make_bot("bot:churning-catalog");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().catalog_revision_plan = VecDeque::from(["catalog:churn-a".into()]);
    app.service.initialize().unwrap();
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    let result = app
        .service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    assert_eq!(result.access_mode, "full");
    assert_eq!(app.st.lock().unwrap().catalog_targets.last().cloned().flatten(), Some(owner.id));
    assert_eq!(app.st.lock().unwrap().policy_catalog_revisions.last().map(String::as_str), Some("catalog:churn-a"));
}

/// ts: sealed policy or managed-home loss blocks instead of reminting Full authority
#[test]
fn sealed_policy_or_managed_home_loss_blocks_instead_of_reminting_full_authority() {
    let app = AppFixture::new(vec![make_bot("bot:legacy"), make_bot("bot:kept")], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().policies.remove("bot:legacy");
    let svc1 = AppFixture::build_service(&app.ports, false, false, None, None, None, None, None, None);
    // Main stops every Bot here (`bot-application-service.ts:903-905`); one Bot's loss is its own.
    assert_eq!(svc1.list().unwrap().len(), 2);
    assert!(app.st.lock().unwrap().policies.keys().eq(["bot:kept"]), "no access is handed out again");

    let p = app.st.lock().unwrap().next_bot_policy("bot:legacy");
    app.st.lock().unwrap().policies.insert("bot:legacy".into(), p);
    app.st.lock().unwrap().homes.clear();
    let svc2 = AppFixture::build_service(&app.ports, false, false, None, None, None, None, None, None);
    // Nor is a folder: main stops them all (`bot-application-service.ts:1053`), here each says so.
    assert_eq!(svc2.list().unwrap().len(), 2);
    assert_eq!(svc2.bot_problem("bot:legacy"), Some(BotStartProblem::Folder));
    assert_eq!(svc2.bot_problem("bot:kept"), Some(BotStartProblem::Folder));
    assert!(app.st.lock().unwrap().homes.is_empty(), "no folder is made again");
}

/// ts: Bot delete erases photo, browser, home, access and chats, then the record last
#[test]
fn bot_delete_erases_photo_browser_home_access_and_chats_then_the_record_last() {
    let owner = make_bot("bot:doomed");
    let survivor = make_bot("bot:survivor");
    let app = AppFixture::new(vec![owner.clone(), survivor.clone()], false, false);
    let st1 = app.st.clone();
    let st2 = app.st.clone();
    let svc = AppFixture::build_service(
        &app.ports,
        false,
        false,
        None,
        Some(Arc::new(move |_| {
            st1.lock().unwrap().events.push("photo:delete".into());
            Ok(())
        })),
        None,
        Some(Arc::new(move |bid| {
            assert!(st2.lock().unwrap().homes.contains_key(bid));
            st2.lock().unwrap().events.push("browser:delete".into());
            Ok(())
        })),
        None,
        None,
    );
    svc.initialize().unwrap();
    let chat = svc
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    let kept = svc
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: survivor.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    app.st.lock().unwrap().events.clear();

    svc.delete_bot(&owner.id).unwrap();
    let order = ["photo:delete", "browser:delete", "home:delete", "policy:delete", "chat:remove", "identity:delete"];
    let filtered: Vec<String> =
        app.st.lock().unwrap().events.iter().filter(|e| order.contains(&e.as_str())).cloned().collect();
    assert_eq!(filtered, order);
    assert_eq!(svc.list().unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>(), vec![survivor.id.clone()]);
    assert!(!app.st.lock().unwrap().chats.contains_key(&chat.id));
    assert!(app.st.lock().unwrap().chats.contains_key(&kept.id));

    app.st.lock().unwrap().events.clear();
    svc.delete_bot(&owner.id).unwrap();
    assert!(app.st.lock().unwrap().events.is_empty());
}

/// ts: Bot delete forgets that Bot's own approval rules and nobody else's, and an unreadable rule book never stops it
#[test]
fn bot_delete_forgets_that_bots_own_approval_rules_and_nobody_elses_and_an_unreadable_rule_book_never_stops_it() {
    let owner = make_bot("bot:ruled");
    let survivor = make_bot("bot:kept");
    let app = AppFixture::new(vec![owner.clone(), survivor.clone()], false, false);
    let rules = Arc::new(Mutex::new(vec![owner.id.clone(), survivor.id.clone(), "mac".into()]));
    let r_c = rules.clone();
    let fail_rules = Arc::new(AtomicBool::new(false));
    let fr_c = fail_rules.clone();
    let svc = AppFixture::build_service(
        &app.ports,
        false,
        false,
        None,
        None,
        Some(Arc::new(move |bid| {
            if fr_c.load(Ordering::SeqCst) {
                return Err("Your approval rules couldn't be read.".into());
            }
            r_c.lock().unwrap().retain(|x| x != bid);
            Ok(())
        })),
        None,
        None,
        None,
    );
    svc.initialize().unwrap();
    svc.delete_bot(&owner.id).unwrap();
    assert_eq!(*rules.lock().unwrap(), vec![survivor.id.clone(), "mac".into()]);

    fail_rules.store(true, Ordering::SeqCst);
    svc.delete_bot(&survivor.id).unwrap();
    assert!(svc.list().unwrap().is_empty());
}

/// ts: an interrupted Bot delete keeps the Bot listed, and a retry finishes it
#[test]
fn an_interrupted_bot_delete_keeps_the_bot_listed_and_a_retry_finishes_it() {
    let owner = make_bot("bot:interrupted");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    app.service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    app.st.lock().unwrap().fail_chat_remove_msg = Some("disk went away".into());
    assert!(app.service.delete_bot(&owner.id).unwrap_err().to_string().contains("disk went away"));
    assert_eq!(app.service.list().unwrap().len(), 1);
    assert_eq!(app.st.lock().unwrap().pending.len(), 1);

    app.st.lock().unwrap().fail_chat_remove_msg = None;
    app.service.delete_bot(&owner.id).unwrap();
    assert!(app.service.list().unwrap().is_empty());
    assert!(app.st.lock().unwrap().pending.is_empty());
}

/// ts: startup rolls a pending Bot delete forward
#[test]
fn startup_rolls_a_pending_bot_delete_forward() {
    let owner = make_bot("bot:crashed-delete");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().pending.insert(
        "operation:delete-crashed".into(),
        BotLifecycleOperation {
            operation_id: "operation:delete-crashed".into(),
            kind: BotLifecycleKind::DeleteBot,
            bot_id: owner.id,
            subject: BotLifecycleSubject::Empty {},
            stage: BotLifecycleStage::Prepared,
            started_at: 1,
            updated_at: 1,
        },
    );
    app.service.initialize().unwrap();
    assert!(app.service.list().unwrap().is_empty());
    let g = app.st.lock().unwrap();
    assert!(g.bots.is_empty() && g.pending.is_empty());
    assert!(g.events.iter().any(|event| event == "identity:delete"));
}

/// ts: archived Bots left by an older release are erased at startup
#[test]
fn archived_bots_left_by_an_older_release_are_erased_at_startup() {
    let archived = make_bot("bot:archived-legacy");
    let live = make_bot("bot:live");
    let app = AppFixture::new(vec![archived.clone(), live.clone()], false, false);
    {
        let mut g = app.st.lock().unwrap();
        g.archived_ids.insert(archived.id.clone());
        g.authority_statuses.insert(archived.id.clone(), "archived".into());
        let p = g.next_bot_policy(&archived.id);
        g.policies.insert(archived.id.clone(), p);
        g.homes.insert(
            archived.id.clone(),
            BotManagedWorkspaceHandle { bot_id: archived.id.clone(), workspace_id: WORKSPACE_ID.into(), created_at: 1 },
        );
    }
    let chat = app.seed_chat("chat:archived", &archived.id, 2, 2);
    app.service.initialize().unwrap();
    let g = app.st.lock().unwrap();
    assert_eq!(g.bots.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), vec![live.id.as_str()]);
    assert!(!g.chats.contains_key(&chat.id));
    assert!(!g.chat_policies.contains_key(&chat.id));
    assert!(!g.policies.contains_key(&archived.id) && !g.homes.contains_key(&archived.id));
    assert_eq!(g.policies[&live.id].access_mode, "full");
    assert!(g.pending.is_empty());
}

/// ts: a pending archive or restore from an older release erases its Bot and closes
#[test]
fn a_pending_archive_or_restore_from_an_older_release_erases_its_bot_and_closes() {
    for (kind, stage) in [
        (BotLifecycleKind::ArchiveBot, BotLifecycleStage::AuthorityArchived),
        (BotLifecycleKind::RestoreBot, BotLifecycleStage::IdentityRestored),
        (BotLifecycleKind::ArchiveBot, BotLifecycleStage::IdentityArchived),
    ] {
        let current = make_bot("bot:legacy-op");
        let app = AppFixture::new(vec![current.clone()], false, false);
        app.st.lock().unwrap().pending.insert(
            "op:legacy".into(),
            BotLifecycleOperation {
                operation_id: "op:legacy".into(),
                kind,
                bot_id: current.id.clone(),
                subject: BotLifecycleSubject::RevisionOnly { expected_revision: current.revision.clone() },
                stage,
                started_at: 1,
                updated_at: 1,
            },
        );
        app.service.initialize().unwrap();
        assert!(app.st.lock().unwrap().bots.is_empty());
        assert!(app.st.lock().unwrap().pending.is_empty());
    }
}

/// ts: legacy Bot transcripts are wiped once, keeping only an empty canonical chat
#[test]
fn legacy_bot_transcripts_are_wiped_once_keeping_only_an_empty_canonical_chat() {
    struct MockWipe {
        done: Mutex<bool>,
        journals: Mutex<Vec<String>>,
    }
    impl AppLegacyTranscriptWipePort for MockWipe {
        fn is_done(&self) -> Result<bool, BotApplicationError> {
            Ok(*self.done.lock().unwrap())
        }
        fn mark_done(&self) -> Result<(), BotApplicationError> {
            *self.done.lock().unwrap() = true;
            Ok(())
        }
        fn clear_chat_journal(&self, chat_id: &str) -> Result<(), BotApplicationError> {
            self.journals.lock().unwrap().push(chat_id.into());
            Ok(())
        }
    }
    let owner = make_bot("bot:wiped");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    let wipe = Arc::new(MockWipe { done: Mutex::new(false), journals: Mutex::new(Vec::new()) });
    let svc = BotApplicationService::new(BotApplicationDeps {
        bot_store: app.ports.clone(),
        chat_store: app.ports.clone(),
        capability_store: app.ports.clone(),
        catalog: app.ports.clone(),
        managed_workspace: app.ports.clone(),
        lifecycle_journal: app.ports.clone(),
        migration_seal: app.ports.clone(),
        mutation_gate: BotMutationGate::new(),
        inventory_leases: None,
        approved_folders: None,
        model_thinking_levels: None,
        delete_chat_with_effects: None,
        delete_bot_photo: None,
        forget_bot_approval_rules: None,
        delete_bot_browser_profile: None,
        legacy_transcript_wipe: Some(wipe.clone()),
        known_preset_ids: HashSet::new(),
        capture_analytics_reporter: None,
        mint_bot_id: None,
        mint_chat_id: None,
        mint_operation_id: None,
    });
    let canonical = app.seed_chat("chat:canonical", &owner.id, 9, 4);
    let historical = app.seed_chat("chat:historical", &owner.id, 5, 3);
    svc.initialize().unwrap();
    assert!(app.st.lock().unwrap().chats.get(&canonical.id).unwrap().messages.is_empty());
    assert!(!app.st.lock().unwrap().chats.contains_key(&historical.id));
    assert!(*wipe.done.lock().unwrap());
    // Second start does not repeat wipe
    app.st.lock().unwrap().chats.get_mut(&canonical.id).unwrap().messages.push(AppChatMessage {
        id: "new".into(),
        role: "user".into(),
        content: "hi".into(),
        created_at: 10,
    });
    let svc2 = AppFixture::build_service(&app.ports, false, false, None, None, None, None, Some(wipe), None);
    svc2.initialize().unwrap();
    assert_eq!(app.st.lock().unwrap().chats.get(&canonical.id).unwrap().messages.len(), 1);
}

/// ts: Bot creation commits home then policy then visible identity
#[test]
fn bot_creation_commits_home_then_policy_then_visible_identity() {
    let app = AppFixture::new(vec![], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();
    let created = app
        .service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("Planner"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .unwrap();
    assert_eq!(created.id, "bot:new");
    let ev = &app.st.lock().unwrap().events;
    let i_home = ev.iter().position(|e| e == "home:provision").unwrap();
    let i_pol = ev.iter().position(|e| e == "policy:create").unwrap();
    let i_id = ev.iter().position(|e| e == "identity:create").unwrap();
    assert!(i_home < i_pol && i_pol < i_id);
}

/// ts: only a creator that discloses Web Search grants it to a new Full Access Bot
#[test]
fn only_a_creator_that_discloses_web_search_grants_it_to_a_new_full_access_bot() {
    let app = AppFixture::new(vec![], false, false);
    app.service.initialize().unwrap();
    app.service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("Phone"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .unwrap();
    app.service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: Some("bot:starter".into()),
            bot: make_create_input("Starter"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: true,
        })
        .unwrap();
    app.service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: Some("bot:declined".into()),
            bot: make_create_input("Declined"),
            preset_id: None,
            source: None,
            access: Some(AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: "stale".into(),
                confirmed_foreground: Some(true),
                web_search_enabled: Some(false),
                provider_id: None,
                model_id: None,
                custom: None,
                vision_model: None,
            }),
            grant_full_web_search: true,
        })
        .unwrap();
    let web: Vec<Option<bool>> = app.st.lock().unwrap().policy_accesses.iter().map(|a| a.web_search_enabled).collect();
    assert_eq!(web, vec![None, Some(true), Some(false)]);
}

/// ts: a paired device moving a Full Bot to Custom never adds Web search that Full did not grant
#[test]
fn a_paired_device_moving_a_full_bot_to_custom_never_adds_web_search_that_full_did_not_grant() {
    for full_web in [false, true] {
        let app = AppFixture::new(vec![make_bot("bot:web")], false, false);
        app.st.lock().unwrap().extra_other_caps =
            vec![("other:browser".into(), "browser".into()), ("other:web".into(), "web".into())];
        app.st.lock().unwrap().web_search_enabled.insert("bot:web".into(), full_web);
        app.service.initialize().unwrap();
        let mut sel = make_custom_sel();
        sel.other_capability_ids = vec!["other:browser".into(), "other:web".into()];
        let rev = app.st.lock().unwrap().policies.get("bot:web").unwrap().revision.clone();
        let saved = app
            .service
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: "device:phone".into(),
                bot_id: "bot:web".into(),
                expected_revision: rev,
                refuse_drifted_grants: None,
                no_wider_than_full: true,
                access: AppBotAccessUpdate {
                    access_mode: "custom".into(),
                    catalog_revision: CATALOG_REVISION.into(),
                    confirmed_foreground: None,
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: Some(sel.clone()),
                    vision_model: None,
                },
            })
            .unwrap();
        let expected: Vec<&str> = if full_web { vec!["other:browser", "other:web"] } else { vec!["other:browser"] };
        assert_eq!(saved.custom.as_ref().unwrap().other_capability_ids, expected);
        let again = app
            .service
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: "device:phone".into(),
                bot_id: "bot:web".into(),
                expected_revision: saved.revision,
                refuse_drifted_grants: None,
                no_wider_than_full: true,
                access: AppBotAccessUpdate {
                    access_mode: "custom".into(),
                    catalog_revision: CATALOG_REVISION.into(),
                    confirmed_foreground: None,
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: Some(sel),
                    vision_model: None,
                },
            })
            .unwrap();
        assert_eq!(again.custom.as_ref().unwrap().other_capability_ids, vec!["other:browser", "other:web"]);
    }
}

/// ts: Bot creation retries its policy after a runtime inventory invalidation
#[test]
fn bot_creation_retries_its_policy_after_a_runtime_inventory_invalidation() {
    let app = AppFixture::new(vec![], false, true);
    app.st.lock().unwrap().inventory_invalidation_plan = VecDeque::from([true, false]);
    app.service.initialize().unwrap();
    let created = app
        .service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("Chief"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .unwrap();
    assert_eq!(created.id, "bot:new");
    assert_eq!(app.st.lock().unwrap().bots.len(), 1);
    assert!(app.st.lock().unwrap().pending.is_empty());
}

/// ts: a post-identity journal failure is recovered live without duplicating the Bot
#[test]
fn a_post_identity_journal_failure_is_recovered_live_without_duplicating_the_bot() {
    let app = AppFixture::new(vec![], false, false);
    app.st.lock().unwrap().fail_journal_once_after = Some(("complete".into(), BotLifecycleStage::IdentityCommitted));
    app.service.initialize().unwrap();
    let created = app
        .service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("One Bot"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .unwrap();
    assert_eq!(created.id, "bot:new");
    assert_eq!(app.st.lock().unwrap().bots.len(), 1);
    assert!(app.st.lock().unwrap().pending.is_empty());
}

/// ts: post-visible chat journal failures recover the exact chat in the live service
#[test]
fn post_visible_chat_journal_failures_recover_the_exact_chat_in_the_live_service() {
    let owner = make_bot("bot:chat-live-recovery");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.st.lock().unwrap().fail_journal_once_after = Some(("checkpoint".into(), BotLifecycleStage::ChatCommitted));
    app.service.initialize().unwrap();
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    assert_eq!(chat.bot_id.as_deref(), Some(owner.id.as_str()));
    assert_eq!(app.st.lock().unwrap().chats.len(), 1);
    assert!(app.st.lock().unwrap().pending.is_empty());
}

/// ts: Custom Bot chats atomically derive their exact bound provider and model
#[test]
fn custom_bot_chats_atomically_derive_their_exact_bound_provider_and_model() {
    let owner = make_bot("bot:custom-chat");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    let rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    app.service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            expected_revision: rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(make_custom_sel()),
                vision_model: None,
            },
        })
        .unwrap();
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    assert_eq!(chat.provider_id.as_deref(), Some("provider:exact"));
    assert_eq!(chat.model.as_deref(), Some("model:exact"));
    let reopened = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id,
            provider_id: Some("provider:other".into()),
            model: Some("model:other".into()),
            chat_id: None,
            assert_current: Some(Arc::new(|| Err("stale".into()))),
        })
        .unwrap();
    assert_eq!(reopened.id, chat.id);
}

/// ts: concurrent opens for one Bot converge on one persistent chat
#[test]
fn concurrent_opens_for_one_bot_converge_on_one_persistent_chat() {
    let owner = make_bot("bot:concurrent-open");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    let s1 = app.service.clone();
    let s2 = app.service.clone();
    let id1 = owner.id.clone();
    let id2 = owner.id;
    let t1 = std::thread::spawn(move || {
        s1.create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: id1,
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap()
    });
    let t2 = std::thread::spawn(move || {
        s2.create_chat(&CreateBotChatInput {
            audience_id: "device:b".into(),
            bot_id: id2,
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap()
    });
    assert_eq!(t1.join().unwrap().id, t2.join().unwrap().id);
    assert_eq!(app.st.lock().unwrap().chats.len(), 1);
}

/// ts: an unrecoverable visible commit fences later Bot mutations until restart
#[test]
fn an_unrecoverable_visible_commit_fences_later_bot_mutations_until_restart() {
    let owner = make_bot("bot:poisoned-live-recovery");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    {
        let mut g = app.st.lock().unwrap();
        g.fail_journal_once_after = Some(("checkpoint".into(), BotLifecycleStage::ChatCommitted));
        g.fail_pending_read_after_event = Some("chat:create".into());
    }
    app.service.initialize().unwrap();
    assert!(
        app.service
            .create_chat(&CreateBotChatInput {
                audience_id: "device:a".into(),
                bot_id: owner.id.clone(),
                provider_id: None,
                model: None,
                chat_id: None,
                assert_current: None
            })
            .unwrap_err()
            .to_string()
            .contains("committed but its recovery record could not be finalized")
    );
    assert!(
        app.service
            .create_chat(&CreateBotChatInput {
                audience_id: "device:a".into(),
                bot_id: owner.id,
                provider_id: None,
                model: None,
                chat_id: None,
                assert_current: None
            })
            .unwrap_err()
            .to_string()
            .contains("changes are paused")
    );
}

/// ts: copying a Bot chat reopens the canonical chat without duplication
#[test]
fn copying_a_bot_chat_reopens_the_canonical_chat_without_duplication() {
    let owner = make_bot("bot:copy-canonical");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    let src = app.seed_chat("chat:source-live", &owner.id, 1, 0);
    let copy = app.service.copy_chat(&owner.id, &src.id).unwrap();
    assert_eq!(copy.id, src.id);
    assert_eq!(app.st.lock().unwrap().chats.len(), 1);
    assert!(app.st.lock().unwrap().pending.is_empty());
}

/// ts: new Bot chats publish policy before chat and later copies reopen it
#[test]
fn new_bot_chats_publish_policy_before_chat_and_later_copies_reopen_it() {
    let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: "bot:one".into(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    assert!(chat.messages.is_empty());
    let ev = app.st.lock().unwrap().events.clone();
    assert!(
        ev.iter().position(|e| e == "chat-policy:create").unwrap()
            < ev.iter().position(|e| e == "chat:create").unwrap()
    );
    app.st.lock().unwrap().events.clear();
    let copy = app.service.copy_chat("bot:one", &chat.id).unwrap();
    assert_eq!(copy.id, chat.id);
    assert!(app.st.lock().unwrap().events.is_empty());
}

/// ts: initialization gives legacy Bot chats inherited policy without moving history
#[test]
fn initialization_gives_legacy_bot_chats_inherited_policy_without_moving_history() {
    let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
    app.st.lock().unwrap().chats.insert(
        "chat:legacy".into(),
        AppChat {
            id: "chat:legacy".into(),
            title: "Legacy".into(),
            workspace_id: Some("old-visible-workspace".into()),
            bot_id: Some("bot:one".into()),
            provider_id: None,
            model: None,
            created_at: 1,
            updated_at: 1,
            messages: vec![AppChatMessage {
                id: "m1".into(),
                role: "user".into(),
                content: "Keep me".into(),
                created_at: 1,
            }],
        },
    );
    app.service.initialize().unwrap();
    assert_eq!(app.st.lock().unwrap().chat_policies.get("chat:legacy").unwrap().mode, "inherit");
    assert_eq!(
        app.st.lock().unwrap().chats.get("chat:legacy").unwrap().workspace_id.as_deref(),
        Some("old-visible-workspace")
    );
    assert_eq!(app.st.lock().unwrap().chats["chat:legacy"].messages[0].content, "Keep me");
    let copy = app.service.copy_chat("bot:one", "chat:legacy").unwrap();
    assert_eq!((copy.id.as_str(), copy.workspace_id.as_deref()), ("chat:legacy", Some("old-visible-workspace")));
    assert_eq!(copy.messages[0].content, "Keep me");
    let policies = app.st.lock().unwrap().chat_policies.len();
    let restarted = AppFixture::build_service(&app.ports, false, false, None, None, None, None, None, None);
    restarted.initialize().unwrap();
    assert_eq!(app.st.lock().unwrap().chat_policies.len(), policies);
}

/// ts: a stale chat owner prevents visible create and compensates its pending policy
#[test]
fn a_stale_chat_owner_prevents_visible_create_and_compensates_its_pending_policy() {
    let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
    app.service.initialize().unwrap();
    assert!(
        app.service
            .create_chat(&CreateBotChatInput {
                audience_id: "device:a".into(),
                bot_id: "bot:one".into(),
                provider_id: None,
                model: None,
                chat_id: None,
                assert_current: Some(Arc::new(|| Err("owner stale".into()))),
            })
            .unwrap_err()
            .to_string()
            .contains("owner stale")
    );
    assert!(app.st.lock().unwrap().chats.is_empty());
    assert!(app.st.lock().unwrap().chat_policies.is_empty());
    assert!(app.st.lock().unwrap().pending.is_empty());
}

/// ts: failed identity creation rolls back only uncommitted policy and empty home
#[test]
fn failed_identity_creation_rolls_back_only_uncommitted_policy_and_empty_home() {
    let app = AppFixture::new(vec![], false, false);
    app.st.lock().unwrap().fail_identity_create = true;
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();
    assert!(
        app.service
            .create_bot(CreateBotApplicationInput {
                audience_id: "device:a".into(),
                bot_id: None,
                bot: make_create_input("Planner"),
                preset_id: None,
                source: None,
                access: None,
                grant_full_web_search: false
            })
            .unwrap_err()
            .to_string()
            .contains("identity failed")
    );
    let g = app.st.lock().unwrap();
    assert!(g.bots.is_empty() && g.policies.is_empty() && g.homes.is_empty() && g.pending.is_empty());
    assert!(g.events.ends_with(&["policy:rollback".into(), "home:rollback".into(), "journal:rollback".into()]));
}

/// ts: startup reconciliation finishes a visible identity without creating a duplicate home
#[test]
fn startup_reconciliation_finishes_a_visible_identity_without_creating_a_duplicate_home() {
    let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
    {
        let mut g = app.st.lock().unwrap();
        let p = g.next_bot_policy("bot:one");
        g.policies.insert("bot:one".into(), p);
        g.pending.insert(
            "operation:pending".into(),
            BotLifecycleOperation {
                operation_id: "operation:pending".into(),
                kind: BotLifecycleKind::CreateBot,
                bot_id: "bot:one".into(),
                subject: BotLifecycleSubject::CreateBot { workspace_id: WORKSPACE_ID.into(), workspace_created_at: 1 },
                stage: BotLifecycleStage::PolicyCommitted,
                started_at: 1,
                updated_at: 2,
            },
        );
    }
    app.service.initialize().unwrap();
    let g = app.st.lock().unwrap();
    assert_eq!(g.bots.len(), 1);
    assert_eq!(g.homes.len(), 1);
    assert!(g.pending.is_empty());
    assert!(!g.events.contains(&"identity:create".to_owned()));
}

/// ts: startup reconciliation is idempotent at every Bot-create checkpoint
#[test]
fn startup_reconciliation_is_idempotent_at_every_bot_create_checkpoint() {
    for (stage, has_home, has_policy) in [
        (BotLifecycleStage::Prepared, false, false),
        (BotLifecycleStage::Prepared, true, false),
        (BotLifecycleStage::WorkspaceProvisioned, true, false),
        (BotLifecycleStage::PolicyCommitted, true, true),
    ] {
        let app = AppFixture::new(vec![], false, false);
        {
            let mut g = app.st.lock().unwrap();
            g.pending.insert(
                "op:p".into(),
                BotLifecycleOperation {
                    operation_id: "op:p".into(),
                    kind: BotLifecycleKind::CreateBot,
                    bot_id: "bot:pending".into(),
                    subject: BotLifecycleSubject::CreateBot {
                        workspace_id: WORKSPACE_ID.into(),
                        workspace_created_at: 1,
                    },
                    stage,
                    started_at: 1,
                    updated_at: 2,
                },
            );
            if has_home {
                g.homes.insert(
                    "bot:pending".into(),
                    BotManagedWorkspaceHandle {
                        bot_id: "bot:pending".into(),
                        workspace_id: WORKSPACE_ID.into(),
                        created_at: 1,
                    },
                );
            }
            if has_policy {
                let p = g.next_bot_policy("bot:pending");
                g.policies.insert("bot:pending".into(), p);
            }
        }
        app.service.initialize().unwrap();
        let g = app.st.lock().unwrap();
        assert!(g.pending.is_empty() && g.homes.is_empty() && g.policies.is_empty() && g.bots.is_empty());
    }
    // IdentityCommitted rolls forward
    let app = AppFixture::new(vec![make_bot("bot:committed")], false, false);
    {
        let mut g = app.st.lock().unwrap();
        g.homes.insert(
            "bot:committed".into(),
            BotManagedWorkspaceHandle {
                bot_id: "bot:committed".into(),
                workspace_id: WORKSPACE_ID.into(),
                created_at: 1,
            },
        );
        let p = g.next_bot_policy("bot:committed");
        g.policies.insert("bot:committed".into(), p);
        g.pending.insert(
            "op:c".into(),
            BotLifecycleOperation {
                operation_id: "op:c".into(),
                kind: BotLifecycleKind::CreateBot,
                bot_id: "bot:committed".into(),
                subject: BotLifecycleSubject::CreateBot { workspace_id: WORKSPACE_ID.into(), workspace_created_at: 1 },
                stage: BotLifecycleStage::IdentityCommitted,
                started_at: 1,
                updated_at: 2,
            },
        );
    }
    app.service.initialize().unwrap();
    let g = app.st.lock().unwrap();
    assert!(g.pending.is_empty() && g.homes.len() == 1 && g.policies.len() == 1 && g.bots.len() == 1);
}

/// ts: Custom access is privately bound before it is committed
#[test]
fn custom_access_is_privately_bound_before_it_is_committed() {
    let app = AppFixture::new(vec![], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().events.clear();
    app.service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("Planner"),
            preset_id: None,
            source: None,
            grant_full_web_search: false,
            access: Some(AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(make_custom_sel()),
                vision_model: None,
            }),
        })
        .unwrap();
    let ev = &app.st.lock().unwrap().events;
    assert!(
        ev.iter().position(|e| e == "catalog:bind-custom").unwrap()
            < ev.iter().position(|e| e == "policy:create:bound").unwrap()
    );
}

/// ts: Bot creation re-bases a stale client catalog revision onto the current snapshot
#[test]
fn bot_creation_re_bases_a_stale_client_catalog_revision_onto_the_current_snapshot() {
    let app = AppFixture::new(vec![], false, false);
    app.st.lock().unwrap().catalog_revision_plan = VecDeque::from(["catalog:churned".into()]);
    app.service.initialize().unwrap();
    app.service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("Planner"),
            preset_id: None,
            source: None,
            grant_full_web_search: false,
            access: Some(AppBotAccessUpdate {
                access_mode: "custom".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: Some(make_custom_sel()),
                vision_model: None,
            }),
        })
        .unwrap();
    let g = app.st.lock().unwrap();
    assert_eq!(g.bind_catalog_revisions.last().map(String::as_str), Some("catalog:churned"));
    assert_eq!(g.policy_catalog_revisions.last().map(String::as_str), Some("catalog:churned"));
}

/// ts: capability catalog retains a private binding but returns only the safe public projection
#[test]
fn capability_catalog_retains_a_private_binding_but_returns_only_the_safe_public_projection() {
    let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().bot_bindings.insert(
        "bot:one".into(),
        AppBotBinding {
            version: 1,
            source_provider_id: "p".into(),
            source_model_id: "m".into(),
            file_scopes: vec![],
            connections: vec![],
            extra: Some(json!({ "privatePath": "/must/not/escape" })),
        },
    );
    app.st.lock().unwrap().events.clear();
    let res = app.service.capability_catalog("device:a", Some("bot:one")).unwrap();
    assert_eq!(res.revision, CATALOG_REVISION);
    assert!(!serde_json::to_string(&res).unwrap().contains("must/not/escape"));
    assert_eq!(app.st.lock().unwrap().events, vec!["catalog:retained-binding"]);
}

/// ts: model thinking levels resolve only the named picker model, by its source ids, and answer null when it is unknown or unreadable
#[test]
fn model_thinking_levels_resolve_only_the_named_picker_model_by_its_source_ids_and_answer_null_when_it_is_unknown_or_unreadable()
 {
    let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let a_c = asked.clone();
    let fail = Arc::new(AtomicBool::new(false));
    let f_c = fail.clone();
    let svc = AppFixture::build_service(
        &app.ports,
        false,
        false,
        Some(Arc::new(move |p, m| {
            if f_c.load(Ordering::SeqCst) {
                return Err("Saved model metadata is unavailable.".into());
            }
            a_c.lock().unwrap().push(format!("{p}/{m}"));
            Ok(vec!["low".into(), "high".into(), "max".into()])
        })),
        None,
        None,
        None,
        None,
        None,
    );
    svc.initialize().unwrap();
    let cat = svc.capability_catalog("device:a", Some("bot:one")).unwrap();
    let pid = &cat.providers[0].id;
    let mid = &cat.providers[0].models[0].id;
    assert_eq!(
        svc.model_thinking_levels("device:a", Some("bot:one"), pid, mid).unwrap(),
        Some(vec!["low".into(), "high".into(), "max".into()])
    );
    assert_eq!(*asked.lock().unwrap(), vec!["provider:exact/model:exact"]);
    assert_eq!(svc.model_thinking_levels("device:a", Some("bot:one"), pid, "provider:exact").unwrap(), None);
    assert_eq!(svc.model_thinking_levels("device:a", Some("bot:one"), "missing", mid).unwrap(), None);
    assert_eq!(asked.lock().unwrap().len(), 1);
    fail.store(true, Ordering::SeqCst);
    assert_eq!(svc.model_thinking_levels("device:a", Some("bot:one"), pid, mid).unwrap(), None);
    assert!(
        svc.model_thinking_levels("device:a", Some("bot:gone"), pid, mid)
            .unwrap_err()
            .to_string()
            .contains("no longer available")
    );
}

/// ts: Bot and chat access catalogs are scoped to their owning Bot while create is targetless
#[test]
fn bot_and_chat_access_catalogs_are_scoped_to_their_owning_bot_while_create_is_targetless() {
    let owner = make_bot("bot:scope");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    app.st.lock().unwrap().catalog_targets.clear();
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    {
        let mut g = app.st.lock().unwrap();
        g.chats.get_mut(&chat.id).unwrap().provider_id = Some("provider:late".into());
        g.chats.get_mut(&chat.id).unwrap().model = Some("model:late".into());
    }
    let cp_rev = app.st.lock().unwrap().chat_policies.get(&chat.id).unwrap().revision.clone();
    let bp_rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    app.service
        .update_chat_access(
            "device:a",
            &owner.id,
            &chat.id,
            &cp_rev,
            &AppChatAccessUpdate {
                mode: "inherit".into(),
                catalog_revision: CATALOG_REVISION.into(),
                expected_bot_policy_revision: bp_rev,
                custom: None,
            },
        )
        .unwrap();
    assert_eq!(
        app.st.lock().unwrap().catalog_retained_providers.last().unwrap(),
        &vec![AppRetainedProvider { source_provider_id: "provider:late".into(), source_model_id: "model:late".into() }]
    );
    app.service
        .create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: None,
            bot: make_create_input("New"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .unwrap();
    assert_eq!(app.st.lock().unwrap().catalog_targets, vec![Some(owner.id.clone()), Some(owner.id), None]);
}

/// ts: legacy duplicate Bot chats keep the newest canonical and older history read-only
#[test]
fn legacy_duplicate_bot_chats_keep_the_newest_canonical_and_older_history_read_only() {
    let owner = make_bot("bot:legacy-duplicates");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    let older = app.seed_chat("chat:older", &owner.id, 20, 1);
    let newest = app.seed_chat("chat:newest", &owner.id, 30, 1);
    assert_eq!(app.service.get_canonical_chat(&owner.id).unwrap().unwrap().id, newest.id);
    assert_eq!(
        app.service
            .create_chat(&CreateBotChatInput {
                audience_id: "device:a".into(),
                bot_id: owner.id.clone(),
                provider_id: Some("ignored".into()),
                model: Some("ignored".into()),
                chat_id: None,
                assert_current: None
            })
            .unwrap()
            .id,
        newest.id
    );
    assert!(app.service.authorize_retained_chat("device:a", &owner.id, &older.id, "read"));
    assert!(!app.service.authorize_retained_chat("device:a", &owner.id, &older.id, "write"));
    let cp_rev = app.st.lock().unwrap().chat_policies.get(&older.id).unwrap().revision.clone();
    let bp_rev = app.st.lock().unwrap().policies.get(&owner.id).unwrap().revision.clone();
    assert!(matches!(
        app.service.update_chat_access(
            "device:a",
            &owner.id,
            &older.id,
            &cp_rev,
            &AppChatAccessUpdate {
                mode: "inherit".into(),
                catalog_revision: CATALOG_REVISION.into(),
                expected_bot_policy_revision: bp_rev,
                custom: None
            }
        ),
        Err(BotApplicationError::HistoricalChatReadOnly)
    ));
    assert!(matches!(app.service.delete_chat(&owner.id, &older.id), Err(BotApplicationError::HistoricalChatReadOnly)));
    assert!(matches!(app.service.delete_chat(&owner.id, &newest.id), Err(BotApplicationError::PersistentChatDeletion)));
}

/// ts: retained Bot authorization admits active writes and refuses unknown chats
#[test]
fn retained_bot_authorization_admits_active_writes_and_refuses_unknown_chats() {
    let owner = make_bot("bot:retained");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    let chat = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    app.st.lock().unwrap().events.clear();
    assert!(app.service.authorize_retained_chat("device:a", &owner.id, &chat.id, "read"));
    assert!(app.service.authorize_retained_chat("device:a", &owner.id, &chat.id, "write"));
    assert!(app.st.lock().unwrap().events.contains(&"policy:admit".to_owned()));
    assert!(app.st.lock().unwrap().events.contains(&"policy:release".to_owned()));
    assert!(!app.service.authorize_retained_chat("device:a", &owner.id, "chat:missing", "read"));
}

/// ts: a Bot's persistent chat cannot be deleted independently
#[test]
fn a_bots_persistent_chat_cannot_be_deleted_independently() {
    let owner = make_bot("bot:persistent-chat");
    let app = AppFixture::new(vec![owner.clone()], false, false);
    app.service.initialize().unwrap();
    let backing = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: owner.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    app.st.lock().unwrap().events.clear();
    assert!(matches!(
        app.service.delete_chat(&owner.id, &backing.id),
        Err(BotApplicationError::PersistentChatDeletion)
    ));
    {
        let g = app.st.lock().unwrap();
        assert!(g.chats.contains_key(&backing.id) && g.chat_policies.contains_key(&backing.id));
        assert!(g.pending.is_empty() && !g.events.iter().any(|event| event == "chat:remove"));
    }
    let restarted = AppFixture::build_service(&app.ports, false, false, None, None, None, None, None, None);
    restarted.initialize().unwrap();
    let listed = restarted.list_chats(&owner.id).unwrap();
    assert_eq!(listed.iter().filter(|chat| chat.id == backing.id).count(), 1);
}

/// ts: delete-chat recovery is idempotent at every durable checkpoint
#[test]
fn delete_chat_recovery_is_idempotent_at_every_durable_checkpoint() {
    for stage in [
        BotLifecycleStage::Prepared,
        BotLifecycleStage::AuthorityFenced,
        BotLifecycleStage::ChatDeleted,
        BotLifecycleStage::PolicyRemoved,
    ] {
        let app = AppFixture::new(vec![make_bot("bot:one")], false, false);
        app.st.lock().unwrap().pending.insert(
            "op:del".into(),
            BotLifecycleOperation {
                operation_id: "op:del".into(),
                kind: BotLifecycleKind::DeleteChat,
                bot_id: "bot:one".into(),
                subject: BotLifecycleSubject::DeleteChat { chat_id: "chat:one".into() },
                stage,
                started_at: 1,
                updated_at: 2,
            },
        );
        if matches!(stage, BotLifecycleStage::Prepared | BotLifecycleStage::AuthorityFenced) {
            app.seed_chat("chat:one", "bot:one", 1, 0);
        }
        if stage != BotLifecycleStage::PolicyRemoved {
            app.st.lock().unwrap().chat_policies.insert(
                "chat:one".into(),
                AppChatAccessView {
                    bot_id: "bot:one".into(),
                    chat_id: "chat:one".into(),
                    mode: "inherit".into(),
                    revision: "r:1".into(),
                    bot_policy_revision: "b:1".into(),
                    summary: "Full".into(),
                    custom: None,
                },
            );
        }
        app.service.initialize().unwrap();
        let g = app.st.lock().unwrap();
        assert!(g.pending.is_empty() && !g.chats.contains_key("chat:one") && !g.chat_policies.contains_key("chat:one"));
    }
}

/// ts: disabled Full Bot catalog retains only its own saved chat-reduction skill IDs as presentation tombstones
#[test]
fn disabled_full_bot_catalog_retains_only_its_own_saved_chat_reduction_skill_ids_as_presentation_tombstones() {
    let app = AppFixture::new(vec![make_bot("bot:one"), make_bot("bot:other")], false, false);
    app.service.initialize().unwrap();
    let own = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: "bot:one".into(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    let other = app
        .service
        .create_chat(&CreateBotChatInput {
            audience_id: "device:a".into(),
            bot_id: "bot:other".into(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    {
        let mut g = app.st.lock().unwrap();
        for (cid, sid) in [(&own.id, "skill:saved"), (&other.id, "skill:other-bot")] {
            let cp = g.chat_policies.get_mut(cid).unwrap();
            cp.mode = "custom".into();
            let mut sel = make_custom_sel();
            sel.skill_ids = vec![sid.into()];
            cp.custom = Some(sel);
        }
        g.skills_enabled = Some(false);
    }
    let res = app.service.capability_catalog("device:a", Some("bot:one")).unwrap();
    assert_eq!(res.skills_enabled, Some(false));
    assert_eq!(
        res.skills,
        vec![BotCapabilityOption {
            id: "skill:saved".into(),
            label: "Saved skill".into(),
            description: None,
            available: false
        }]
    );
    assert!(app.service.capability_catalog("device:a", None).unwrap().skills.is_empty());
}

/// ts: a created Bot counts once with its preset and how many there are, and a failed one counts nothing
#[test]
fn a_created_bot_counts_once_with_its_preset_and_how_many_there_are_and_a_failed_one_counts_nothing() {
    let sent = Arc::new((Mutex::new(Vec::<AppBotCreatedEvent>::new()), Condvar::new()));
    let s1 = sent.clone();
    let app = AppFixture::new(vec![], false, false);
    let svc = AppFixture::build_service(
        &app.ports,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        Some(Arc::new(move || {
            let s = s1.clone();
            Arc::new(move |ev| {
                s.0.lock().unwrap().push(ev);
                s.1.notify_all();
            })
        })),
    );
    let wait_sent = |sent: &Arc<(Mutex<Vec<AppBotCreatedEvent>>, Condvar)>| {
        let mut g = sent.0.lock().unwrap();
        let (g2, _) = sent.1.wait_timeout_while(g, std::time::Duration::from_secs(5), |v| v.is_empty()).unwrap();
        g = g2;
        g.clone()
    };
    svc.initialize().unwrap();
    svc.create_bot(CreateBotApplicationInput {
        audience_id: "device:a".into(),
        bot_id: None,
        bot: make_create_input("Planner"),
        preset_id: Some("unknown-preset".into()),
        source: None,
        access: None,
        grant_full_web_search: false,
    })
    .unwrap();
    assert_eq!(
        wait_sent(&sent),
        vec![AppBotCreatedEvent { preset_id: "custom".into(), bot_count: "1".into(), source: None }]
    );

    sent.0.lock().unwrap().clear();
    svc.create_bot(CreateBotApplicationInput {
        audience_id: "device:a".into(),
        bot_id: Some("bot:shipped".into()),
        bot: make_create_input("Shipped"),
        preset_id: Some("chief-of-staff".into()),
        source: Some("template".into()),
        access: None,
        grant_full_web_search: false,
    })
    .unwrap();
    let second = wait_sent(&sent);
    assert_eq!(second[0].preset_id, "chief-of-staff");
    assert_eq!(second[0].source.as_deref(), Some("template"));

    sent.0.lock().unwrap().clear();
    app.st.lock().unwrap().fail_identity_create = true;
    assert!(
        svc.create_bot(CreateBotApplicationInput {
            audience_id: "device:a".into(),
            bot_id: Some("bot:fail".into()),
            bot: make_create_input("Fail"),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .is_err()
    );
    assert!(sent.0.lock().unwrap().is_empty());
}

/// ts: access changes notify allowed-list readers only after successful saves and unsubscribe cleanly
#[test]
fn access_changes_notify_allowed_list_readers_only_after_successful_saves_and_unsubscribe_cleanly() {
    let (app, input) = AppFixture::folder_setup(vec![]);
    let observed = Arc::new(Mutex::new(Vec::<String>::new()));
    let o_c = observed.clone();
    let unsub = app.service.on_access_change(Arc::new(move |bid| o_c.lock().unwrap().push(bid.to_owned())));
    let unsub_bad = app.service.on_access_change(Arc::new(|_| panic!("window closed")));
    app.service.grant_bot_folder(input.clone(), None).unwrap();
    assert_eq!(*observed.lock().unwrap(), vec!["bot:folder"]);
    let root_id = app.st.lock().unwrap().approved_roots[0].id.clone();
    assert!(app.service.revoke_bot_folder("device:a", "bot:folder", &root_id).unwrap());
    assert_eq!(observed.lock().unwrap().len(), 2);
    assert!(!app.service.revoke_bot_folder("device:a", "bot:folder", &root_id).unwrap());
    assert_eq!(observed.lock().unwrap().len(), 2);
    assert!(
        app.service
            .update_bot_access(&UpdateBotAccessInput {
                audience_id: "device:a".into(),
                bot_id: "bot:folder".into(),
                expected_revision: input.expected_revision,
                refuse_drifted_grants: None,
                no_wider_than_full: false,
                access: AppBotAccessUpdate {
                    access_mode: "full".into(),
                    catalog_revision: CATALOG_REVISION.into(),
                    confirmed_foreground: Some(true),
                    web_search_enabled: None,
                    provider_id: None,
                    model_id: None,
                    custom: None,
                    vision_model: None
                },
            })
            .is_err()
    );
    assert_eq!(observed.lock().unwrap().len(), 2);
    unsub();
    unsub_bad();
    let cur_rev = app.st.lock().unwrap().policies.get("bot:folder").unwrap().revision.clone();
    app.service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: "device:a".into(),
            bot_id: "bot:folder".into(),
            expected_revision: cur_rev,
            refuse_drifted_grants: None,
            no_wider_than_full: false,
            access: AppBotAccessUpdate {
                access_mode: "full".into(),
                catalog_revision: CATALOG_REVISION.into(),
                confirmed_foreground: Some(true),
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                custom: None,
                vision_model: None,
            },
        })
        .unwrap();
    assert_eq!(observed.lock().unwrap().len(), 2);
}

/// ts: folder recovery completes an interrupted delete without blocking surviving Bots (${deleting})
#[test]
fn folder_recovery_completes_an_interrupted_delete_without_blocking_surviving_bots() {
    for deleting in ["grant owner", "another Bot", "binding disappears"] {
        let other = make_bot("bot:other");
        let (app, input) = AppFixture::folder_setup(vec![other.clone()]);
        let meta = fs::metadata(&app.folder_path).unwrap();
        let root = ApprovedFolderRoot {
            id: "root-del-1".into(),
            folder_path: input.folder_path.clone(),
            label: "Taxes".into(),
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
            created_at: 1,
            bots_only: true,
            operation_id: Some(input.operation_id.clone()),
        };
        app.st.lock().unwrap().approved_roots.push(root.clone());
        app.ports
            .journal()
            .put(BotFolderGrantRecord {
                input: input.clone(),
                root_id: root.id.clone(),
                owns_root: true,
                state: "pending".into(),
                option_id: None,
                result_revision: None,
            })
            .unwrap();
        let deleted_id = if deleting == "grant owner" { "bot:folder" } else { "bot:other" };
        let survivor_id = if deleted_id == "bot:folder" { "bot:other" } else { "bot:folder" };
        if deleting == "binding disappears" {
            let p = app.st.lock().unwrap().policies.get("bot:folder").unwrap().clone();
            app.st
                .lock()
                .unwrap()
                .policies
                .insert("bot:other".into(), AppBotAccessView { bot_id: "bot:other".into(), ..p });
            let del = deleted_id.to_owned();
            app.st.lock().unwrap().on_get_bot_binding_hook = Some(Arc::new(move |id, g| {
                if id == del {
                    g.policies.remove(id);
                    g.authority_statuses.remove(id);
                    return Err(BotApplicationError::CapabilityUnavailable("binding removed after policy read".into()));
                }
                Ok(())
            }));
        } else {
            let mut g = app.st.lock().unwrap();
            g.homes.remove(deleted_id);
            g.policies.remove(deleted_id);
            g.authority_statuses.remove(deleted_id);
        }
        app.st.lock().unwrap().pending.insert(
            "delete-in-progress".into(),
            BotLifecycleOperation {
                operation_id: "delete-in-progress".into(),
                kind: BotLifecycleKind::DeleteBot,
                bot_id: deleted_id.into(),
                subject: BotLifecycleSubject::Empty {},
                stage: BotLifecycleStage::Prepared,
                started_at: 1,
                updated_at: 1,
            },
        );
        let restarted = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
        restarted.initialize().unwrap();
        assert_eq!(restarted.list().unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>(), vec![survivor_id]);
        assert!(app.st.lock().unwrap().pending.is_empty());
        assert_eq!(app.ports.journal().list().unwrap()[0].state, "rolled_back");
        assert!(app.st.lock().unwrap().approved_roots.is_empty());
        assert_eq!(app.st.lock().unwrap().folder_removes, 1);
        assert!(app.folder_path.is_dir());
    }
}

/// ts: folder recovery preserves its fail-closed fence for ${failure} errors
#[test]
fn folder_recovery_preserves_its_fail_closed_fence_for_errors() {
    for failure in ["disk read", "named impostor"] {
        let (app, input) = AppFixture::folder_setup(vec![]);
        let meta = fs::metadata(&app.folder_path).unwrap();
        let root = ApprovedFolderRoot {
            id: "root-fence-1".into(),
            folder_path: input.folder_path.clone(),
            label: "Taxes".into(),
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
            created_at: 1,
            bots_only: true,
            operation_id: Some(input.operation_id.clone()),
        };
        app.st.lock().unwrap().approved_roots.push(root.clone());
        app.ports
            .journal()
            .put(BotFolderGrantRecord {
                input,
                root_id: root.id.clone(),
                owns_root: true,
                state: "pending".into(),
                option_id: None,
                result_revision: None,
            })
            .unwrap();
        app.st.lock().unwrap().fail_get_bot_policy_err =
            Some(BotApplicationError::Other(format!("capability storage read failed ({failure})")));
        let svc1 = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
        assert!(svc1.initialize().unwrap_err().to_string().contains("capability storage read failed"));
        let svc2 = AppFixture::build_service(&app.ports, true, false, None, None, None, None, None, None);
        assert!(svc2.initialize().unwrap_err().to_string().contains("capability storage read failed"));
        assert_eq!(app.st.lock().unwrap().approved_roots[0].id, root.id);
        assert_eq!(app.st.lock().unwrap().folder_removes, 0);
    }
}

/// ts: uncertain folder publication keeps its root and recovery fence until the real checkpoint rolls forward
#[test]
fn uncertain_folder_publication_keeps_its_root_and_recovery_fence_until_the_real_checkpoint_rolls_forward() {
    use aiden_bots::application_service::BotCapabilityStoreAppPort;
    use aiden_bots::capability::bindings::{
        BindBotCustomSelectionInput, bind_bot_custom_selection, create_bot_capability_opaque_id_mint,
        reconcile_bound_bot_custom_selection,
    };
    use aiden_bots::capability::catalog_core::{
        BotCapabilityInventory, BotFileScopeInventory, BotProviderInventory, BotProviderModelInventory,
        BotShellInventory, build_bot_capability_catalog_snapshot,
    };
    use aiden_bots::capability::contracts::{
        BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
    };
    use aiden_bots::capability::errors::BotCapabilityUnavailableError;
    use aiden_bots::capability::shared::BotNoticeStatus;
    use aiden_bots::capability::state_checkpoint::{
        BotCapabilityInitialBootstrapDisposition, BotCapabilityStateCheckpointOptions,
        create_bot_capability_state_checkpoint,
    };
    use aiden_bots::capability::store::{
        BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateBotPolicyInput, create_bot_capability_store,
    };
    use aiden_bots::capability_key_store::{BotCapabilityOpaqueKeyStore, BotCapabilityOpaqueKeyStoreOptions};
    use aiden_bots::capability_lease::BotCapabilityLeaseRegistry;
    use sha2::{Digest, Sha256};

    struct TestAnchor {
        value: Mutex<Option<String>>,
        fail_next: Mutex<bool>,
    }
    impl BotCapabilityRollbackAnchor for TestAnchor {
        fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
            Ok(self.value.lock().unwrap().clone())
        }
        fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
            let mut guard = self.value.lock().unwrap();
            assert_eq!(guard.as_deref(), expected);
            let mut fail = self.fail_next.lock().unwrap();
            if *fail {
                *fail = false;
                return Err(BotCapabilityUnavailableError::with_message("Keychain anchor write failed"));
            }
            *guard = Some(value.to_owned());
            Ok(())
        }
    }

    struct TestMarker {
        value: Mutex<Option<BotCapabilityBootstrapMarkerState>>,
    }
    impl BotCapabilityBootstrapMarker for TestMarker {
        fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
            Ok(self.value.lock().unwrap().clone())
        }
        fn store(
            &self,
            next: &BotCapabilityBootstrapMarkerState,
            expected: Option<&BotCapabilityBootstrapMarkerState>,
        ) -> Result<(), BotCapabilityUnavailableError> {
            let mut guard = self.value.lock().unwrap();
            assert_eq!(guard.as_ref(), expected);
            *guard = Some(next.clone());
            Ok(())
        }
    }

    struct RealCatalogPort {
        st: Arc<Mutex<FixtureState>>,
        key: [u8; 32],
    }
    impl RealCatalogPort {
        fn build_snapshot(&self) -> Result<AppCatalogSnapshot, BotApplicationError> {
            let hash = |value: &str| -> String {
                let mut h = Sha256::new();
                h.update(value.as_bytes());
                h.finalize().iter().map(|b| format!("{b:02x}")).collect()
            };
            let mint = create_bot_capability_opaque_id_mint(&self.key)
                .map_err(|e| BotApplicationError::Other(e.to_string()))?;
            let roots = self.st.lock().unwrap().approved_roots.clone();
            let mut file_scopes = vec![
                BotFileScopeInventory {
                    source_id: "home".into(),
                    label: "Bot folder".into(),
                    description: None,
                    available: true,
                    kind: "bot_home".into(),
                    scope_fingerprint: hash("home"),
                },
                BotFileScopeInventory {
                    source_id: "mac".into(),
                    label: "This Mac".into(),
                    description: None,
                    available: true,
                    kind: "full_mac".into(),
                    scope_fingerprint: hash("mac"),
                },
            ];
            for root in roots {
                file_scopes.push(BotFileScopeInventory {
                    source_id: root.id,
                    label: root.label,
                    description: None,
                    available: true,
                    kind: "approved_location".into(),
                    scope_fingerprint: hash(&root.folder_path),
                });
            }
            let inventory = BotCapabilityInventory {
                providers: vec![BotProviderInventory {
                    source_id: "provider".into(),
                    label: "Provider".into(),
                    available: true,
                    connection_fingerprint: hash("provider"),
                    models: vec![BotProviderModelInventory {
                        source_id: "model".into(),
                        label: "Model".into(),
                        available: true,
                        supports_images: None,
                        model_fingerprint: hash("model"),
                    }],
                }],
                file_scopes,
                shell: BotShellInventory { available: false, shell_fingerprint: hash("shell") },
                connections: vec![],
                skills: vec![],
                other_capabilities: vec![],
            };
            let snap = build_bot_capability_catalog_snapshot(&inventory, BotNoticeStatus::Pending, &mint)
                .map_err(|e| BotApplicationError::Other(e.to_string()))?;
            Ok(AppCatalogSnapshot::from_capability_snapshot(snap))
        }
    }
    impl AppCatalogPort for RealCatalogPort {
        fn snapshot(
            &self,
            _audience_id: &str,
            _bot_id: Option<&str>,
            _retained_bindings: &[AppBotBinding],
            _retained_providers: &[AppRetainedProvider],
        ) -> Result<AppCatalogSnapshot, BotApplicationError> {
            self.build_snapshot()
        }
        fn snapshot_for_runtime(
            &self,
            _bot_id: Option<&str>,
            _retained_bindings: &[AppBotBinding],
            _retained_providers: &[AppRetainedProvider],
        ) -> Result<AppCatalogSnapshot, BotApplicationError> {
            self.build_snapshot()
        }
        fn bind_custom(
            &self,
            _audience_id: &str,
            _bot_id: Option<&str>,
            selection: &BotCustomSelection,
            catalog_revision: &str,
            snapshot: &AppCatalogSnapshot,
        ) -> Result<AppBotBinding, BotApplicationError> {
            let full = snapshot.full_snapshot.as_ref().expect("full_snapshot");
            let sel_json = serde_json::to_value(selection).map_err(|e| BotApplicationError::Other(e.to_string()))?;
            let bound = bind_bot_custom_selection(&BindBotCustomSelectionInput {
                selection: &sel_json,
                catalog_revision,
                snapshot: full,
                retained_binding: None,
            })
            .map_err(|e| BotApplicationError::Other(e.to_string()))?;
            AppBotBinding::from_bound(&bound)
        }
        fn reconcile(
            &self,
            binding: &AppBotBinding,
            _audience_id: &str,
            _bot_id: &str,
            snapshot: &AppCatalogSnapshot,
        ) -> Result<String, BotApplicationError> {
            let full = snapshot.full_snapshot.as_ref().expect("full_snapshot");
            let bound = binding.to_bound()?.expect("bound selection");
            let res = reconcile_bound_bot_custom_selection(&bound, full)
                .map_err(|e| BotApplicationError::Other(e.to_string()))?;
            Ok(res.state.as_str().to_owned())
        }
    }

    let (app, mut input) = AppFixture::folder_setup(vec![]);
    let capability_root = app.private_root.join("authority");
    let anchor = Arc::new(TestAnchor { value: Mutex::new(None), fail_next: Mutex::new(false) });
    let marker = Arc::new(TestMarker { value: Mutex::new(None) });
    let open_store = || -> Arc<BotCapabilityStore> {
        let root_a = capability_root.clone();
        let root_b = capability_root.clone();
        let root_c = capability_root.clone();
        let key_store = BotCapabilityOpaqueKeyStore::new(BotCapabilityOpaqueKeyStoreOptions {
            root: Arc::new(move || root_a.clone()),
            random_key: Some(Arc::new(|| vec![31u8; 32])),
        });
        let checkpoint = create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
            root: Arc::new(move || Ok(root_b.clone())),
            key_store,
            anchor: anchor.clone(),
            bootstrap_marker: marker.clone(),
            inspect_initial_bootstrap: Arc::new(|| BotCapabilityInitialBootstrapDisposition::Clean),
            before_head_write: None,
            after_head_write: None,
        });
        Arc::new(create_bot_capability_store(
            BotCapabilityStoreOptions::new(move || root_c.clone())
                .with_leases(Arc::new(BotCapabilityLeaseRegistry::new()))
                .with_checkpoint(checkpoint),
        ))
    };

    let real_catalog = Arc::new(RealCatalogPort { st: app.st.clone(), key: [31u8; 32] });
    let first = open_store();
    first.initialize().unwrap();
    let initial_app_snap = real_catalog.build_snapshot().unwrap();
    let initial = initial_app_snap.full_snapshot.as_ref().unwrap();
    let bot_home_id =
        initial.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap().id.clone();
    let selection = BotCustomSelection {
        provider_id: initial.catalog.providers[0].id.clone(),
        model_id: initial.catalog.providers[0].models[0].id.clone(),
        file_scope_ids: vec![bot_home_id],
        shell_enabled: false,
        connection_ids: vec![],
        skill_ids: vec![],
        other_capability_ids: vec![],
    };
    let sel_json = serde_json::to_value(&selection).unwrap();
    let initial_binding = bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &sel_json,
        catalog_revision: &initial.catalog.revision,
        snapshot: initial,
        retained_binding: None,
    })
    .unwrap();
    let policy = first
        .create_bot_policy(&StoreCreateBotPolicyInput {
            bot_id: "bot:folder",
            catalog: &initial.catalog,
            access: &json!({
                "accessMode": "custom",
                "catalogRevision": initial.catalog.revision,
                "custom": sel_json,
            }),
            binding: Some(&initial_binding),
            model_binding: None,
            vision_model_binding: None,
            assert_current: None,
        })
        .unwrap();

    let build_real_service = |store: Arc<BotCapabilityStore>| {
        let st_c = app.st.clone();
        let st_o = app.st.clone();
        BotApplicationService::new(BotApplicationDeps {
            bot_store: app.ports.clone(),
            chat_store: app.ports.clone(),
            capability_store: Arc::new(BotCapabilityStoreAppPort::new(store)),
            catalog: real_catalog.clone(),
            managed_workspace: app.ports.clone(),
            lifecycle_journal: app.ports.clone(),
            migration_seal: app.ports.clone(),
            mutation_gate: BotMutationGate::new(),
            inventory_leases: None,
            approved_folders: Some(app.ports.clone()),
            model_thinking_levels: None,
            delete_chat_with_effects: None,
            delete_bot_photo: None,
            forget_bot_approval_rules: None,
            delete_bot_browser_profile: None,
            legacy_transcript_wipe: None,
            known_preset_ids: ["chief-of-staff".into()].into_iter().collect(),
            capture_analytics_reporter: None,
            mint_bot_id: Some(Arc::new(|| "bot:new".into())),
            mint_chat_id: Some(Arc::new(move || {
                let mut g = st_c.lock().unwrap();
                g.chat_seq += 1;
                format!("chat:{}", g.chat_seq)
            })),
            mint_operation_id: Some(Arc::new(move || {
                let mut g = st_o.lock().unwrap();
                g.op_seq += 1;
                format!("operation:{}", g.op_seq)
            })),
        })
    };

    let service = build_real_service(first.clone());
    service.initialize().unwrap();
    input.audience_id = "desktop:local".into();
    input.expected_revision = policy.revision.clone();

    *anchor.fail_next.lock().unwrap() = true;
    let err = service.grant_bot_folder(input.clone(), None).unwrap_err();
    assert!(
        matches!(err, BotApplicationError::CapabilityUnavailable(_)),
        "expected CapabilityUnavailable, got {err:?}"
    );

    let records = app.ports.journal().list().unwrap();
    assert_eq!(records[0].state, "pending", "uncertainty cannot be recorded as a rollback");
    let record_root_id = records[0].root_id.clone();
    assert_eq!(app.st.lock().unwrap().approved_roots[0].id, record_root_id);
    assert_eq!(app.st.lock().unwrap().folder_removes, 0);

    let chat_err = service.get_canonical_chat("bot:folder").unwrap_err().to_string();
    assert!(chat_err.contains("paused until Aiden restarts"), "got: {chat_err}");
    let audit_err = first.audit_bot_inventory(&["bot:folder".to_owned()]).unwrap_err().to_string();
    assert!(audit_err.contains("paused after an uncertain commit"), "got: {audit_err}");

    let published: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(capability_root.join("bot-capabilities.json")).unwrap()).unwrap();
    assert!(
        published["policies"][0]["binding"]["fileScopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["sourceId"].as_str() == Some(record_root_id.as_str()))
    );

    let restarted_store = open_store();
    let restarted = build_real_service(restarted_store);
    restarted.initialize().unwrap();
    assert_eq!(app.ports.journal().list().unwrap()[0].state, "committed");
    assert_eq!(app.st.lock().unwrap().approved_roots[0].id, record_root_id);
    assert_eq!(app.st.lock().unwrap().folder_removes, 0);
    assert!(restarted.bot_folder_grant_committed("bot:folder", &input.operation_id).unwrap());
    assert_eq!(restarted.grant_bot_folder(input, None).unwrap(), "already_allowed");
    assert_eq!(app.ports.journal().list().unwrap()[0].root_id, record_root_id);
    assert!(app.folder_path.is_dir());
}

/// ts: Bot count metadata cannot move an earlier action to a new analytics sender
#[test]
fn bot_count_metadata_cannot_move_an_earlier_action_to_a_new_analytics_sender() {
    let previous = Arc::new(Mutex::new(Vec::<AppBotCreatedEvent>::new()));
    let current = Arc::new(Mutex::new(Vec::<AppBotCreatedEvent>::new()));
    let active_sender = Arc::new(Mutex::new(previous.clone()));

    let active_c = active_sender.clone();
    let app = AppFixture::new(vec![], false, false);
    let svc = AppFixture::build_service(
        &app.ports,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        Some(Arc::new(move || {
            let captured = active_c.lock().unwrap().clone();
            Arc::new(move |ev| captured.lock().unwrap().push(ev))
        })),
    );
    svc.initialize().unwrap();
    svc.create_bot(CreateBotApplicationInput {
        audience_id: "device:a".into(),
        bot_id: None,
        bot: make_create_input("Planner"),
        preset_id: None,
        source: None,
        access: None,
        grant_full_web_search: false,
    })
    .unwrap();
    // Immediately replace the active sender; the earlier creation was already bound to `previous`, never `current`!
    *active_sender.lock().unwrap() = current.clone();
    for _ in 0..200 {
        if !previous.lock().unwrap().is_empty() {
            break;
        }
        std::thread::yield_now();
    }
    assert!(current.lock().unwrap().is_empty());
}

/// rust-only: a lost inventory lease found inside the real store's commit stays a lost lease, so the save is retried
#[test]
fn a_lost_lease_inside_the_stores_commit_stays_a_lost_lease() {
    use aiden_bots::application_service::BotCapabilityStoreAppPort;
    use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions};

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || dir.clone())));
    store.initialize().unwrap();
    let port = BotCapabilityStoreAppPort::new(store);
    let catalog = AppFixture::new(vec![], false, false).st.lock().unwrap().build_catalog(false).catalog;
    let access = |model: Option<&str>| AppBotAccessUpdate {
        access_mode: "full".into(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: Some(true),
        web_search_enabled: None,
        provider_id: model.map(|_| catalog.providers[0].id.clone()),
        model_id: model.map(str::to_owned),
        custom: None,
        vision_model: None,
    };
    let calls = AtomicUsize::new(0);
    let lost = || {
        calls.fetch_add(1, Ordering::SeqCst);
        Err(BotApplicationError::InventoryLeaseInvalid("The inventory changed.".into()))
    };
    let refused = port.create_bot_policy("bot:ada", &catalog, &access(None), None, None, &lost).unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the store runs the fence: {refused:?}");
    assert!(matches!(refused, BotApplicationError::InventoryLeaseInvalid(_)), "{refused:?}");
    assert!(port.get_bot_policy("bot:ada").is_err(), "nothing was saved");

    // Without a snapshot a chosen model cannot be bound, so it is refused, never dropped.
    let unbound = port
        .create_bot_policy("bot:ada", &catalog, &access(Some(&catalog.providers[0].models[0].id)), None, None, &|| {
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(unbound, BotApplicationError::CapabilityUnavailable(_)), "{unbound:?}");
    assert!(port.get_bot_policy("bot:ada").is_err());
}

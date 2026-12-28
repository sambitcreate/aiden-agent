//! Opens the Bots of one server over the files the desktop app and the npm CLI use
//! (`createCliBots` in `packages/cli/src/bots.ts:220-451`).

use aiden_bot_runtime::bot_approvals::{BotApprovalsOptions, create_bot_approvals};
use aiden_bots::application_service::{AppChat, AppInventoryLease, AppInventoryLeasePort};

use super::super::deliveries::CliBotDeliveries;
use super::super::*;
use super::authority::{InventoryFiles, ServeBotAuthority, ServeBotAuthorityDeps, forget_old_limits};
use super::inventory::{CliBotInventory, CliBotSkills, blocking_here, cli_bot_catalog};

/// Saving access holds a lease on what this computer offers, as a Bot's work does.
struct SavingLease(Arc<InventoryFiles>);

impl AppInventoryLeasePort for SavingLease {
    fn acquire(&self) -> AppInventoryLease {
        let lease = Arc::new(self.0.lease());
        let held = Arc::clone(&lease);
        AppInventoryLease {
            assert_current: Box::new(move || {
                held.assert_current().map_err(|error| BotApplicationError::InventoryLeaseInvalid(error.to_string()))
            }),
            release: Box::new(move || lease.release()),
        }
    }
}

type AssertChat<'a> = &'a dyn Fn(Option<&AppChat>) -> Result<(), BotApplicationError>;
type RemoveChat = Arc<dyn Fn(&str, AssertChat<'_>) -> Result<(), BotApplicationError> + Send + Sync>;

/// Removes one chat of a deleted Bot: its turn ends first, and its files go before the chat does, so
/// that a deletion cut short finds the chat again (`deleteChatWithEffects`, `bots.ts:405-419`).
fn remove_bot_chat(agent_dir: &Path, chats: Arc<DaemonChats>) -> RemoveChat {
    let agent_dir = agent_dir.to_path_buf();
    let runtime = tokio::runtime::Handle::current();
    Arc::new(move |chat_id, assert_current| {
        let _deleting = chats.deletion.begin_owned(chat_id).map_err(BotApplicationError::Other)?;
        blocking_here(|| {
            runtime.block_on(async {
                chats.cancel_chat(chat_id, "chat_deletion").await;
                chats.wait_for_chat_idle(chat_id).await;
            });
        });
        let store = ChatStoreAdapter::new(Arc::clone(&chats.chat_store));
        let current = aiden_bots::application_service::AppChatStorePort::get(&store, chat_id)?;
        assert_current(current.as_ref())?;
        delete_cli_bot_subagent_history(&agent_dir, chat_id).map_err(BotApplicationError::Other)?;
        chats.remove_session_journal(chat_id).map_err(BotApplicationError::Other)?;
        chats.forget_memory_facts_told(chat_id);
        aiden_bots::application_service::AppChatStorePort::remove(&store, chat_id, assert_current)
    })
}

/// Whether this profile may start to keep Bot access: only when it has no Bots yet, or chats of Bots it knows.
fn initial_bootstrap(bots: &BotStore, chats: &ChatStore) -> BotCapabilityInitialBootstrapDisposition {
    let (Ok(bot_ids), Ok(chats)) = (bots.stored_ids(), chats.list(None)) else {
        return BotCapabilityInitialBootstrapDisposition::Deny;
    };
    let mut of_bots = chats.iter().filter_map(|chat| chat.get("botId").and_then(aiden_json::Value::as_str)).peekable();
    if bot_ids.is_empty() && of_bots.peek().is_none() {
        BotCapabilityInitialBootstrapDisposition::Clean
    } else if of_bots.all(|bot_id| bot_ids.iter().any(|known| known == bot_id)) {
        BotCapabilityInitialBootstrapDisposition::Legacy
    } else {
        BotCapabilityInitialBootstrapDisposition::Deny
    }
}

impl CliBots {
    /// Creates a new live [`CliBots`] service rooted at `agent_dir` using the system clock.
    pub fn create(agent_dir: &Path, daemon_chats: Arc<DaemonChats>, env: &EnvSnapshot) -> Result<Self, String> {
        Self::create_with_clock(agent_dir, daemon_chats, env, Arc::new(SystemClock::new()))
    }

    /// Creates a new live [`CliBots`] service with an explicit [`aiden_core::Clock`].
    pub fn create_with_clock(
        agent_dir: &Path,
        daemon_chats: Arc<DaemonChats>,
        env: &EnvSnapshot,
        clock: Arc<dyn aiden_core::Clock>,
    ) -> Result<Self, String> {
        let chat_store = Arc::clone(&daemon_chats.chat_store);
        let service_dir = agent_dir.join("bot-service");
        ensure_private_dir_0700(&service_dir)?;
        ensure_private_dir_0700(&agent_dir.join("bots"))?;
        ensure_private_dir_0700(&agent_dir.join("authority"))?;

        let (root, now) = (service_dir.clone(), Arc::clone(&clock));
        let bot_store =
            Arc::new(BotStore::new(BotStoreOptions::new(move || root.clone()).with_now(move || now.now_ms())));
        let key_store = Arc::new(BotCapabilityOpaqueKeyStore::at(service_dir.clone()));
        let (root, bots, chats) = (service_dir.clone(), Arc::clone(&bot_store), Arc::clone(&chat_store));
        let checkpoint = create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
            root: Arc::new(move || Ok(root.clone())),
            key_store: BotCapabilityOpaqueKeyStore::at(service_dir.clone()),
            anchor: Arc::new(CliBotRollbackAnchor::new(agent_dir)),
            bootstrap_marker: Arc::new(CliBotBootstrapMarker::new(agent_dir)),
            inspect_initial_bootstrap: Arc::new(move || initial_bootstrap(&bots, &chats)),
            before_head_write: None,
            after_head_write: None,
        });
        let root = service_dir.clone();
        let capability_store = Arc::new(BotCapabilityStore::new(
            BotCapabilityStoreOptions::new(move || root.clone()).with_checkpoint(checkpoint),
        ));
        let root = service_dir.clone();
        let managed_workspace = Arc::new(create_bot_managed_workspace_service(
            FileBotManagedWorkspaceStorageOptions { root: Box::new(move || root.clone()), sync_directory: None },
            None,
            None,
        ));
        let now = Arc::clone(&clock);
        let lifecycle_journal = Arc::new(create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
            root: Box::new(move || service_dir.clone()),
            now: Some(Box::new(move || now.now_ms())),
            on_durability_warning: None,
            sync_directory: None,
        }));
        let inventory_leases = Arc::new(BotRuntimeInventoryLeaseRegistry::new());
        let files = Arc::new(InventoryFiles::new(agent_dir, Arc::clone(&inventory_leases)));
        let mcp = CliMcpPool::new(agent_dir);
        let skills = CliBotSkills::new(agent_dir, env, Arc::clone(&key_store), Arc::clone(&managed_workspace));
        let catalog = cli_bot_catalog(&CliBotInventory {
            agent_dir,
            env,
            key_store,
            capability_store: Arc::clone(&capability_store),
            managed_workspace: Arc::clone(&managed_workspace),
            inventory_leases: Arc::clone(&inventory_leases),
            inventory_files: Arc::clone(&files),
            mcp: mcp.clone(),
            clock: Arc::clone(&clock),
        });
        let avatars = Arc::new(CliBotAvatars::new(agent_dir));
        let mutation_gate = BotMutationGate::new();
        let photos = Arc::clone(&avatars);
        let application = BotApplicationService::new(BotApplicationDeps {
            bot_store: Arc::new(BotStoreAdapter::new(Arc::clone(&bot_store))),
            chat_store: Arc::new(ChatStoreAdapter::new(Arc::clone(&chat_store))),
            capability_store: Arc::new(BotCapabilityStoreAppPort::new(Arc::clone(&capability_store))),
            catalog: Arc::new(catalog.clone()),
            managed_workspace: Arc::new(ManagedWorkspaceAdapter::new(Arc::clone(&managed_workspace))),
            lifecycle_journal: Arc::new(LifecycleJournalAdapter::new(lifecycle_journal)),
            migration_seal: Arc::new(FileMigrationSealAdapter::new(agent_dir)),
            mutation_gate: mutation_gate.clone(),
            inventory_leases: Some(Arc::new(SavingLease(Arc::clone(&files)))),
            approved_folders: None,
            model_thinking_levels: None,
            delete_chat_with_effects: Some(remove_bot_chat(agent_dir, Arc::clone(&daemon_chats))),
            delete_bot_photo: Some(Arc::new(move |bot_id| {
                photos.delete_bot(bot_id).map_err(BotApplicationError::Other)
            })),
            forget_bot_approval_rules: None,
            delete_bot_browser_profile: None,
            legacy_transcript_wipe: None,
            known_preset_ids: HashSet::new(),
            capture_analytics_reporter: None,
            mint_bot_id: None,
            mint_chat_id: None,
            mint_operation_id: None,
        });
        let limits_dir = agent_dir.to_path_buf();
        drop(application.on_access_change(Arc::new(move |bot_id| {
            if let Err(error) = forget_old_limits(&limits_dir, bot_id) {
                eprintln!("aiden: the old access limits of Bot {bot_id} could not be removed: {error}");
            }
        })));
        let host = BotHost::new(agent_dir, mcp, Arc::clone(&managed_workspace));
        let bot_service = open_bot_service(&host, Arc::clone(&bot_store), Arc::clone(&clock))?;
        // The one record of paused Bots.
        let pauses = bot_service.pause_store();
        let authority = ServeBotAuthority::new(ServeBotAuthorityDeps {
            agent_dir: agent_dir.to_path_buf(),
            application: application.clone(),
            bot_store: Arc::clone(&bot_store),
            chat_store: Arc::clone(&chat_store),
            capability_store: Arc::clone(&capability_store),
            catalog: catalog.clone(),
            managed_workspace: Arc::clone(&managed_workspace),
            inventory_leases: Arc::clone(&inventory_leases),
            files: Arc::clone(&files),
        });
        let deliveries = Arc::new(CliBotDeliveries::new(agent_dir, &bot_store, Arc::clone(&clock)));
        let initially_durable = matches!(read_durable_bot_marker(agent_dir), Ok(Some(ref s)) if s == "enabled");
        let stopping = CancellationToken::new();
        authority.watch(stopping.clone());
        Ok(Self {
            agent_dir: agent_dir.to_path_buf(),
            env: env.clone(),
            application,
            bot_store,
            capability_store,
            managed_workspace,
            authority,
            catalog,
            skills,
            pauses,
            spending: CliBotSpending::new(agent_dir),
            avatars,
            fence: LegacyBotChatFence::new(),
            clock,
            durable_latched: Arc::new(AtomicBool::new(initially_durable)),
            inventory_leases,
            inventory_files: files,
            daemon_chats,
            chat_store,
            approvals: create_bot_approvals(BotApprovalsOptions::new(|_| Ok(()))),
            asked_at: Mutex::default(),
            starter: OnceLock::new(),
            messages: OnceLock::new(),
            bot_service,
            host,
            deliveries,
            routine_host: Mutex::default(),
            stopping,
            mutation_gate,
            initialized: OnceCell::new(),
        })
    }
}

//! The `aiden serve` profile's v0.3 Remote surfaces: the same workspace CRUD, approved-root
//! browser, workspace read projection, Files, Git and host feed the desktop host serves, built
//! over this profile's `config.json`, workspace records and Git.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot, IdSource};
use aiden_json::Object;
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::HostResult;
use aiden_remote_host::browser::{BrowserOptions, RemoteWorkspaceBrowserService};
use aiden_remote_host::files::{AidenRemoteFileService, WorkspaceEnvironmentService, WorkspaceOwnerRegistry};
use aiden_remote_host::git::{RemoteGitOptions, RemoteGitService};
use aiden_remote_host::handles::{HandleStore, SystemFilesystem};
use aiden_remote_host::host_feed::{HostFeedOptions, HostFeedService, HostFeedState};
use aiden_remote_host::host_runs::HostRunRegistry;
use aiden_remote_host::inbox_hints::InboxHints;
use aiden_remote_host::operations::{OperationLedger, ProfileOperations};
use aiden_remote_host::ports::WorkspaceManagementPort;
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::streams::journal::{DESKTOP_JOURNAL_FILE, StreamJournal};
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::workspace_application::{
    ClosureHostFeedSource, GitProjectClone, PortableWorkspaceApplication, RegistryApprovedRoots, RemoteGitApplication,
    WorkspaceServiceReads,
};
use aiden_remote_host::workspaces::{RemoteWorkspaceService, WorkspaceServiceOptions};
use aiden_remote_proto::seamless_sync::InboxHintDomain;
use aiden_remote_server::chats::ChatService;
use aiden_remote_server::push::host::HostPush;
use aiden_remote_server::push::{PushRoutes, PushSender, PushService, PushServiceDeps};
use aiden_remote_server::router::RouterExtensions;
use aiden_worktrees::remote_git_cache::RemoteWorkspaceGitCache;

/// New workspaces get ids that their helpers' records may carry.
fn safe_ids(ids: &Arc<dyn IdSource>) -> Arc<dyn IdSource> {
    Arc::new(aiden_subagents::new_ids::SafeIds(Arc::clone(ids)))
}

/// Everything the server's Remote extensions need from the open profile.
pub struct ServerRemoteDeps {
    /// The portable `config.json` stores.
    pub stores: Arc<PortableConfigStores>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Randomness.
    pub random: Arc<dyn RandomSource>,
    /// Where every handled phone request is recorded.
    pub operations: OperationLedger,
    /// The home directory (`createScratchWorkspaceDirectory` root).
    pub home: PathBuf,
    /// Electron's userData.
    pub user_data: PathBuf,
    /// The remote instance id.
    pub instance_id: String,
    /// The state registry (approved roots).
    pub registry: Arc<StateRegistry>,
    /// The chat service (host-feed summaries).
    pub chats: Arc<ChatService>,
    /// The child environment Git runs with.
    pub env: EnvSnapshot,
    /// Wall clock, epoch ms.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Sends paired phones' alerts.
    pub push_sender: Arc<dyn PushSender>,
    /// The runs phones hear about.
    pub runs: Arc<HostRunRegistry>,
}

/// Reads what the last run of this profile saved for its phones: the requests it has handled, which
/// every Remote service of the host shares, and the reply streams.
pub(crate) async fn restore_phone_state(
    options: &crate::host::HostOptions,
    mut streams: StreamOptions,
    registry: &StateRegistry,
) -> HostResult<(OperationLedger, StreamService)> {
    let operations =
        ProfileOperations::desktop(&options.user_data, options.clock.clone(), options.random.clone()).open()?;
    let journal = StreamJournal::new(DESKTOP_JOURNAL_FILE, &options.user_data);
    streams.restore_from(journal, registry, &operations).await?;
    Ok((operations, StreamService::new(streams)?))
}

/// The extensions, the live host feed, the phones' hint feed and their alerts.
pub type ServerRemote = (RouterExtensions, Arc<HostFeedService>, InboxHints, HostPush);

/// Builds them all over the open profile; a workspace change reaches both feeds.
pub fn build(deps: ServerRemoteDeps) -> Result<ServerRemote, String> {
    let platform =
        if cfg!(target_os = "macos") { aiden_git::ExecPlatform::Darwin } else { aiden_git::ExecPlatform::Linux };
    // NOTE R-git: the native-helper remover port, as Electron's `GitService` defaults.
    let git = Arc::new(aiden_worktrees::git_remover::with_native_remover(aiden_git::GitService::new(
        aiden_git::GitServiceOptions {
            git_binary: None,
            max_buffer_bytes: None,
            read_timeout_ms: None,
            env: deps.env.clone(),
            platform,
            clock: Arc::clone(&deps.clock),
            resolver: Arc::new(aiden_git::GitExecutableResolver::system(Arc::clone(&deps.clock))),
        },
    )));
    let cache = Arc::new(RemoteWorkspaceGitCache::with_git_service(Arc::clone(&git)));
    let application = Arc::new(PortableWorkspaceApplication::new(
        deps.stores.clone(),
        safe_ids(&deps.ids),
        deps.clock.clone(),
        deps.home.clone(),
    ));
    let operations = Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new());
    let environment = Arc::new(WorkspaceEnvironmentService::new(
        application.clone(),
        operations,
        Arc::new(|_: &str| false),
        Arc::new(|_: &Object| Ok(())),
        Arc::new(SystemFilesystem),
    ));
    let handles = Arc::new(HandleStore::new());
    let browser = Arc::new(RemoteWorkspaceBrowserService::new(BrowserOptions {
        instance_id: deps.instance_id.clone(),
        roots: Arc::new(RegistryApprovedRoots::new(
            Arc::clone(&deps.registry),
            deps.user_data.clone(),
            tokio::runtime::Handle::current(),
        )),
        handles: Arc::clone(&handles),
        filesystem: Arc::new(SystemFilesystem),
        now: {
            let now = Arc::clone(&deps.now);
            Arc::new(move || now())
        },
    }));
    let feed = Arc::new(HostFeedService::new(HostFeedOptions {
        source: Arc::new(ClosureHostFeedSource::new({
            let chats = Arc::clone(&deps.chats);
            let stores = Arc::clone(&deps.stores);
            let approval = Arc::new(|| aiden_approvals::approval_mode::ApprovalMode::Ask);
            Arc::new(move || {
                // Every listed chat, not one summary page (TS `hostFeedChats`).
                let (summaries, bot_chat_ids) = chats.host_feed_chats()?;
                let workspaces = stores
                    .list_workspaces()
                    .map_err(|error| aiden_remote_host::HostError::msg(error.to_string()))?
                    .into_iter()
                    .filter_map(|workspace| workspace.as_object().cloned())
                    .map(|workspace| aiden_remote_host::workspaces::project_workspace(&workspace, approval(), None))
                    .collect();
                Ok(HostFeedState { summaries, bot_chat_ids, workspaces, bots: Vec::new(), handoff_bots: None })
            })
        })),
        now: Arc::clone(&deps.now),
        heartbeat_ms: Some(15_000),
        drain_timeout_ms: None,
        debounce_ms: None,
        max_events: None,
        max_bytes: None,
        snapshot_chunk_bytes: None,
        epoch: None,
        attention_summary: None,
        live_runs: None,
    }));
    let inbox_hints = InboxHints::start(Arc::clone(&deps.chats) as _, tokio::runtime::Handle::current());
    let push = HostPush::new(
        PushService::new(PushServiceDeps {
            registry: Arc::clone(&deps.registry) as _,
            sender: deps.push_sender,
            random: Arc::clone(&deps.random),
            now: Arc::clone(&deps.now),
            instance_id: deps.instance_id.clone(),
        }),
        Arc::clone(&deps.chats) as _,
        // This host runs no Bots.
        Arc::new(|_: &str| None),
        &deps.instance_id,
        tokio::runtime::Handle::current(),
    );
    // Followed for the life of the host.
    drop(push.follow_runs(&deps.runs));
    let owner_registry = Arc::new(WorkspaceOwnerRegistry::new());
    let files = Arc::new(AidenRemoteFileService::new(
        deps.instance_id.clone(),
        environment,
        Arc::clone(&owner_registry),
        handles,
        Arc::new(SystemFilesystem),
        {
            let now = Arc::clone(&deps.now);
            Arc::new(move || now())
        },
    ));
    let clone = Arc::new(GitProjectClone::new(deps.stores.clone(), safe_ids(&deps.ids), deps.clock.clone(), deps.env));
    let service_options = WorkspaceServiceOptions {
        application: application.clone(),
        selection: Some(browser.clone()),
        clone: Some(clone),
        idempotency: deps.operations.ledger.clone(),
        persist_idempotency: Some(Arc::clone(&deps.operations.persist)),
        approval_mode: Arc::new(|| aiden_approvals::approval_mode::ApprovalMode::Ask),
        // A remote create/remove also refreshes the cached Git summaries.
        notify_changed: Some({
            let (feed, hints) = (Arc::clone(&feed), inbox_hints.clone());
            Arc::new(move || {
                feed.invalidate();
                hints.notify(InboxHintDomain::Workspaces);
            })
        }),
        git_summaries: Some(Arc::new(ServerGitSummaries(Arc::clone(&cache)))),
        is_workspace_hidden: None,
        filter_visible_workspaces: None,
        supports_clone: true,
        lifecycle: None,
    };
    let workspaces = Arc::new(RemoteWorkspaceService::new(service_options));
    let reads = Arc::new(WorkspaceServiceReads(Arc::clone(&workspaces)));
    let git_application = Arc::new(RemoteGitApplication::new(
        {
            let stores = Arc::clone(&deps.stores);
            let ids = safe_ids(&deps.ids);
            let clock = Arc::clone(&deps.clock);
            let home = deps.home.clone();
            let application = PortableWorkspaceApplication::new(stores, ids, clock, home);
            let environment = WorkspaceEnvironmentService::new(
                Arc::new(application),
                Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
                Arc::new(|_: &str| false),
                Arc::new(|_: &Object| Ok(())),
                Arc::new(SystemFilesystem),
            );
            Arc::new(environment)
        },
        Arc::clone(&git),
        Arc::clone(&owner_registry),
    ));
    let remote_git = Arc::new(RemoteGitService::new(RemoteGitOptions {
        application: git_application,
        owners: owner_registry,
        worktrees: None,
        list_workspaces: {
            let stores = Arc::clone(&deps.stores);
            Arc::new(move || {
                Ok(stores
                    .list_workspaces()
                    .map_err(|error| aiden_remote_host::HostError::msg(error.to_string()))?
                    .into_iter()
                    .filter_map(|workspace| workspace.as_object().cloned())
                    .collect())
            })
        },
        idempotency: deps.operations.ledger.clone(),
        persist_idempotency: Some(Arc::clone(&deps.operations.persist)),
        now: Arc::clone(&deps.now),
        on_pushed: None,
    }));
    let artifact_store = Arc::new(aiden_artifacts::store::WorkspaceArtifactStore::new(
        aiden_artifacts::store::WorkspaceArtifactStoreOptions::for_profile(&deps.user_data, {
            let stores = Arc::clone(&deps.stores);
            Arc::new(move |workspace_id| {
                let workspace = stores.get_workspace(workspace_id).map_err(|error| error.to_string())?;
                let folder = workspace.as_ref().and_then(|workspace| workspace.get("folderPath")?.as_str());
                Ok(folder.filter(|folder| !folder.is_empty()).map(Into::into))
            })
        }),
    ));
    let workspace_artifacts = Arc::new(
        aiden_remote_server::workspace_artifacts::AidenRemoteWorkspaceArtifactService::from_store(artifact_store, None),
    );
    let extensions = RouterExtensions {
        all_legacy_capabilities: true,
        workspaces: Some(Arc::clone(&workspaces) as Arc<dyn WorkspaceManagementPort>),
        workspace_read: Some(reads),
        workspace_browser: Some(browser),
        files: Some(files),
        git: Some(remote_git),
        host_feed_live: Some(Arc::clone(&feed)),
        inbox_hints: Some(Arc::clone(inbox_hints.service())),
        push: Some(PushRoutes::new(push.service().clone())),
        // `memorySettings` over this profile's settings (packages/cli `remote.ts`).
        memory_settings: Some(aiden_remote_server::catalog::ConfigMemorySettings::service(
            deps.stores.clone(),
            Arc::new(|| {}),
        )),
        workspace_artifacts: Some(workspace_artifacts),
        ..RouterExtensions::default()
    };
    Ok((extensions, feed, inbox_hints, push))
}

struct ServerGitSummaries(Arc<RemoteWorkspaceGitCache>);

impl aiden_remote_host::workspaces::WorkspaceGitSummaries for ServerGitSummaries {
    fn peek(&self, folder_path: &str) -> Option<aiden_remote_host::workspaces::WorkspaceGitSummary> {
        self.0.peek(folder_path).map(|summary| aiden_remote_host::workspaces::WorkspaceGitSummary {
            is_repo: summary.is_repo,
            branch: summary.branch,
            uncommitted: summary.uncommitted,
        })
    }
}

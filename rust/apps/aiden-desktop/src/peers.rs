//! Desktop wiring for paired computers (peers): registry, supervisor manager,
//! on-demand discovery, durable intent store, project cloning, sidebar host
//! status/groups/popover, and `/host/<hostId>/chat/<chatId>` + `/host/<hostId>/new` routes.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{Clock, Platform};
use aiden_feature_peers::peer_project_clone_dialog::{
    PeerCloneTransferIpc, PeerCloneTransferOutcome, PeerCloneTransferRefs, PeerProjectCloneDialogState,
    PeerProjectCloneHandlers, available_clone_hosts, peer_project_clone_dialog, run_peer_clone_transfer,
};
use aiden_feature_peers::remote_chat_view::{RemoteChatViewHandlers, RemoteChatViewSnapshot};
use aiden_feature_peers::remote_connection_popover::{
    PopoverDeviceGroups, PopoverRemoteDevice, RemoteConnectionPopoverSnapshot, RemoteConnectionPopoverState,
    remote_connection_popover,
};
use aiden_feature_peers::remote_new_chat_view::{
    RemoteNewChatHandlers, RemoteNewChatViewSnapshot, SCRATCH_PROJECT, remote_new_chat_send_blocked_reason,
};
use aiden_feature_peers::sidebar_remote::remote_host_status_list;
use aiden_feature_peers::use_peer_host_sidebar::PeerHostSidebarState;
use aiden_json::Value;
use aiden_peer::hosts::chat_intent_ledger::{ChatIntentLedger, ChatIntentPersistence};
use aiden_peer::hosts::chat_session_control::{ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{
    HostAvailability, HostChatAdapter as _, HostChatApprovalInput, HostChatCapability, HostChatControlError,
    HostChatStatus, HostChatWindowRequest, SavedChatIntent, Unsubscribe,
};
use aiden_peer::hosts::host_resources::HostBrowserRoot;
use aiden_peer::hosts::new_chat_targets::{
    NewChatMachine, RemoteProjectChoice, new_chat_machines, remote_project_choices,
};
use aiden_peer::hosts::remote_chat_mapper::RemoteTranscript;
use aiden_peer::hosts::remote_chat_session::{RemoteChatSession, RemoteChatSessionOptions};
use aiden_peer::hosts::remote_host_adapter::{PeerHostTransport, RemoteHostAdapter};
use aiden_peer::hosts::remote_new_chat::{RemoteNewChatControl, RemoteNewChatMemory};
use aiden_peer::hosts::remote_queue_fence::RemoteQueueFenceStore;
use aiden_peer::hosts::remote_stream_translator::initial_remote_run_view;
use aiden_peer::hosts::remote_turn_selection::RemoteTurnPickStore;
use aiden_peer::hosts::sidebar_remote_groups::{SidebarHost, local_machine_label, sidebar_hosts};
use aiden_peer::{
    PEER_HOST_FEED_CHANNEL, PEER_HOST_STATE_CHANNEL, PEER_RUN_FRAME_CHANNEL, PeerDiscovery, PeerDiscoveryOptions,
    PeerDiscoveryState, PeerHostManager, PeerHostManagerOptions, PeerHostRegistry, PeerHostRegistryOptions,
    PeerHostStatus, PeerHostStorage, PeerHostView, PeerIdentityLookup, PeerIntentStorage, PeerIntentStore,
    PeerOperationOutcome, PeerPairingFailure, PeerPairingOptions, PeerPairingResult, PeerPlatform, PeerProjectSource,
    PeerProjectSourceService, PeerRegistryError, PeerRunFrameMessage, PeerRunSubscription, PeerRunTarget,
    PeerSetupCodeInput, ProjectWorkspaceRecord, WorkspaceLookup, create_peer_bootstrap_transport, parse_peer_pairing,
    peer_setup_address,
};
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use async_trait::async_trait;
use rune::{El, Tx, col, text};
use tokio_util::sync::CancellationToken;

use crate::app::App;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a connection request cannot start before the desktop runtime exists (Review-peers 6).
pub const PAIR_REQUEST_NOT_READY: &str = "Aiden is still starting. Try again in a moment.";

/// TS `deviceName: os.hostname().slice(0, 80) || "Aiden desktop"`: the name this computer gives a
/// host it pairs with (shown on the host's connection-request sheet and device list).
pub fn peer_device_name(hostname: &str) -> String {
    // `slice(0, 80)` counts UTF-16 code units.
    let name = String::from_utf16_lossy(&hostname.encode_utf16().take(80).collect::<Vec<u16>>());
    if name.is_empty() { "Aiden desktop".to_owned() } else { name }
}

struct RegistryIdentityLookup {
    registry: Arc<PeerHostRegistry>,
}

#[async_trait]
impl PeerIdentityLookup for RegistryIdentityLookup {
    async fn identity(&self, host_id: &str) -> Result<Option<String>, String> {
        self.registry.credential_identity(host_id).await.map_err(|e| e.to_string())
    }
}

struct PortableWorkspaceLookup {
    stores: Arc<aiden_config::PortableConfigStores>,
}

#[async_trait]
impl WorkspaceLookup for PortableWorkspaceLookup {
    async fn get_workspace(&self, id: &str) -> Result<Option<ProjectWorkspaceRecord>, String> {
        let doc = self.stores.local.load().map_err(|e| e.to_string())?;
        let list = doc.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
        for item in list {
            let Some(obj) = item.as_object() else { continue };
            if obj.get("id").and_then(Value::as_str) == Some(id) {
                let name = obj.get("name").and_then(Value::as_str).unwrap_or("Workspace").to_owned();
                let folder_path = obj.get("folderPath").and_then(Value::as_str).map(PathBuf::from);
                return Ok(Some(ProjectWorkspaceRecord { id: id.to_owned(), name, folder_path }));
            }
        }
        Ok(None)
    }
}

/// NOTE O-peers4: the window's saved peer requests go through `PeerIntentHandlers`
/// (`remote:peerIntents{List,Put,Remove}`), as the TS renderer's IPC does; this window is the
/// active document that owns them, so `active` is always true here.
struct DesktopIntentPersistence {
    handlers: aiden_peer::handlers::PeerIntentHandlers,
}

#[async_trait]
impl ChatIntentPersistence for DesktopIntentPersistence {
    async fn list(&self, host_id: &str, chat_id: &str) -> Result<Vec<SavedChatIntent>, String> {
        let rows = self.handlers.list(true, host_id, chat_id).await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let encoded = aiden_json::to_string(&row);
            if let Ok(sv) = serde_json::from_str::<serde_json::Value>(&encoded)
                && let Some(saved) = SavedChatIntent::from_json(&sv)
            {
                out.push(saved);
            }
        }
        Ok(out)
    }

    async fn put(&self, intent: SavedChatIntent) -> Result<(), String> {
        let encoded = serde_json::to_string(&intent.to_json()).map_err(|e| e.to_string())?;
        let val = aiden_json::parse(&encoded).map_err(|e| e.to_string())?;
        self.handlers.put(true, &val).await
    }

    async fn remove(&self, host_id: &str, chat_id: &str, idempotency_key: &str) -> Result<(), String> {
        self.handlers.remove(true, host_id, chat_id, idempotency_key).await
    }
}

pub(crate) type StateListenerList = Arc<Mutex<Vec<(u64, Arc<dyn Fn(PeerHostStatus) + Send + Sync>)>>>;
type FrameListenerList = Arc<Mutex<Vec<(u64, Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>)>>>;
/// NOTE O-peers7: `remote:host-feed` listeners (the sidebar store's `onHostFeed`).
pub(crate) type FeedListenerList =
    Arc<Mutex<Vec<(u64, Arc<dyn Fn(aiden_peer::types::PeerHostFeedMessage) + Send + Sync>)>>>;

/// In-process desktop bridge between [`PeerHostManager`] and [`RemoteHostAdapter`].
///
/// NOTE O-peers4: calls and run subscriptions go through `PeerHostLiveHandlers` (the TS
/// `remote:peerCall` / `remote:peerRunSubscribe` IPC), so a saved request is admitted against
/// the pairing it was saved under before it is resent, as in TS.
pub struct DesktopPeerTransport {
    manager: Arc<PeerHostManager>,
    live: aiden_peer::handlers::PeerHostLiveHandlers,
    owner: Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
    state_listeners: StateListenerList,
    frame_listeners: FrameListenerList,
    next_id: AtomicU64,
}

#[async_trait]
impl PeerHostTransport for DesktopPeerTransport {
    async fn call(&self, host_id: &str, operation: Value, saved_intent: bool) -> PeerOperationOutcome {
        match self.live.peer_call(Some(&self.owner), host_id, &operation, saved_intent).await {
            Ok(outcome) => outcome,
            Err(message) => PeerOperationOutcome::err(aiden_peer::PeerOperationError {
                code: "failed".to_owned(),
                message,
                status: None,
                remote_code: None,
                retryable: None,
                details: None,
                reconciled: None,
            }),
        }
    }

    async fn run_subscribe(&self, host_id: &str, target: PeerRunTarget) -> Result<PeerRunSubscription, String> {
        let target_val = match target {
            PeerRunTarget::Run { run_id } => aiden_json::json!({ "runId": run_id }),
            PeerRunTarget::Chat { chat_id } => aiden_json::json!({ "chatId": chat_id }),
        };
        self.live.peer_run_subscribe(Some(&self.owner), host_id, &target_val, Some(0)).await
    }

    async fn run_unsubscribe(&self, subscription_id: &str) -> Result<bool, String> {
        self.live.peer_run_unsubscribe(Some(&self.owner), subscription_id)
    }

    fn on_run_frame(&self, listener: Arc<dyn Fn(PeerRunFrameMessage) + Send + Sync>) -> Unsubscribe {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.frame_listeners).push((id, listener));
        let list = Arc::clone(&self.frame_listeners);
        Box::new(move || lock(&list).retain(|(entry, _)| *entry != id))
    }

    async fn statuses(&self) -> Result<Vec<PeerHostStatus>, String> {
        Ok(self.manager.statuses())
    }

    fn on_host_state(&self, listener: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.state_listeners).push((id, listener));
        let list = Arc::clone(&self.state_listeners);
        Box::new(move || lock(&list).retain(|(entry, _)| *entry != id))
    }
}

/// NOTE O-peers5: the clone dialog's IPC in the app: the selected host's adapter approves the
/// folder, `workspaces:peerClone` / `workspaces:peerCloneCancel` go through the real
/// [`aiden_peer::handlers::PeerProjectCloneHandlers`] with the window as the owner.
struct DesktopCloneIpc {
    adapter: Arc<RemoteHostAdapter>,
    handlers: Arc<aiden_peer::handlers::PeerProjectCloneHandlers>,
    owner: Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
}

#[async_trait]
impl PeerCloneTransferIpc for DesktopCloneIpc {
    async fn select_folder(&self, location: &str) -> Result<String, String> {
        self.adapter.ready().await;
        self.adapter.select_folder(location).await.map(|selection| selection.selection).map_err(|e| e.message)
    }

    async fn peer_clone(&self, input: Value) -> Result<PeerOperationOutcome, String> {
        self.handlers.clone_project(Some(&self.owner), &input).await
    }

    fn cancel_peer_clone(&self, clone_id: &str) {
        drop(self.handlers.cancel(Some(&self.owner), clone_id));
    }
}

/// Optional test-only fault injection and host fixture overrides (never set in production).
#[derive(Default)]
pub struct PeerTestFaults {
    pub list_error: Option<String>,
    pub remove_failures: (usize, String),
    pub override_hosts: Option<Vec<PeerHostView>>,
    pub override_statuses: Option<Vec<PeerHostStatus>>,
    pub override_roots: Option<Vec<HostBrowserRoot>>,
    pub override_clone_source: Option<PeerProjectSource>,
}

/// NOTE O-peers2: work that settled off the UI thread (pairing, project transfers), applied to the
/// window on the next [`poll_background`] (the TS renderer awaits these IPC promises while the
/// window stays live).
pub enum PeerBackgroundEvent {
    /// `remote:peer-pairing-progress` or a settled `remote:peerPair*` call.
    Pairing(aiden_feature_settings::remote_access::peer_hosts::PeerPairingEvent),
    /// A settled `workspaces:peerClone` for the dialog's transfer `clone_id`.
    CloneFinished { clone_id: String, host_id: String, outcome: PeerCloneTransferOutcome },
    /// A settled `createBotChat` for a paired computer's Bot: the new chat's id.
    BotChatOpened { request_id: u64, result: Result<String, String> },
    /// NOTE O-peers7: a settled `adapter.models()` read for the new chat on `host_id`.
    NewChatModels { host_id: String, models: Option<aiden_peer::hosts::host_resources::HostModelCatalog> },
    /// NOTE O-peers8: the folder browser's `adapter.roots()` read (`hostQueryKeys.browser(host)`).
    FolderRoots { host_id: String, roots: Result<Vec<HostBrowserRoot>, String> },
    /// NOTE O-peers8: a page of `adapter.children(location, cursor)`; `first` replaces the pages.
    FolderPage {
        host_id: String,
        location: String,
        first: bool,
        page: Result<aiden_peer::hosts::host_resources::HostBrowserPage, String>,
    },
    /// NOTE O-peers8: `control.createFolderWorkspace(hostFolderChoice(place))` settled.
    FolderCreated {
        host_id: String,
        result: Result<aiden_peer::hosts::host_resources::HostCreatedWorkspace, HostChatControlError>,
    },
}

type PeerEvents = Arc<Mutex<Vec<PeerBackgroundEvent>>>;

/// NOTE O-peers2: the window as the owner of pairing attempts (`PeerPairingOwner`): progress
/// is delivered to this window only, through the background queue.
struct DesktopPairingOwner {
    events: PeerEvents,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl aiden_peer::handlers::PeerDocumentOwner for DesktopPairingOwner {
    fn key(&self) -> &str {
        "desktop-window"
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static> {
        Box::new(|| {})
    }
    fn send_pairing_progress(&self, payload: aiden_peer::types::PeerPairingProgress) {
        lock(&self.events).push(PeerBackgroundEvent::Pairing(
            aiden_feature_settings::remote_access::peer_hosts::PeerPairingEvent::Progress(payload),
        ));
        (self.wake)();
    }
}

/// NOTE R-peers: the desktop window as the owner of project transfers (`event.sender` in
/// `registerPeerProjectCloneHandlers`). The Rust app has one main window that is never reloaded,
/// so it is never destroyed; the dialog's Stop cancels a transfer explicitly.
struct DesktopWindowOwner;

impl aiden_peer::handlers::PeerDocumentOwner for DesktopWindowOwner {
    fn key(&self) -> &str {
        "desktop-window"
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static> {
        Box::new(|| {})
    }
}

/// Desktop peer-host runtime and UI state owned by [`App`].
pub struct DesktopPeersHost {
    pub registry: Arc<PeerHostRegistry>,
    pub manager: Arc<PeerHostManager>,
    pub transport: Arc<DesktopPeerTransport>,
    pub discovery: Arc<PeerDiscovery>,
    pub intent_store: Arc<PeerIntentStore>,
    pub intent_ledger: Arc<ChatIntentLedger>,
    pub turn_picks: Arc<RemoteTurnPickStore>,
    pub queue_fences: Arc<RemoteQueueFenceStore>,
    pub new_chat_memory: Arc<RemoteNewChatMemory>,
    pub project_source: Arc<PeerProjectSourceService>,
    /// NOTE R-peers: `workspaces:peerClone`/`peerCloneCancel` (the real transfer).
    clone_handlers: Arc<aiden_peer::handlers::PeerProjectCloneHandlers>,
    /// The open clone dialog's refs (`request`, `stopRequested`, `mounted`).
    clone_refs: Arc<PeerCloneTransferRefs>,
    window_owner: Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
    /// NOTE O-peers2: `registerPeerPairingHandlers` (pairing IPC) and its window owner.
    pairing: Arc<aiden_peer::handlers::PeerPairingHandlers>,
    pairing_owner: Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
    /// NOTE O-peers2: results waiting for the next `poll_background`.
    background: PeerEvents,
    /// NOTE O-peers2: every remote adapter this window opens shares one registry (`liveAdapters`),
    /// so a chat changed through one (rename, delete, read) reaches the others' listeners.
    adapter_registry: Arc<aiden_peer::hosts::remote_host_adapter::LiveRemoteAdapterRegistry>,
    pub active_session: Option<(Arc<RemoteHostAdapter>, Arc<RemoteChatSession>, Arc<ChatSessionControl>)>,
    /// NOTE R-peers: listener/attach cleanups of the open remote chat session (run on switch/close).
    session_cleanups: Vec<Unsubscribe>,
    pub active_new_chat_control: Option<(Arc<RemoteHostAdapter>, Arc<RemoteNewChatControl>)>,
    pub sidebar: PeerHostSidebarState,
    /// NOTE O-peers7: the mounted `usePeerHostSidebar` and the rows it feeds the outline.
    pub sidebar_store: crate::peer_sidebar::PeerSidebarStore,
    pub popover: RemoteConnectionPopoverState,
    /// NOTE O-peers4: the open `RemoteMachinePicker` / `RemoteProjectPicker` menu, if any.
    pub new_chat_menu: Option<(NewChatMenu, aiden_ui::components::overlay::MenuState)>,
    /// NOTE O-peers8: `RemoteProjectPicker`'s popover (search, highlighted row).
    pub project_picker: aiden_feature_peers::remote_new_chat_pickers::RemoteProjectPickerState,
    /// NOTE O-peers8: the new chat's `RemoteFolderBrowserDialog`, while open.
    pub folder_browser: Option<aiden_feature_peers::remote_new_chat_pickers::RemoteFolderBrowserState>,
    pub clone_dialog: Option<PeerProjectCloneDialogState>,
    pub active_chat: Option<RemoteChatViewSnapshot>,
    pub active_new_chat: Option<RemoteNewChatViewSnapshot>,
    /// NOTE R-peers: scratch projects this window created on the open host (`adopt` in remote-new-chat-view.tsx).
    new_chat_created: Vec<RemoteProjectChoice>,
    pub active_pairing_cancel: Arc<Mutex<Option<(String, CancellationToken)>>>,
    pub cached_hosts: Vec<PeerHostView>,
    pub cached_hosts_error: Option<String>,
    pub cached_statuses: Vec<PeerHostStatus>,
    pub cached_discovery: PeerDiscoveryState,
    /// NOTE R-peers: the latest state the scan published (`remote:peer-discovery`).
    discovery_state: Arc<Mutex<PeerDiscoveryState>>,
    pub faults: Arc<Mutex<PeerTestFaults>>,
    rt_handle: Arc<Mutex<Option<tokio::runtime::Handle>>>,
    clock: Arc<dyn Clock>,
    ui_wake: Arc<dyn Fn() + Send + Sync>,
    platform: Platform,
    /// NOTE O-peers3: the open remote chat's pane state (`remote_chat.rs`).
    pub remote_ui: crate::remote_chat::RemoteChatUi,
}

impl DesktopPeersHost {
    /// Constructs the desktop peer-host subsystem. Does not touch network or Keychain.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        user_data: PathBuf,
        platform: Platform,
        version: String,
        clock: Arc<dyn Clock>,
        remote: Arc<crate::remote_access::DesktopRemoteHost>,
        stores: Arc<aiden_config::PortableConfigStores>,
        ui_wake: Arc<dyn Fn() + Send + Sync>,
        analytics: Option<Arc<aiden_analytics::service::AnalyticsService>>,
        cipher: Arc<dyn aiden_secrets::Cipher>,
    ) -> Self {
        let peer_platform = match platform {
            Platform::MacOs => PeerPlatform::Mac,
            _ => PeerPlatform::Linux,
        };
        // NOTE Fix-peers: TS `EncryptedPeerHostStorage` over `paired-hosts.json` and `secureStorage`.
        let storage: Arc<dyn PeerHostStorage> =
            Arc::new(crate::peer_storage::DesktopPeerHostStorage::new(&user_data, Arc::clone(&cipher)));
        let clock_reg = Arc::clone(&clock);
        let remote_id_reg = Arc::clone(&remote);
        let local_instance_id: aiden_peer::registry::LocalInstanceIdFn = Arc::new(move || {
            let remote = Arc::clone(&remote_id_reg);
            Box::pin(async move { Ok(remote.snapshot(None).instance_id) })
        });
        let wake_reg = Arc::clone(&ui_wake);
        let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
            storage,
            local_instance_id: Arc::clone(&local_instance_id),
            client_version: version,
            device_name: peer_device_name(&aiden_profile::singleton::HostProbe::hostname(
                &aiden_profile::singleton::RealHost,
            )),
            platform: peer_platform,
            now: Some(Arc::new(move || clock_reg.now_ms())),
            client: None,
            bootstrap: None,
            lan_addresses: None,
            changed: Some(Arc::new(move || wake_reg())),
            repinned: None,
            // NOTE O-peers2: `reportAnalyticsEvent("peer_mac_paired", { method })`, a registry
            // event sent only through the analytics service (consent and host are its own).
            on_analytics: analytics.map(|service| -> aiden_peer::registry::PeerAnalyticsHook {
                Arc::new(move |event: &str, method: &str| {
                    let props: aiden_json::Object = [("method", Value::from(method))].into_iter().collect();
                    service.track_raw(event, Some(&props));
                })
            }),
        }));

        let rt_handle: Arc<Mutex<Option<tokio::runtime::Handle>>> = Arc::new(Mutex::new(None));
        let clock_mgr = Arc::clone(&clock);
        let wake_mgr = Arc::clone(&ui_wake);
        let state_listeners: StateListenerList = Arc::new(Mutex::new(Vec::new()));
        let frame_listeners: FrameListenerList = Arc::new(Mutex::new(Vec::new()));
        let feed_listeners: FeedListenerList = Arc::new(Mutex::new(Vec::new()));
        let state_bc = Arc::clone(&state_listeners);
        let frame_bc = Arc::clone(&frame_listeners);
        let feed_bc = Arc::clone(&feed_listeners);
        let manager = Arc::new(PeerHostManager::new(PeerHostManagerOptions {
            registry: registry.clone(),
            broadcast: Arc::new(move |channel, payload| {
                if channel == PEER_HOST_STATE_CHANNEL {
                    let encoded = aiden_json::to_string(&payload);
                    if let Ok(status) = serde_json::from_str::<PeerHostStatus>(&encoded) {
                        let fns: Vec<_> = lock(&state_bc).iter().map(|(_, f)| Arc::clone(f)).collect();
                        for f in fns {
                            f(status.clone());
                        }
                    }
                    wake_mgr();
                } else if channel == PEER_RUN_FRAME_CHANNEL {
                    let encoded = aiden_json::to_string(&payload);
                    if let Ok(msg) = serde_json::from_str::<PeerRunFrameMessage>(&encoded) {
                        let fns: Vec<_> = lock(&frame_bc).iter().map(|(_, f)| Arc::clone(f)).collect();
                        for f in fns {
                            f(msg.clone());
                        }
                    }
                    wake_mgr();
                } else if channel == PEER_HOST_FEED_CHANNEL {
                    // NOTE O-peers7: `remote:host-feed` reaches the sidebar store's listeners.
                    let encoded = aiden_json::to_string(&payload);
                    if let Ok(msg) = serde_json::from_str::<aiden_peer::types::PeerHostFeedMessage>(&encoded) {
                        let fns: Vec<_> = lock(&feed_bc).iter().map(|(_, f)| Arc::clone(f)).collect();
                        for f in fns {
                            f(msg.clone());
                        }
                    }
                    wake_mgr();
                }
            }),
            now: Some(Arc::new(move || clock_mgr.now_ms())),
            random: None,
            timers: Some(Arc::new(aiden_peer::TokioRunTimers::on_runtime(Arc::clone(&rt_handle)))),
        }));
        let live_intents: Arc<std::sync::OnceLock<Arc<PeerIntentStore>>> = Arc::new(std::sync::OnceLock::new());
        let transport = Arc::new(DesktopPeerTransport {
            manager: Arc::clone(&manager),
            live: aiden_peer::handlers::PeerHostLiveHandlers::new(
                {
                    let manager = Arc::clone(&manager);
                    Arc::new(move || (*manager).clone())
                },
                Some({
                    let intents = Arc::clone(&live_intents);
                    #[allow(clippy::expect_used, reason = "`new` sets the intent store before it returns")]
                    Arc::new(move || Arc::clone(intents.get().expect("the intent store is set at startup")))
                }),
            ),
            owner: Arc::new(DesktopWindowOwner),
            state_listeners,
            frame_listeners,
            next_id: AtomicU64::new(1),
        });

        // NOTE R-peers: discovery runs only while the Add device sheet scans (explicit action).
        // Tailscale peers come from the fixed-path CLI (`createPeerDiscoveryTailscaleRunner`);
        // a loopback-only build (tests) never reads the tailnet.
        let reg_disc = Arc::clone(&registry);
        let reg_lan = Arc::clone(&registry);
        let wake_disc = Arc::clone(&ui_wake);
        let discovery_state = Arc::new(Mutex::new(PeerDiscoveryState::default()));
        let discovery_publish = Arc::clone(&discovery_state);
        let tailscale_platform = match platform {
            Platform::MacOs => Some("darwin"),
            Platform::Linux => Some("linux"),
            Platform::Other => None,
        }
        .filter(|_| !remote.loopback_only());
        let discovery = Arc::new(PeerDiscovery::new(PeerDiscoveryOptions {
            tailscale: Arc::new(move || {
                let runner = tailscale_platform
                    .and_then(aiden_remote_server::tailscale::controller::resolve_tailscale_binary)
                    .map(|binary| aiden_peer::discovery::create_peer_discovery_tailscale_runner(binary, None));
                Box::pin(async move { Ok(runner) })
            }),
            bootstrap: create_peer_bootstrap_transport(),
            // NOTE O-peers2: LAN browse of `_aiden-agent._tcp` (TS `browseBonjour`): a private
            // mDNS responder that lives only for the scan; loopback-only builds (tests) never leave
            // 127.0.0.1.
            browse: aiden_peer::create_mdns_peer_bonjour_browse(if remote.loopback_only() {
                aiden_peer::MdnsBrowseInterfaces::LoopbackOnly
            } else {
                aiden_peer::MdnsBrowseInterfaces::All
            }),
            local_instance_id,
            paired_ids: Arc::new(move || {
                let reg = Arc::clone(&reg_disc);
                Box::pin(async move {
                    reg.list().await.map(|list| list.into_iter().map(|h| h.id).collect()).unwrap_or_default()
                })
            }),
            publish: Arc::new(move |state| {
                *lock(&discovery_publish) = state;
                wake_disc();
            }),
            // Kept only for a paired host pinned to the key seen at the address (TS `lanAddress`).
            lan_address: Some(Arc::new(move |id: &str, address: &str, spki: Option<&str>| {
                let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
                let (reg, id, address, spki) =
                    (Arc::clone(&reg_lan), id.to_owned(), address.to_owned(), spki.map(str::to_owned));
                handle.spawn(async move { reg.remember_lan_address(&id, &address, spki.as_deref()).await });
            })),
            browse_settle_ms: None,
            tailscale_unavailable: None,
        }));

        // NOTE Fix-peers: TS `peer-pending-requests.json`, encrypted with `secureStorage`.
        let intent_storage: Arc<dyn PeerIntentStorage> =
            Arc::new(crate::peer_storage::DesktopPeerIntentStorage::new(&user_data, Arc::clone(&cipher)));
        let identity_lookup: Arc<dyn PeerIdentityLookup> =
            Arc::new(RegistryIdentityLookup { registry: Arc::clone(&registry) });
        let clock_intent = Arc::clone(&clock);
        let intent_store = Arc::new(PeerIntentStore::with_clock(
            intent_storage,
            identity_lookup,
            Arc::new(move || clock_intent.now_ms()),
        ));
        drop(live_intents.set(Arc::clone(&intent_store)));
        let intent_ledger = Arc::new(ChatIntentLedger::new(
            Some(Arc::new(DesktopIntentPersistence {
                handlers: aiden_peer::handlers::PeerIntentHandlers::new({
                    let store = Arc::clone(&intent_store);
                    Arc::new(move || Arc::clone(&store))
                }),
            })),
            // NOTE O-peers5: the ledger stamps `createdAt` with the clock the intent store
            // admits against (TS uses `Date.now()` for both); two clocks made every first send
            // fail admission as "retry window has ended".
            Some({
                let clock = Arc::clone(&clock);
                Arc::new(move || clock.now_ms())
            }),
        ));
        let turn_picks = Arc::new(RemoteTurnPickStore::default());
        let queue_fences = RemoteQueueFenceStore::new();
        let new_chat_memory = Arc::new(RemoteNewChatMemory::new());
        let project_source =
            Arc::new(PeerProjectSourceService::new(Arc::new(PortableWorkspaceLookup { stores }), None));

        let clone_registry = Arc::clone(&registry);
        let clone_manager = Arc::clone(&manager);
        let clone_handlers = Arc::new(aiden_peer::handlers::PeerProjectCloneHandlers::new(
            Arc::clone(&project_source) as Arc<dyn aiden_peer::handlers::PeerProjectCloneSource>,
            Arc::new(move || {
                let reg = Arc::clone(&clone_registry);
                Box::pin(async move { reg.list().await.unwrap_or_default() })
            }),
            Arc::new(move || Arc::clone(&clone_manager) as Arc<dyn aiden_peer::handlers::PeerCloneCaller>),
        ));

        let background: PeerEvents = Arc::new(Mutex::new(Vec::new()));
        let pair_disc = Arc::clone(&discovery);
        let pair_reg = Arc::clone(&registry);
        let pair_mgr = Arc::clone(&manager);
        let pairing = Arc::new(aiden_peer::handlers::PeerPairingHandlers::new(
            Arc::new(move || Arc::clone(&pair_disc) as Arc<dyn aiden_peer::handlers::PeerPairingDiscovery>),
            Arc::new(move || Arc::clone(&pair_reg) as Arc<dyn aiden_peer::handlers::PeerPairingRegistry>),
            // A re-paired host was blocked; supervise it again with the new trust.
            Arc::new(move |host_id: String| {
                let mgr = Arc::clone(&pair_mgr);
                Box::pin(async move { mgr.reconnect(&host_id, true).await })
            }),
        ));
        let pairing_owner: Arc<dyn aiden_peer::handlers::PeerDocumentOwner> =
            Arc::new(DesktopPairingOwner { events: Arc::clone(&background), wake: Arc::clone(&ui_wake) });

        let faults = Arc::new(Mutex::new(PeerTestFaults::default()));
        let sidebar_store = crate::peer_sidebar::PeerSidebarStore::new(
            crate::peer_sidebar::DesktopPeerHostsApi {
                registry: Arc::clone(&registry),
                manager: Arc::clone(&manager),
                state_listeners: Arc::clone(&transport.state_listeners),
                feed_listeners,
                next_id: Arc::new(AtomicU64::new(1)),
                faults: Arc::clone(&faults),
                rt_handle: Arc::clone(&rt_handle),
            },
            Arc::clone(&ui_wake),
        );
        Self {
            sidebar_store,
            pairing,
            pairing_owner,
            background,
            adapter_registry: aiden_peer::hosts::remote_host_adapter::LiveRemoteAdapterRegistry::new(),
            registry,
            manager,
            transport,
            discovery,
            intent_store,
            intent_ledger,
            turn_picks,
            queue_fences,
            new_chat_memory,
            project_source,
            clone_handlers,
            clone_refs: Arc::new(PeerCloneTransferRefs::default()),
            window_owner: Arc::new(DesktopWindowOwner),
            active_session: None,
            session_cleanups: Vec::new(),
            active_new_chat_control: None,
            sidebar: PeerHostSidebarState::default(),
            popover: RemoteConnectionPopoverState::default(),
            new_chat_menu: None,
            project_picker: Default::default(),
            folder_browser: None,
            clone_dialog: None,
            active_chat: None,
            active_new_chat: None,
            new_chat_created: Vec::new(),
            active_pairing_cancel: Arc::new(Mutex::new(None)),
            cached_hosts: Vec::new(),
            cached_hosts_error: None,
            cached_statuses: Vec::new(),
            cached_discovery: PeerDiscoveryState::default(),
            discovery_state,
            faults,
            rt_handle,
            clock,
            ui_wake,
            platform,
            remote_ui: crate::remote_chat::RemoteChatUi::default(),
        }
    }

    /// Attaches the desktop tokio runtime handle once [`App::start`] creates it.
    pub fn attach_runtime(&mut self, handle: tokio::runtime::Handle) {
        *lock(&self.rt_handle) = Some(handle.clone());
        // The manager was made before this runtime, so it has not read the paired computers yet.
        let entered = handle.enter();
        self.manager.start();
        drop(entered);
        self.refresh_sync();
    }

    /// The desktop runtime's slot, for timers set from the window's thread.
    pub(crate) fn runtime_slot(&self) -> Arc<Mutex<Option<tokio::runtime::Handle>>> {
        Arc::clone(&self.rt_handle)
    }

    #[allow(clippy::expect_used, reason = "the fallback runtime only runs before App::start attaches one")]
    pub(crate) fn run_async<F: Future>(&self, fut: F) -> F::Output {
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        {
            return tokio::task::block_in_place(|| handle.block_on(fut));
        }
        if let Some(handle) = lock(&self.rt_handle).clone() {
            return handle.block_on(fut);
        }
        let rt =
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("peer fallback tokio runtime");
        rt.block_on(fut)
    }

    /// NOTE R-peers: enters the desktop runtime so adapters/sessions can spawn their reads
    /// (`RemoteHostAdapter::new` reads statuses and `RemoteChatSession::start` spawns its queue).
    fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        tokio::runtime::Handle::try_current().ok().or_else(|| lock(&self.rt_handle).clone())
    }

    /// A connection to `view`'s computer; call it inside [`Self::run_async`], where its status read runs.
    pub(crate) fn host_adapter(&self, view: &PeerHostView) -> Arc<RemoteHostAdapter> {
        RemoteHostAdapter::new(
            view,
            Arc::clone(&self.transport) as Arc<dyn PeerHostTransport>,
            Some(Arc::clone(&self.adapter_registry)),
        )
    }

    /// NOTE O-peers3: runs `fut` on the desktop runtime without waiting (background reads).
    pub(crate) fn spawn<F: Future<Output = ()> + Send + 'static>(&self, fut: F) {
        if let Some(handle) = self.runtime_handle() {
            handle.spawn(fut);
        }
    }

    /// NOTE O-peers3: wakes the window from a background task.
    pub(crate) fn wake_fn(&self) -> Arc<dyn Fn() + Send + Sync> {
        Arc::clone(&self.ui_wake)
    }

    /// NOTE O-peers3: a host as the sidebar shows it now (live statuses).
    pub(crate) fn live_host(&self, host_id: &str) -> SidebarHost {
        sidebar_hosts(&self.cached_hosts, &self.live_statuses()).into_iter().find(|h| h.id == host_id).unwrap_or_else(
            || SidebarHost {
                id: host_id.to_owned(),
                label: host_id.to_owned(),
                availability: HostAvailability::Offline,
                blocked_reason: None,
            },
        )
    }

    /// Disposes the open remote chat session and its listeners.
    fn close_session(&mut self) {
        for cleanup in self.session_cleanups.drain(..) {
            cleanup();
        }
        if let Some((_, session, ctrl)) = self.active_session.take() {
            session.dispose();
            ctrl.detach();
        }
    }

    /// Refreshes cached hosts, statuses, discovery state, and sidebar projection.
    pub fn refresh_sync(&mut self) {
        let (fault_err, override_hosts, override_statuses) = {
            let f = lock(&self.faults);
            (f.list_error.clone(), f.override_hosts.clone(), f.override_statuses.clone())
        };
        if let Some(err) = fault_err {
            self.cached_hosts_error = Some(err);
        } else if let Some(hosts) = override_hosts {
            self.cached_hosts = hosts;
            self.cached_hosts_error = None;
        } else {
            let reg = Arc::clone(&self.registry);
            match self.run_async(async move { reg.list().await }) {
                Ok(hosts) => {
                    self.cached_hosts = hosts;
                    self.cached_hosts_error = None;
                }
                Err(err) => {
                    self.cached_hosts_error = Some(err.to_string());
                }
            }
        }
        if let Some(statuses) = override_statuses {
            self.cached_statuses = statuses;
        } else {
            self.cached_statuses = self.manager.statuses();
        }
        let disc = Arc::clone(&self.discovery);
        self.cached_discovery = self.run_async(async move { disc.state().await });

        self.sidebar.set_views(self.cached_hosts.clone());
        self.sidebar.set_statuses(&self.cached_statuses);
    }

    /// SettingsHost: cached hosts or load error.
    pub fn list_result(&self) -> Result<Vec<PeerHostView>, String> {
        if let Some(err) = &self.cached_hosts_error {
            return Err(err.clone());
        }
        Ok(self.cached_hosts.clone())
    }

    /// SettingsHost: current host statuses.
    pub fn statuses(&self) -> Vec<PeerHostStatus> {
        self.cached_statuses.clone()
    }

    /// NOTE R-peers: the supervisors' statuses as they are now (the manager broadcasts each
    /// change and wakes the window), so chips and routes never show a stale connection.
    pub fn live_statuses(&self) -> Vec<PeerHostStatus> {
        if let Some(statuses) = lock(&self.faults).override_statuses.clone() {
            return statuses;
        }
        self.manager.statuses()
    }

    /// SettingsHost: current discovery snapshot (as the running scan last published it).
    pub fn discovery_state(&self) -> PeerDiscoveryState {
        if self.discovery.running() {
            return lock(&self.discovery_state).clone();
        }
        self.cached_discovery.clone()
    }

    /// SettingsHost: refresh discovery (the Add device sheet opened or Search again was pressed).
    pub fn refresh_discovery(&mut self) {
        // NOTE O-peers2: `remote:peerDiscoveryStart` when the sheet opens, `remote:peerDiscoveryRefresh`
        // for Search again, through `PeerPairingHandlers` (the window is the scanning document).
        let handle = self.runtime_handle();
        let handlers = Arc::clone(&self.pairing);
        let owner = Arc::clone(&self.pairing_owner);
        let state = {
            let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
            self.run_async(async move {
                match handlers.discovery_refresh(Some(&owner)).await {
                    Ok(state) => Ok(state),
                    Err(_) => handlers.discovery_start(Some(&owner)).await,
                }
            })
        };
        let disc = Arc::clone(&self.discovery);
        self.cached_discovery = match state {
            Ok(state) => state,
            Err(_) => self.run_async(async move { disc.state().await }),
        };
        *lock(&self.discovery_state) = self.cached_discovery.clone();
        (self.ui_wake)();
    }

    /// Stops the scan when the Add device sheet closes (`remote:peerDiscoveryStop`).
    pub fn stop_discovery(&mut self) {
        // NOTE O-peers2: `remote:peerDiscoveryStop`: the last scanning document stops the scan.
        drop(self.pairing.discovery_stop(Some(&self.pairing_owner)));
    }

    /// SettingsHost: enable/disable a paired host.
    pub fn set_enabled(&mut self, host_id: &str, enabled: bool) -> Result<(), String> {
        let override_active = lock(&self.faults).override_hosts.is_some();
        if override_active {
            if let Some(hosts) = lock(&self.faults).override_hosts.as_mut()
                && let Some(h) = hosts.iter_mut().find(|h| h.id == host_id)
            {
                h.enabled = enabled;
            }
            self.refresh_sync();
            return Ok(());
        }
        let mgr = Arc::clone(&self.manager);
        let id = host_id.to_owned();
        let res = self.run_async(async move { mgr.set_enabled(&id, enabled).await });
        self.refresh_sync();
        res.map_err(|e| e.to_string())
    }

    /// SettingsHost: reconnect a paired host.
    pub fn reconnect(&mut self, host_id: &str) -> Result<(), String> {
        let mgr = Arc::clone(&self.manager);
        let id = host_id.to_owned();
        let res = self.run_async(async move { mgr.reconnect(&id, false).await });
        self.refresh_sync();
        res
    }

    /// SettingsHost: rename a paired host locally.
    pub fn rename(&mut self, host_id: &str, name: &str) -> Result<(), String> {
        let override_active = lock(&self.faults).override_hosts.is_some();
        if override_active {
            if let Some(hosts) = lock(&self.faults).override_hosts.as_mut()
                && let Some(h) = hosts.iter_mut().find(|h| h.id == host_id)
            {
                h.name = name.trim().to_owned();
            }
            self.refresh_sync();
            return Ok(());
        }
        // NOTE O-peers2: `remote:peersRename` through `PeerPairingHandlers` (validated there).
        let handlers = Arc::clone(&self.pairing);
        let owner = Arc::clone(&self.pairing_owner);
        let id = host_id.to_owned();
        let nm = Value::from(name);
        let res = self.run_async(async move { handlers.peers_rename(Some(&owner), &id, &nm).await });
        self.refresh_sync();
        res.map(|_| ()).map_err(|e| e.to_string())
    }

    /// SettingsHost: forget (remove) a paired host.
    pub fn remove(&mut self, host_id: &str) -> Result<(), String> {
        {
            let mut f = lock(&self.faults);
            if f.remove_failures.0 > 0 {
                f.remove_failures.0 -= 1;
                return Err(f.remove_failures.1.clone());
            }
            if let Some(hosts) = f.override_hosts.as_mut() {
                hosts.retain(|h| h.id != host_id);
                drop(f);
                self.refresh_sync();
                return Ok(());
            }
        }
        let mgr = Arc::clone(&self.manager);
        let id = host_id.to_owned();
        let res = self.run_async(async move { mgr.remove(&id).await });
        self.refresh_sync();
        res.map_err(|e| e.to_string())
    }

    /// SettingsHost: remove a learned route.
    pub fn remove_route(&mut self, host_id: &str, route_id: &str) -> Result<(), String> {
        let reg = Arc::clone(&self.registry);
        let hid = host_id.to_owned();
        let rid = route_id.to_owned();
        let res = self.run_async(async move { reg.remove_route(&hid, &rid).await });
        self.refresh_sync();
        res.map_err(|e| e.to_string())
    }

    /// SettingsHost: restore suppressed learned routes.
    pub fn restore_routes(&mut self, host_id: &str) -> Result<(), String> {
        let reg = Arc::clone(&self.registry);
        let hid = host_id.to_owned();
        let res = self.run_async(async move { reg.restore_routes(&hid).await });
        self.refresh_sync();
        res.map_err(|e| e.to_string())
    }

    /// SettingsHost: pair by setup code (real loopback HTTPS exchange via `PeerHostRegistry`).
    pub fn pair_setup_code(
        &mut self,
        address: Option<&str>,
        discovered_id: Option<&str>,
        code: &str,
        replace_host_id: Option<&str>,
        attempt_id: &str,
    ) -> PeerPairingResult {
        let (endpoint, instance_id) = if let Some(dev_id) = discovered_id {
            let Some(target) = self.discovery.target(dev_id) else {
                return PeerPairingResult::Err {
                    ok: false,
                    outcome: PeerPairingFailure::Failed { message: "Couldn't reach the other computer.".to_owned() },
                };
            };
            (target.endpoint, Some(target.instance_id))
        } else {
            let Some(addr) = address.and_then(peer_setup_address) else {
                return PeerPairingResult::Err {
                    ok: false,
                    outcome: PeerPairingFailure::Failed { message: "Enter a valid computer address.".to_owned() },
                };
            };
            (addr, None)
        };

        let cancel = CancellationToken::new();
        *lock(&self.active_pairing_cancel) = Some((attempt_id.to_owned(), cancel.clone()));
        let reg = Arc::clone(&self.registry);
        let input = PeerSetupCodeInput { endpoint, code: code.trim().to_owned(), instance_id };
        let opts = PeerPairingOptions { replace_host_id: replace_host_id.map(str::to_owned) };
        let res = self.run_async(async move { reg.pair_with_setup_code(input, Some(cancel), opts).await });
        *lock(&self.active_pairing_cancel) = None;

        match res {
            Ok(host) => {
                self.refresh_sync();
                PeerPairingResult::Ok { ok: true, host }
            }
            Err(err) => PeerPairingResult::Err { ok: false, outcome: err.outcome },
        }
    }

    /// SettingsHost: pair by one-time pairing link.
    pub fn pair_link(&mut self, link: &str, replace_host_id: Option<&str>, attempt_id: &str) -> PeerPairingResult {
        let Ok(pairing) = parse_peer_pairing(link, self.clock.now_ms()) else {
            return PeerPairingResult::Err { ok: false, outcome: PeerPairingFailure::InvalidCode };
        };
        let cancel = CancellationToken::new();
        *lock(&self.active_pairing_cancel) = Some((attempt_id.to_owned(), cancel.clone()));
        let reg = Arc::clone(&self.registry);
        let opts = PeerPairingOptions { replace_host_id: replace_host_id.map(str::to_owned) };
        let res = self.run_async(async move { reg.pair(pairing, Some(cancel), opts).await });
        *lock(&self.active_pairing_cancel) = None;

        match res {
            Ok(host) => {
                self.refresh_sync();
                PeerPairingResult::Ok { ok: true, host }
            }
            Err(err) => PeerPairingResult::Err { ok: false, outcome: map_registry_err_to_failure(&err) },
        }
    }

    /// SettingsHost: pair by connection request, the sheet's synchronous fallback. It runs only
    /// when [`Self::pair_begin`] could not start (no desktop runtime yet). A connection request must
    /// show its match code while the other computer decides (TS `onMatchCode`), which a blocked
    /// window cannot do, so the fallback refuses instead of pairing unseen.
    pub fn pair_request(
        &mut self,
        _device_id: &str,
        _replace_host_id: Option<&str>,
        _attempt_id: &str,
    ) -> PeerPairingResult {
        PeerPairingResult::Err {
            ok: false,
            outcome: PeerPairingFailure::Failed { message: PAIR_REQUEST_NOT_READY.to_owned() },
        }
    }

    /// NOTE O-peers2: starts a pairing through `PeerPairingHandlers` on the desktop runtime and
    /// returns at once; the match code and the result arrive as [`PeerBackgroundEvent::Pairing`].
    /// Returns `false` before the runtime exists (the sheet then pairs synchronously).
    pub fn pair_begin(
        &mut self,
        begin: aiden_feature_settings::remote_access::peer_hosts::PeerPairBegin,
        attempt_id: &str,
    ) -> bool {
        use aiden_feature_settings::remote_access::peer_hosts::{PeerPairBegin, PeerPairingEvent};
        let Some(handle) = lock(&self.rt_handle).clone() else {
            return false;
        };
        let handlers = Arc::clone(&self.pairing);
        let owner = Arc::clone(&self.pairing_owner);
        let events = Arc::clone(&self.background);
        let wake = Arc::clone(&self.ui_wake);
        let attempt_id = attempt_id.to_owned();
        handle.spawn(async move {
            let owner = Some(&owner);
            let settled = match begin {
                PeerPairBegin::Request { device_id, replace_host_id } => {
                    handlers.pair_request(owner, &attempt_id, &device_id, replace_host_id.as_deref()).await
                }
                PeerPairBegin::SetupCode { device_id, address, code, replace_host_id } => {
                    let input = match device_id {
                        Some(device_id) => aiden_json::json!({ "deviceId": device_id, "code": code }),
                        None => aiden_json::json!({ "address": address.unwrap_or_default(), "code": code }),
                    };
                    handlers.pair_setup_code(owner, &attempt_id, &input, replace_host_id.as_deref()).await
                }
                PeerPairBegin::Link { link, replace_host_id } => {
                    handlers.pair_link(owner, &attempt_id, &link, replace_host_id.as_deref()).await
                }
            };
            // `start(attemptId).catch(...)` in peer-add-device-sheet.tsx.
            let result = settled.unwrap_or_else(|_| PeerPairingResult::Err {
                ok: false,
                outcome: PeerPairingFailure::Failed {
                    message: "The other device could not complete pairing.".to_owned(),
                },
            });
            lock(&events).push(PeerBackgroundEvent::Pairing(PeerPairingEvent::Finished { attempt_id, result }));
            wake();
        });
        true
    }

    /// NOTE O-peers2: drains the results that settled off the UI thread.
    pub fn take_background_events(&mut self) -> Vec<PeerBackgroundEvent> {
        std::mem::take(&mut *lock(&self.background))
    }

    /// Cancels an active pairing attempt if it matches `attempt_id`.
    pub fn cancel_pairing(&mut self, attempt_id: &str) {
        drop(self.pairing.pair_cancel(Some(&self.pairing_owner), attempt_id));
        let mut guard = lock(&self.active_pairing_cancel);
        if let Some((id, cancel)) = guard.as_ref()
            && id == attempt_id
        {
            cancel.cancel();
            *guard = None;
        }
    }

    fn sidebar_host_for(&self, host_id: &str) -> SidebarHost {
        sidebar_hosts(&self.cached_hosts, &self.cached_statuses).into_iter().find(|h| h.id == host_id).unwrap_or_else(
            || SidebarHost {
                id: host_id.to_owned(),
                label: host_id.to_owned(),
                availability: HostAvailability::Offline,
                blocked_reason: None,
            },
        )
    }

    /// Loads or refreshes the active remote chat snapshot for `/host/<host_id>/chat/<chat_id>`.
    pub fn open_remote_chat(&mut self, host_id: &str, chat_id: &str) {
        self.refresh_sync();
        self.close_session();
        let handle = self.runtime_handle();
        let host_view = self.cached_hosts.iter().find(|h| h.id == host_id).cloned();
        let sidebar_host = self.sidebar_host_for(host_id);

        let mut title = format!("Chat {chat_id}");
        let mut transcript = RemoteTranscript {
            chat_id: chat_id.to_owned(),
            revision: None,
            messages: Vec::new(),
            has_older: false,
            model: None,
        };
        let mut error = None;

        if let Some(view) = host_view.as_ref() {
            if let Ok(Some(feed)) = self.manager.feed_snapshot(host_id)
                && let Some(row) = feed.summaries.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(chat_id))
                && let Some(t) = row.get("title").and_then(Value::as_str).filter(|s| !s.is_empty())
            {
                title = t.to_owned();
            }
            let adapter = {
                let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
                RemoteHostAdapter::new(
                    view,
                    Arc::clone(&self.transport) as Arc<dyn PeerHostTransport>,
                    Some(Arc::clone(&self.adapter_registry)),
                )
            };
            let adapter_c = Arc::clone(&adapter);
            let cid = chat_id.to_owned();
            let window_res = self.run_async(async move {
                adapter_c.ready().await;
                adapter_c.get_messages_window(&cid, HostChatWindowRequest { before: None, limit: Some(50) }).await
            });
            match window_res {
                Ok(window) => {
                    transcript = RemoteTranscript {
                        chat_id: window.chat_id,
                        revision: Some(window.revision),
                        messages: window.messages,
                        has_older: window.has_older,
                        model: None,
                    };
                }
                Err(err) => {
                    if sidebar_host.availability == HostAvailability::Online {
                        error = Some(err.message);
                    }
                }
            }
            let session = RemoteChatSession::new(RemoteChatSessionOptions {
                adapter: adapter.clone(),
                chat_id: chat_id.to_owned(),
                cache: None,
                frame: None,
            });
            let ctrl = ChatSessionControl::new(
                adapter.clone(),
                ChatSessionRef::new(host_id, chat_id),
                Arc::clone(&self.intent_ledger),
            )
            .ok();
            if let Some(ctrl) = ctrl {
                // NOTE R-peers: the open chat follows the host live (`useRemoteChatSession` +
                // `useChatSessionControl`): saved window, run frames and reconciliation.
                let wake_session = Arc::clone(&self.ui_wake);
                let wake_ctrl = Arc::clone(&self.ui_wake);
                self.session_cleanups.push(session.subscribe(Arc::new(move || wake_session())));
                self.session_cleanups.push(ctrl.subscribe(Arc::new(move || wake_ctrl())));
                let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
                self.session_cleanups.push(ctrl.attach());
                session.start();
                self.active_session = Some((adapter, session, ctrl));
            }
        }

        let can_respond_approval = host_view.as_ref().is_some_and(|h| h.capabilities.iter().any(|c| c == "chat:write"));

        self.active_chat = Some(RemoteChatViewSnapshot {
            title,
            host: sidebar_host,
            transcript,
            run: initial_remote_run_view(None, Some(chat_id.to_owned())),
            loading_initial: false,
            loading_older: false,
            error,
            unresolved: None,
            elsewhere: None,
            recovery_error: None,
            reconnecting: false,
            can_respond_approval,
            can_answer_question: can_respond_approval,
            can_rename: can_respond_approval,
            can_delete: can_respond_approval,
            lineage: None,
            unresolved_fork: false,
            question_refusal: None,
            approval_refusal: None,
            retry_refusal: None,
            deciding_approval_id: None,
        });
    }

    /// Loads or refreshes `/host/<host_id>/new`.
    pub fn open_remote_new_chat(&mut self, host_id: &str) {
        self.refresh_sync();
        let handle = self.runtime_handle();
        let machines = new_chat_machines(&self.cached_hosts, &self.cached_statuses, self.platform_str());
        let host = machines.iter().find(|m| m.host.id == host_id).cloned().unwrap_or_else(|| NewChatMachine {
            host: SidebarHost {
                id: host_id.to_owned(),
                label: host_id.to_owned(),
                availability: HostAvailability::Offline,
                blocked_reason: None,
            },
            disabled_reason: Some("This computer is no longer paired.".to_owned()),
        });
        let feed = self.manager.feed_snapshot(host_id).ok().flatten();
        let projects = remote_project_choices(feed.as_ref(), &[]);
        // TS starts with no project and adopts the host's first listed one; scratch is only ever an explicit pick.
        let default_project = projects.first().map(|p| p.id.clone()).unwrap_or_default();
        self.new_chat_created.clear();
        let mut capabilities = BTreeSet::new();
        if let Some(v) = self.cached_hosts.iter().find(|h| h.id == host_id) {
            let adapter = {
                let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
                RemoteHostAdapter::new(
                    v,
                    Arc::clone(&self.transport) as Arc<dyn PeerHostTransport>,
                    Some(Arc::clone(&self.adapter_registry)),
                )
            };
            let ctrl = RemoteNewChatControl::new(
                adapter.clone(),
                Arc::clone(&self.intent_ledger),
                Arc::clone(&self.new_chat_memory),
            );
            {
                let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
                drop(ctrl.attach());
                let wake = Arc::clone(&self.ui_wake);
                drop(ctrl.subscribe(Arc::new(move || wake())));
            }
            // `binding.adapter.capabilities()`: what the host grants this computer.
            capabilities = adapter.capabilities();
            self.active_new_chat_control = Some((adapter, ctrl));
        } else {
            self.active_new_chat_control = None;
        }
        let snap_status = HostChatStatus {
            availability: host.host.availability,
            blocked_reason: host.host.blocked_reason,
            generation: 1,
        };
        self.active_new_chat = Some(RemoteNewChatViewSnapshot {
            host,
            machines,
            capabilities,
            snapshot: Some(aiden_peer::hosts::remote_new_chat::RemoteNewChatSnapshot {
                status: snap_status,
                starting: false,
                unresolved: None,
            }),
            projects,
            project: default_project,
            models: None,
            models_loading: false,
            model: None,
            platform: self.platform_str().map(str::to_owned),
            reconnecting: false,
        });
        self.ensure_new_chat_models();
    }

    /// Starts a chat with a paired computer's Bot; [`PeerBackgroundEvent::BotChatOpened`] tells how
    /// it went.
    pub fn open_remote_bot_chat(&mut self, host_id: &str, bot_id: &str, request_id: u64) {
        let events = Arc::clone(&self.background);
        let Some(view) = self.cached_hosts.iter().find(|host| host.id == host_id) else {
            let result = Err("This computer is no longer paired.".to_owned());
            lock(&events).push(PeerBackgroundEvent::BotChatOpened { request_id, result });
            (self.ui_wake)();
            return;
        };
        let handle = self.runtime_handle();
        let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
        let adapter = RemoteHostAdapter::new(
            view,
            Arc::clone(&self.transport) as Arc<dyn PeerHostTransport>,
            Some(Arc::clone(&self.adapter_registry)),
        );
        let control = RemoteNewChatControl::new(
            adapter.clone(),
            Arc::clone(&self.intent_ledger),
            Arc::clone(&self.new_chat_memory),
        );
        drop(control.attach());
        let wake = Arc::clone(&self.ui_wake);
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            adapter.ready().await;
            let result = control.open_bot_chat(&bot_id).await.map_err(|error| error.message);
            lock(&events).push(PeerBackgroundEvent::BotChatOpened { request_id, result });
            wake();
        });
    }

    /// NOTE O-peers7: `useQuery(hostQueryKeys.models(hostId))`, enabled while the host grants
    /// `createChat` and is online: reads the host's model catalog in the background once.
    pub fn ensure_new_chat_models(&mut self) {
        let Some(nc) = self.active_new_chat.as_ref() else {
            return;
        };
        if nc.models.is_some() || nc.models_loading || !nc.capabilities.contains(&HostChatCapability::CreateChat) {
            return;
        }
        let host_id = nc.host.host.id.clone();
        if self.live_host(&host_id).availability != HostAvailability::Online {
            return;
        }
        let Some((adapter, _)) = self.active_new_chat_control.clone() else {
            return;
        };
        if let Some(nc) = self.active_new_chat.as_mut() {
            nc.models_loading = true;
        }
        let events = Arc::clone(&self.background);
        let wake = Arc::clone(&self.ui_wake);
        self.spawn(async move {
            adapter.ready().await;
            let models = adapter.models().await.ok();
            lock(&events).push(PeerBackgroundEvent::NewChatModels { host_id, models });
            wake();
        });
    }

    /// NOTE O-peers7: lands a model catalog read; keeps an offered pick, else the host's default.
    fn new_chat_models_loaded(
        &mut self,
        host_id: &str,
        models: Option<aiden_peer::hosts::host_resources::HostModelCatalog>,
    ) {
        let Some(nc) = self.active_new_chat.as_mut().filter(|nc| nc.host.host.id == host_id) else {
            return;
        };
        nc.models_loading = false;
        nc.models = models;
        if aiden_peer::hosts::host_resources::find_offered_host_model(nc.models.as_ref(), nc.model.as_ref()).is_none() {
            nc.model = aiden_peer::hosts::host_resources::default_host_model(nc.models.as_ref());
        }
    }

    /// The open new-chat page with the host's live projects, host status and control snapshot
    /// (`RemoteNewChatView`: `remoteProjectChoices(feed, created)` and the project fix-up effect).
    pub fn new_chat_view_snapshot(&self) -> Option<RemoteNewChatViewSnapshot> {
        let mut snap = self.active_new_chat.clone()?;
        let host_id = snap.host.host.id.clone();
        let feed = self.manager.feed_snapshot(&host_id).ok().flatten();
        snap.projects = remote_project_choices(feed.as_ref(), &self.new_chat_created);
        let known = snap.project == SCRATCH_PROJECT || snap.projects.iter().any(|p| p.id == snap.project);
        if !snap.project.is_empty() && !known && feed.is_some() {
            snap.project = snap.projects.first().map(|p| p.id.clone()).unwrap_or_default();
        } else if snap.project.is_empty()
            && let Some(first) = snap.projects.first()
        {
            snap.project = first.id.clone();
        }
        let live_hosts = sidebar_hosts(&self.cached_hosts, &self.live_statuses());
        if let Some(host) = live_hosts.into_iter().find(|h| h.id == host_id) {
            snap.host.host = host;
        }
        if let Some((_, ctrl)) = self.active_new_chat_control.as_ref() {
            snap.snapshot = Some(ctrl.get_snapshot());
        }
        Some(snap)
    }

    /// Opens the "Add project to another computer" dialog for a local Git workspace.
    pub fn open_clone_dialog(&mut self, workspace_id: &str) {
        self.refresh_sync();
        let mut state = PeerProjectCloneDialogState::open_for(workspace_id);
        let available = available_clone_hosts(&self.cached_hosts, &self.cached_statuses);
        state.target_host_id = available.first().map(|h| h.id.clone());

        let override_src = lock(&self.faults).override_clone_source.clone();
        if let Some(src) = override_src {
            state.source = Some(src);
            state.source_loading = false;
        } else {
            let ps = Arc::clone(&self.project_source);
            let wid = workspace_id.to_owned();
            match self.run_async(async move { ps.preview(&wid).await }) {
                Ok(src) => {
                    state.source = Some(src);
                    state.source_loading = false;
                }
                Err(err) => {
                    state.source_error = Some(err);
                    state.source_loading = false;
                }
            }
        }

        let override_roots = lock(&self.faults).override_roots.clone();
        if let Some(roots) = override_roots {
            state.roots = roots;
        } else if let Some(target_id) = state.target_host_id.clone() {
            let mgr = Arc::clone(&self.manager);
            let outcome = self.run_async(async move {
                let op = aiden_json::json!({ "operation": "roots" });
                mgr.call(&target_id, &op, None, None).await
            });
            if let PeerOperationOutcome::Ok { value, .. } = outcome
                && let Some(arr) = value.get("roots").and_then(Value::as_array)
            {
                state.roots = arr
                    .iter()
                    .filter_map(|r| {
                        let o = r.as_object()?;
                        Some(HostBrowserRoot {
                            id: o.get("id")?.as_str()?.to_owned(),
                            label: o.get("label")?.as_str()?.to_owned(),
                            location: o.get("location")?.as_str()?.to_owned(),
                        })
                    })
                    .collect();
            }
        }

        self.close_clone_dialog();
        self.clone_refs = Arc::new(PeerCloneTransferRefs::default());
        self.clone_dialog = Some(state);
    }

    fn clone_adapter(&self) -> Option<Arc<RemoteHostAdapter>> {
        let host_id = self.clone_dialog.as_ref()?.target_host_id.clone()?;
        let view = self.cached_hosts.iter().find(|h| h.id == host_id)?;
        let handle = self.runtime_handle();
        let _enter = handle.as_ref().map(tokio::runtime::Handle::enter);
        Some(RemoteHostAdapter::new(
            view,
            Arc::clone(&self.transport) as Arc<dyn PeerHostTransport>,
            Some(Arc::clone(&self.adapter_registry)),
        ))
    }

    /// `RemoteFolderList.onOpen`: shows a folder on the paired computer and reads its first page.
    pub fn clone_open_place(&mut self, place: Option<aiden_peer::hosts::remote_new_chat::HostFolderPlace>) {
        let Some(d) = self.clone_dialog.as_mut() else {
            return;
        };
        d.place = place.clone();
        d.pages.clear();
        d.has_more = false;
        d.folders_error = None;
        let Some(place) = place else {
            return;
        };
        let Some(adapter) = self.clone_adapter() else {
            return;
        };
        let location = place.location.location.clone();
        let page = self.run_async(async move {
            adapter.ready().await;
            adapter.children(&location, None).await
        });
        if let Some(d) = self.clone_dialog.as_mut() {
            match page {
                Ok(page) => {
                    d.has_more = page.next_cursor.is_some();
                    d.pages = vec![page];
                }
                Err(err) => d.folders_error = Some(err.message),
            }
        }
    }

    /// `RemoteFolderList.onLoadMore`: the next page of the open folder.
    pub fn clone_load_more(&mut self) {
        let Some(d) = self.clone_dialog.as_ref() else {
            return;
        };
        let (Some(place), Some(cursor)) = (d.place.clone(), d.pages.last().and_then(|p| p.next_cursor.clone())) else {
            return;
        };
        let Some(adapter) = self.clone_adapter() else {
            return;
        };
        let page = self.run_async(async move {
            adapter.ready().await;
            adapter.children(&place.location.location, Some(&cursor)).await
        });
        if let Some(d) = self.clone_dialog.as_mut() {
            match page {
                Ok(page) => {
                    d.has_more = page.next_cursor.is_some();
                    d.pages.push(page);
                }
                Err(err) => d.folders_error = Some(err.message),
            }
        }
    }

    /// `PeerProjectCloneDialog.submit` off the UI thread (NOTE O-peers5: through the shared
    /// [`run_peer_clone_transfer`], the TS component's own refs and branches): the transfer runs on
    /// the desktop runtime so the window stays live and Stop (`workspaces:peerCloneCancel`) can
    /// interrupt it; the result lands as [`PeerBackgroundEvent::CloneFinished`]. Returns `false`
    /// when nothing was started.
    pub fn clone_submit_begin(&mut self) -> bool {
        let Some(handle) = lock(&self.rt_handle).clone() else {
            return false;
        };
        let Some(adapter) = self.clone_adapter() else {
            return false;
        };
        let clone_id = format!("clone_{}", aiden_peer::mint_peer_idempotency_key().replace('-', ""));
        let refs = Arc::clone(&self.clone_refs);
        let Some(request) =
            self.clone_dialog.as_mut().and_then(|d| d.start_transfer(&refs, &clone_id, &self.cached_hosts))
        else {
            return false;
        };
        let host_id = request.host_id.clone();
        let ipc = DesktopCloneIpc {
            adapter,
            handlers: Arc::clone(&self.clone_handlers),
            owner: Arc::clone(&self.window_owner),
        };
        let events = Arc::clone(&self.background);
        let wake = Arc::clone(&self.ui_wake);
        handle.spawn(async move {
            let outcome = run_peer_clone_transfer(&ipc, &refs, request).await;
            lock(&events).push(PeerBackgroundEvent::CloneFinished { clone_id, host_id, outcome });
            wake();
        });
        true
    }

    /// Lands a settled transfer on the dialog; returns the created workspace `(id, name)` when
    /// the dialog should hand off to the new chat (`onCreated(host.id, workspace); onClose()`).
    pub fn clone_finished(&mut self, clone_id: &str, outcome: PeerCloneTransferOutcome) -> Option<(String, String)> {
        let (_host, workspace_id, name) = self.clone_dialog.as_mut()?.finish_transfer(clone_id, outcome)?;
        Some((workspace_id, name))
    }

    /// `PeerProjectCloneDialog`'s Stop: cancels the running transfer (`workspaces:peerCloneCancel`).
    pub fn clone_stop(&mut self) {
        let Some(adapter) = self.clone_adapter() else {
            return;
        };
        if let Some(d) = self.clone_dialog.as_mut() {
            d.stop_requested = true;
        }
        let ipc = DesktopCloneIpc {
            adapter,
            handlers: Arc::clone(&self.clone_handlers),
            owner: Arc::clone(&self.window_owner),
        };
        self.clone_refs.stop(&ipc);
    }

    /// Closes the clone dialog. A transfer it started is cancelled (the TS unmount effect).
    pub fn close_clone_dialog(&mut self) {
        if self.clone_dialog.take().is_none() {
            return;
        }
        let refs = std::mem::take(&mut self.clone_refs);
        struct CancelOnly(
            Arc<aiden_peer::handlers::PeerProjectCloneHandlers>,
            Arc<dyn aiden_peer::handlers::PeerDocumentOwner>,
        );
        #[async_trait]
        impl PeerCloneTransferIpc for CancelOnly {
            async fn select_folder(&self, _: &str) -> Result<String, String> {
                Err("Project transfer stopped.".to_owned())
            }
            async fn peer_clone(&self, _: Value) -> Result<PeerOperationOutcome, String> {
                Err("Project transfer stopped.".to_owned())
            }
            fn cancel_peer_clone(&self, clone_id: &str) {
                drop(self.0.cancel(Some(&self.1), clone_id));
            }
        }
        refs.unmount(&CancelOnly(Arc::clone(&self.clone_handlers), Arc::clone(&self.window_owner)));
    }

    /// True if there is at least one connected paired host capable of cloning projects.
    pub fn has_clone_hosts(&self) -> bool {
        !available_clone_hosts(&self.cached_hosts, &self.cached_statuses).is_empty()
    }

    pub fn platform_str(&self) -> Option<&'static str> {
        match self.platform {
            Platform::MacOs => Some("darwin"),
            Platform::Linux => Some("linux"),
            Platform::Other => None,
        }
    }
}

fn map_registry_err_to_failure(err: &PeerRegistryError) -> PeerPairingFailure {
    match err {
        PeerRegistryError::Pairing(pe) => pe.outcome.clone(),
        PeerRegistryError::Transport(te) => PeerPairingFailure::Failed { message: te.message.clone() },
        PeerRegistryError::Message(msg) => PeerPairingFailure::Failed { message: msg.clone() },
    }
}

/// NOTE R-peers: the shared composer's key on a remote route (`RemoteChatView` / `RemoteNewChatView`
/// mount the same `Composer` as a local chat; its Send goes to the chat's host).
pub const REMOTE_COMPOSER_KEY: &str = "remote-composer";

/// The remote route the window is showing, if any.
pub fn active_peer_route(app: &App) -> Option<PeerRoute> {
    match app.route() {
        Route::NotFound { pathname } => parse_peer_route(pathname),
        _ => None,
    }
}

/// `ComposerSurfaces` for the window's chat: a remote route hides this computer's surfaces
/// (`composerSurfacesFor(binding.adapter.capabilities)`; attachment upload is not offered).
pub fn composer_surfaces(app: &App) -> Option<aiden_feature_composer::ComposerSurfaces> {
    let route = active_peer_route(app)?;
    let caps: BTreeSet<HostChatCapability> = match route {
        PeerRoute::NewChat { host_id } => app
            .peers
            .active_new_chat
            .as_ref()
            .filter(|nc| nc.host.host.id == host_id)
            .map(|nc| nc.capabilities.clone())
            .unwrap_or_default(),
        PeerRoute::Chat { host_id, .. } => app
            .peers
            .active_session
            .as_ref()
            .filter(|(adapter, _, _)| adapter.host_id() == host_id)
            .map(|(adapter, _, _)| adapter.capabilities())
            .unwrap_or_default(),
    };
    Some(aiden_feature_composer::composer_surfaces_for(caps.iter().map(|c| c.as_str())))
}

/// Sends the composer draft to the remote host when the window shows a remote route
/// (`RemoteNewChatView.send` → `control.start`, `RemoteChatView` → `remoteComposerActions.send`).
/// `None` when the window shows a local chat.
pub fn send_from_composer(
    app: &mut App,
    text: &str,
    attachments: &[aiden_protocol::Attachment],
) -> Option<Result<(), String>> {
    let route = active_peer_route(app)?;
    Some(match route {
        PeerRoute::NewChat { host_id } => send_new_remote_chat(app, &host_id, text, attachments),
        PeerRoute::Chat { host_id, chat_id } => {
            if attachments.is_empty() {
                send_remote_chat(app, &host_id, &chat_id, text)
            } else {
                Err("That computer doesn't accept attachments from here.".to_owned())
            }
        }
    })
}

/// NOTE O-peers7: `prepareRemoteAttachmentUploads`'s image decoder: PNG is decoded and re-encoded
/// at the smaller scales; a JPEG target is not offered (this build encodes PNG only), so an
/// oversized photo the PNG steps cannot fit is refused with TS's own "too large" message.
struct PngDecoded(image::DynamicImage);

impl aiden_peer::hosts::remote_attachments::DecodedImage for PngDecoded {
    fn width(&self) -> u32 {
        self.0.width()
    }
    fn height(&self) -> u32 {
        self.0.height()
    }
    fn encode(&mut self, width: u32, height: u32, mime_type: &str) -> Option<Vec<u8>> {
        if mime_type != "image/png" {
            return None;
        }
        let scaled = if (width, height) == (self.0.width(), self.0.height()) {
            self.0.clone()
        } else {
            self.0.resize_exact(width, height, image::imageops::FilterType::Triangle)
        };
        let mut out = std::io::Cursor::new(Vec::new());
        scaled.write_to(&mut out, image::ImageFormat::Png).ok()?;
        Some(out.into_inner())
    }
}

fn decode_remote_image(
    bytes: &[u8],
    mime: &str,
) -> Option<Box<dyn aiden_peer::hosts::remote_attachments::DecodedImage>> {
    (mime == "image/png")
        .then(|| image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok())
        .flatten()
        .map(|img| Box::new(PngDecoded(img)) as Box<dyn aiden_peer::hosts::remote_attachments::DecodedImage>)
}

fn send_new_remote_chat(
    app: &mut App,
    host_id: &str,
    text: &str,
    attachments: &[aiden_protocol::Attachment],
) -> Result<(), String> {
    if app.peers.active_new_chat_control.as_ref().is_none_or(|(adapter, _)| adapter.host_id() != host_id) {
        app.peers.open_remote_new_chat(host_id);
    }
    let Some((adapter, ctrl)) = app.peers.active_new_chat_control.clone() else {
        return Err("This computer is no longer paired.".to_owned());
    };
    let Some(view) = app.peers.new_chat_view_snapshot() else {
        return Err("This computer is no longer paired.".to_owned());
    };
    // The composer cannot send while `sendBlockedReason` names a reason (remote-new-chat-view.tsx:88-101).
    if let Some(reason) = remote_new_chat_send_blocked_reason(&view) {
        return Err(reason);
    }
    // `prepareRemoteAttachmentUploads(attachments)` before any project is made.
    let uploads =
        aiden_peer::hosts::remote_attachments::prepare_remote_attachment_uploads(attachments, decode_remote_image)
            .map_err(|e| e.0)?;
    let model = view.model.clone();
    let mut project = view.project;
    if project == SCRATCH_PROJECT {
        // Once created, the scratch project is the selection, so a retry never makes another.
        let scratch_ctrl = Arc::clone(&ctrl);
        let created = app.peers.run_async(async move {
            scratch_ctrl.create_workspace(aiden_peer::hosts::host_resources::HostWorkspaceCreate::Scratch).await
        });
        let created = created.map_err(|err| err.message)?;
        app.peers.new_chat_created.retain(|p| p.id != created.id);
        app.peers
            .new_chat_created
            .insert(0, RemoteProjectChoice { id: created.id.clone(), name: created.name.clone(), detail: None });
        if let Some(nc) = app.peers.active_new_chat.as_mut() {
            nc.project = created.id.clone();
        }
        project = created.id;
    }
    let text = text.to_owned();
    let result = app.peers.run_async(async move {
        adapter.ready().await;
        ctrl.start(aiden_peer::hosts::host_resources::HostNewChatInput { workspace_id: project, model }, text, &uploads)
            .await
    });
    match result {
        Ok(started) => {
            let hid = host_id.to_owned();
            app.peers.open_remote_chat(&hid, &started.chat_id);
            app.navigate(Route::parse(&format!("/host/{hid}/chat/{}", started.chat_id)));
            Ok(())
        }
        Err(err) => Err(err.message),
    }
}

fn send_remote_chat(app: &mut App, host_id: &str, chat_id: &str, text: &str) -> Result<(), String> {
    let open =
        app.peers.active_session.as_ref().is_some_and(|(adapter, session, _)| {
            adapter.host_id() == host_id && session.get_snapshot().chat_id == chat_id
        });
    if !open {
        app.peers.open_remote_chat(host_id, chat_id);
    }
    let Some((_, _, ctrl)) = app.peers.active_session.clone() else {
        return Err("That computer isn't connected.".to_owned());
    };
    let text = text.to_owned();
    app.peers
        .run_async(
            async move { ctrl.send(text, aiden_peer::hosts::chat_session_control::ChatSendExtras::default()).await },
        )
        .map(|_| ())
        .map_err(|err| err.message)
}

/// NOTE O-peers2: on `/host/<id>/chat/<chat>` the shared composer follows the remote session
/// (`RemoteChatPane`): the host's open question replaces it (`AskUserQuestionComposer`), and
/// readiness is the host's send refusal or the unresolved message; this computer's question,
/// queue, todo and context meter never show there. Called at the end of `App::sync`.
pub fn sync_remote_composer(app: &mut App) {
    let Some(route) = active_peer_route(app) else {
        return;
    };
    app.composer_snap.question = None;
    app.composer_snap.question_ms_left = None;
    app.composer_snap.expiry = None;
    app.composer_snap.todo = None;
    app.composer_snap.queued = Vec::new();
    app.composer_snap.context = None;
    app.composer_snap.show_context_meter = false;
    let PeerRoute::Chat { host_id, chat_id } = route else {
        // NOTE O-peers8: a new remote chat's composer says why it cannot send yet.
        sync_new_chat_readiness(app);
        return;
    };
    let Some((adapter, session, ctrl)) = app.peers.active_session.clone() else {
        return;
    };
    let live = session.get_snapshot();
    if adapter.host_id() != host_id || live.chat_id != chat_id {
        return;
    }
    let control = ctrl.get_snapshot();
    let online = adapter.status().availability == HostAvailability::Online;
    if online
        && ctrl.refusal(HostChatCapability::AnswerQuestion).is_none()
        && let Some(prompt) = live.run.questions.first().cloned()
    {
        if app.composer.question.prompt_id != prompt.prompt_id {
            app.composer.question = aiden_feature_composer::QuestionState::for_prompt(&prompt);
        }
        app.composer.question.submitting = control.answering_question_id.as_deref() == Some(prompt.prompt_id.as_str());
        app.composer_snap.question = Some(prompt);
    }
    let send_refusal = ctrl.refusal(HostChatCapability::Send);
    let unresolved = control.unresolved.is_some();
    app.composer_snap.ready = send_refusal.is_none() && !control.recovering && !unresolved;
    app.composer_snap.readiness_message = send_refusal
        .or_else(|| unresolved.then(|| "Retry or dismiss the message above before sending another.".to_owned()));
    app.composer_snap.readiness_settings_section = None;
    app.composer_snap.has_messages = !live.transcript.messages.is_empty();
}

/// NOTE O-peers2: `answer(openQuestion, response)` on a remote chat: the composer's answer goes
/// to the host through `ChatSessionControl::answer_question` off the UI thread. `false` when the
/// window shows a local chat.
pub fn answer_question_from_composer(
    app: &mut App,
    response: &aiden_composer_core::ask_user_question::AskUserQuestionResponse,
) -> bool {
    let Some(PeerRoute::Chat { .. }) = active_peer_route(app) else {
        return false;
    };
    let Some((_, session, ctrl)) = app.peers.active_session.clone() else {
        return true;
    };
    let run_id = session.get_snapshot().run.run_id;
    let input = aiden_peer::hosts::host_chat_adapter::HostChatQuestionInput {
        source: None,
        saved_intent: None,
        run_id,
        prompt_id: response.prompt_id.clone(),
        response: response.clone(),
        idempotency_key: None,
    };
    app.composer.question.submitting = true;
    let wake = Arc::clone(&app.peers.ui_wake);
    if let Some(handle) = lock(&app.peers.rt_handle).clone() {
        handle.spawn(async move {
            drop(ctrl.answer_question(input).await);
            wake();
        });
    } else {
        drop(app.peers.run_async(async move { ctrl.answer_question(input).await }));
    }
    true
}

/// Parses `/host/<host_id>/chat/<chat_id>` or `/host/<host_id>/new`.
pub enum PeerRoute {
    Chat { host_id: String, chat_id: String },
    NewChat { host_id: String },
}

pub fn parse_peer_route(pathname: &str) -> Option<PeerRoute> {
    let rest = pathname.strip_prefix("/host/")?;
    let mut parts = rest.split('/');
    let host_id = parts.next().filter(|s| !s.is_empty())?.to_owned();
    match parts.next()? {
        "new" if parts.next().is_none() => Some(PeerRoute::NewChat { host_id }),
        "chat" => {
            let chat_id = parts.next().filter(|s| !s.is_empty())?.to_owned();
            parts.next().is_none().then_some(PeerRoute::Chat { host_id, chat_id })
        }
        _ => None,
    }
}

/// NOTE O-peers2: the remote header is the window's top bar on host routes (React's
/// `ScrollArea title`/`titleAccessory` replace the local `ChatTopBar`): the header band, the
/// collapsed-sidebar inset, the window-controls reserve and window drag, as `chat_top_bar`.
fn remote_header_frame(app: &App) -> aiden_feature_peers::RemoteChatHeaderFrame {
    use aiden_shell::host::ShellUiAccess as _;
    let ui = app.ui();
    let inset = ui.split.state().collapsed.then(|| aiden_shell::look::collapsed_header_inset_for(ui.window_chrome));
    let right = if ui.docked_right_panel {
        16.0
    } else {
        16.0 + aiden_shell::look::window_controls_inset(ui.window_chrome, ui.window_full_screen)
    };
    aiden_feature_peers::RemoteChatHeaderFrame {
        min_h: aiden_shell::look::HEADER_BAND,
        left_pad: inset.unwrap_or(16.0) + 12.0,
        right_pad: right,
        window_drag: true,
    }
}

/// Renders `/host/<host_id>/chat/<chat_id>` or `/host/<host_id>/new` inside the chat shell.
pub fn route_view(app: &App, cx: &rune::Cx<App>, pathname: &str) -> El {
    let (p, t, m) = crate::hosts::kit(app);
    let composer_slot = || {
        col()
            .key(REMOTE_COMPOSER_KEY)
            .w_full()
            .px(24.0)
            .pt(12.0)
            .pb(if app.viewport().0 >= 640.0 { 20.0 } else { 16.0 })
            .child(aiden_feature_composer::composer(app, &m, &p, &t))
    };
    let live_hosts = sidebar_hosts(&app.peers.cached_hosts, &app.peers.live_statuses());
    match parse_peer_route(pathname) {
        Some(PeerRoute::Chat { host_id, chat_id }) => {
            // NOTE O-peers3: the open session draws in the shared transcript (`RemoteChatPane`).
            if let Some(pane) = crate::remote_chat::view(app, cx, remote_header_frame(app), composer_slot()) {
                return pane;
            }
            let mut snap = app.peers.active_chat.clone().unwrap_or_else(|| RemoteChatViewSnapshot {
                title: format!("Chat {chat_id}"),
                host: SidebarHost {
                    id: host_id.clone(),
                    label: host_id.clone(),
                    availability: HostAvailability::Connecting,
                    blocked_reason: None,
                },
                transcript: RemoteTranscript {
                    chat_id: chat_id.clone(),
                    revision: None,
                    messages: Vec::new(),
                    has_older: false,
                    model: None,
                },
                run: initial_remote_run_view(None, Some(chat_id.clone())),
                loading_initial: false,
                loading_older: false,
                error: None,
                unresolved: None,
                elsewhere: None,
                recovery_error: None,
                reconnecting: false,
                can_respond_approval: false,
                can_answer_question: false,
                can_rename: false,
                can_delete: false,
                lineage: None,
                unresolved_fork: false,
                question_refusal: None,
                approval_refusal: None,
                retry_refusal: None,
                deciding_approval_id: None,
            });
            // NOTE R-peers: render the open session as it is now (saved window, live run,
            // reconciliation notices), not the snapshot taken when the route opened.
            if let Some(host) = live_hosts.iter().find(|h| h.id == host_id) {
                snap.host = host.clone();
            }
            if let Some((_, session, ctrl)) = app.peers.active_session.as_ref() {
                let live = session.get_snapshot();
                if live.chat_id == chat_id {
                    if live.loaded {
                        snap.transcript = live.transcript;
                        snap.error = None;
                    }
                    if live.error.is_some() {
                        snap.error = live.error;
                    }
                    snap.run = live.run;
                    snap.loading_initial = live.loading && !live.loaded && snap.transcript.messages.is_empty();
                    snap.loading_older = live.loading_older;
                    let control = ctrl.get_snapshot();
                    snap.unresolved = control.unresolved;
                    snap.elsewhere = control.elsewhere;
                    snap.recovery_error = control.recovery_error;
                }
            }
            aiden_feature_peers::remote_chat_view::remote_chat_view_in_frame::<App>(
                &snap,
                Some(composer_slot()),
                RemoteChatViewHandlers {
                    on_load_older: Box::new(|s, _tx| {
                        if let Some((_, session, _)) = s.peers.active_session.clone() {
                            let session_load = Arc::clone(&session);
                            s.peers.run_async(async move { session_load.load_older().await });
                            if let Some(chat) = s.peers.active_chat.as_mut() {
                                chat.transcript = session.get_snapshot().transcript;
                            }
                        }
                    }),
                    on_reconnect: Box::new(|s, hid, _tx| {
                        drop(s.peers.reconnect(hid));
                    }),
                    on_manage: Box::new(|s, _tx| {
                        s.settings_ui.section = SettingsSection::PeerHosts;
                        s.navigate(Route::Settings { section: Some(SettingsSection::PeerHosts.id().to_owned()) });
                    }),
                    on_retry_unresolved: Box::new(|s, _tx| {
                        if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                            drop(s.peers.run_async(async move { ctrl.retry_unresolved().await }));
                        }
                    }),
                    on_dismiss_unresolved: Box::new(|s, _tx| {
                        if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                            drop(s.peers.run_async(async move { ctrl.dismiss_unresolved().await }));
                        }
                        if let Some(chat) = s.peers.active_chat.as_mut() {
                            chat.unresolved = None;
                        }
                    }),
                    on_dismiss_elsewhere: Box::new(|s, _tx| {
                        if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                            ctrl.dismiss_elsewhere();
                        }
                        if let Some(chat) = s.peers.active_chat.as_mut() {
                            chat.elsewhere = None;
                        }
                    }),
                    on_retry_recovery: Box::new(move |s, _tx| {
                        s.peers.open_remote_chat(&host_id, &chat_id);
                    }),
                    on_dismiss_fork: Box::new(|s, _tx| {
                        if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                            s.peers.run_async(async move { ctrl.dismiss_fork().await });
                        }
                    }),
                    on_approve: Box::new(|s, approval_id, allow, _tx| {
                        if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                            let decision = if allow { "allow" } else { "deny" }.to_owned();
                            let ap = approval_id.to_owned();
                            drop(s.peers.run_async(async move {
                                ctrl.respond_approval(HostChatApprovalInput {
                                    saved_intent: None,
                                    run_id: None,
                                    approval_id: ap,
                                    decision,
                                    scope: None,
                                    source: None,
                                    form_fill_excluded_orders: None,
                                    idempotency_key: None,
                                })
                                .await
                            }));
                        }
                    }),
                },
                remote_header_frame(app),
                &p,
                &t,
            )
        }
        Some(PeerRoute::NewChat { host_id }) => {
            let snap = app.peers.new_chat_view_snapshot().unwrap_or_else(|| RemoteNewChatViewSnapshot {
                host: NewChatMachine {
                    host: SidebarHost {
                        id: host_id.clone(),
                        label: host_id.clone(),
                        availability: HostAvailability::Connecting,
                        blocked_reason: None,
                    },
                    disabled_reason: None,
                },
                machines: Vec::new(),
                capabilities: BTreeSet::new(),
                snapshot: None,
                projects: Vec::new(),
                project: String::new(),
                models: None,
                models_loading: false,
                model: None,
                platform: app.peers.platform_str().map(str::to_owned),
                reconnecting: false,
            });
            let mut snap = snap;
            if let Some(host) = live_hosts.iter().find(|h| h.id == host_id) {
                snap.host.host = host.clone();
            }
            aiden_feature_peers::remote_new_chat_view::remote_new_chat_view_in_frame::<App>(
                &snap,
                Some(composer_slot()),
                RemoteNewChatHandlers {
                    on_select_machine: Box::new(|s, id, _tx| {
                        if id == aiden_peer::LOCAL_HOST_ID {
                            s.navigate(Route::Home);
                        } else {
                            s.peers.open_remote_new_chat(id);
                            s.navigate(Route::parse(&format!("/host/{id}/new")));
                        }
                    }),
                    on_select_project: Box::new(|s, proj_id, _tx| {
                        if let Some(nc) = s.peers.active_new_chat.as_mut() {
                            nc.project = proj_id.to_owned();
                        }
                    }),
                    on_browse: Box::new(|s, _tx| open_folder_browser(s)),
                    on_retry: Box::new(|s, _tx| {
                        if let Some((_, ctrl)) = s.peers.active_new_chat_control.clone() {
                            drop(s.peers.run_async(async move { ctrl.retry_unresolved().await }));
                        }
                    }),
                    on_dismiss: Box::new(|s, _tx| {
                        if let Some((_, ctrl)) = s.peers.active_new_chat_control.clone() {
                            drop(s.peers.run_async(async move { ctrl.dismiss_unresolved().await }));
                        }
                    }),
                    on_open_chat: Box::new(move |s, cid, _tx| {
                        s.peers.open_remote_chat(&host_id, cid);
                        s.navigate(Route::parse(&format!("/host/{host_id}/chat/{cid}")));
                    }),
                    on_reconnect: Box::new(|s, hid, _tx| {
                        drop(s.peers.reconnect(hid));
                    }),
                    on_manage: Box::new(|s, _tx| {
                        s.settings_ui.section = SettingsSection::PeerHosts;
                        s.navigate(Route::Settings { section: Some(SettingsSection::PeerHosts.id().to_owned()) });
                    }),
                    on_model_menu: Box::new(|s, _tx| toggle_new_chat_menu(s, NewChatMenu::Model)),
                    on_machine_menu: Box::new(|s, _tx| toggle_new_chat_menu(s, NewChatMenu::Machine)),
                    on_project_menu: Box::new(|s, _tx| toggle_project_picker(s)),
                },
                remote_header_frame(app),
                &p,
                &t,
            )
        }
        None => col().child(text("Route not found").font(t.regular).color(p.text2)),
    }
}

/// NOTE O-peers2: applies pairing progress/results and settled project transfers to the window
/// (called from `App::poll`). Returns whether anything changed.
pub fn poll_background(s: &mut App) -> bool {
    // NOTE O-peers7: the sidebar store's frame (feed batches, reads, remount re-reads).
    let rows_changed = crate::peer_sidebar::tick(s);
    // The models query turns on once the new chat's host is online.
    s.peers.ensure_new_chat_models();
    let events = s.peers.take_background_events();
    let changed = rows_changed || !events.is_empty();
    for event in events {
        match event {
            PeerBackgroundEvent::Pairing(event) => {
                aiden_feature_settings::remote_access::peer_hosts::apply_peer_pairing_event(s, event);
            }
            PeerBackgroundEvent::BotChatOpened { request_id, result } => {
                crate::bots::sidebar::land_remote_chat(s, request_id, result);
            }
            PeerBackgroundEvent::NewChatModels { host_id, models } => {
                s.peers.new_chat_models_loaded(&host_id, models);
            }
            PeerBackgroundEvent::FolderRoots { host_id, roots } => folder_roots_loaded(s, &host_id, roots),
            PeerBackgroundEvent::FolderPage { host_id, location, first, page } => {
                folder_page_loaded(s, &host_id, &location, first, page);
            }
            PeerBackgroundEvent::FolderCreated { host_id, result } => folder_created(s, &host_id, result),
            PeerBackgroundEvent::CloneFinished { clone_id, host_id, outcome } => {
                // `onCreated`: open the paired computer's new chat in the cloned project.
                if let Some((workspace_id, _name)) = s.peers.clone_finished(&clone_id, outcome) {
                    s.peers.close_clone_dialog();
                    s.peers.open_remote_new_chat(&host_id);
                    if let Some(nc) = s.peers.active_new_chat.as_mut() {
                        nc.project = workspace_id;
                    }
                    s.navigate(Route::parse(&format!("/host/{host_id}/new")));
                }
            }
        }
    }
    // NOTE O-peers8: the new chat's send hold follows its host state between full syncs.
    sync_new_chat_readiness(s) || changed
}

/// Renders the `PeerProjectCloneDialog` modal overlay when open.
pub fn peer_clone_overlay(app: &App, look: &aiden_feature_settings::Look) -> Option<El> {
    let state = app.peers.clone_dialog.as_ref()?;
    if !state.open {
        return None;
    }
    peer_project_clone_dialog::<App>(
        state,
        &app.peers.cached_hosts,
        &app.peers.cached_statuses,
        app.viewport(),
        PeerProjectCloneHandlers {
            on_select_host: Box::new(|s, host_id, _tx| {
                if let Some(d) = s.peers.clone_dialog.as_mut() {
                    d.target_host_id = Some(host_id.to_owned());
                    d.place = None;
                }
            }),
            on_open_place: Box::new(|s, place, _tx| s.peers.clone_open_place(place)),
            on_load_more: Box::new(|s, _tx| s.peers.clone_load_more()),
            on_toggle_file: Box::new(|s, name| {
                if let Some(d) = s.peers.clone_dialog.as_mut() {
                    d.toggle_file(name);
                }
            }),
            on_submit: Box::new(|s, _tx| {
                let Some(host_id) = s.peers.clone_dialog.as_ref().and_then(|d| d.target_host_id.clone()) else {
                    return;
                };
                // NOTE O-peers2: the transfer runs off the UI thread; `poll_background` opens
                // the new chat once it lands.
                let _ = host_id;
                s.peers.clone_submit_begin();
            }),
            on_stop: Box::new(|s, _tx| s.peers.clone_stop()),
            on_close: Box::new(|s, _tx| s.peers.close_clone_dialog()),
        },
        &look.m,
        &look.p,
        &look.t,
    )
}

/// Renders the sidebar `RemoteHostStatusList` (below primary nav) when paired hosts exist.
pub fn sidebar_host_status(app: &App) -> Option<El> {
    // NOTE O-peers7: `peerHosts.hosts` from the mounted sidebar store (`usePeerHostSidebar`).
    let hosts = app.peers.sidebar_store.data.hosts.clone();
    if hosts.is_empty() {
        return None;
    }
    let (p, t, _) = crate::hosts::kit(app);
    let status_list = remote_host_status_list::<App>(
        &hosts,
        &aiden_peer::hosts::sidebar_remote_groups::SidebarMachineFilter::All,
        None,
        |s: &mut App, hid: &str, _tx: &mut Tx| {
            drop(s.peers.reconnect(hid));
        },
        |s: &mut App, _tx: &mut Tx| {
            s.settings_ui.section = SettingsSection::PeerHosts;
            s.navigate(Route::Settings { section: Some(SettingsSection::PeerHosts.id().to_owned()) });
        },
        &p,
        &t,
    );

    let mut wrap = col().key("sidebar-peer-hosts-section").w_full().gap(4.0);
    let wrap_is_empty = status_list.is_none();
    if let Some(sl) = status_list {
        wrap = wrap.child(sl);
    }
    // Paired computers' workspaces and chats are part of the outline (`peer_sidebar.rs` →
    // aiden-shell `SidebarModel`), as React's `combineSidebarRows` + `organizeSidebar`.
    if wrap_is_empty {
        return None;
    }
    Some(wrap)
}

/// Renders the sidebar footer `RemoteConnectionPopover` beside Settings when Remote Access is enabled
/// or paired devices exist (hidden otherwise so v0.1-v0.3 default sidebar goldens remain unchanged).
pub fn sidebar_connection_popover(app: &App) -> Option<El> {
    let snap_raw = app.services.remote.snapshot(None);
    let has_devices = !snap_raw.devices.is_empty();
    if !snap_raw.status.enabled && !has_devices {
        return None;
    }
    let (p, t, _) = crate::hosts::kit(app);
    let now_ms = app.env.clock.now_ms();
    // NOTE O-peers4: TS `groupRemoteDevices(devices, { serviceRunning })` (pending before first
    // contact, active only while the service runs, each group newest first).
    let grouped =
        aiden_feature_settings::remote_access::group_remote_devices(&snap_raw.devices, now_ms, snap_raw.status.running);
    let popover_devices = |devices: &[aiden_feature_settings::remote_access::RemoteDeviceView]| {
        devices
            .iter()
            .map(|d| PopoverRemoteDevice {
                id: d.id.clone(),
                name: d.name.clone(),
                device_type: d.device_type.clone(),
                last_seen_at: d.last_seen_at,
                revoked_at: d.revoked_at,
            })
            .collect::<Vec<_>>()
    };
    let groups = PopoverDeviceGroups {
        active: popover_devices(&grouped.active),
        pending: popover_devices(&grouped.pending),
        inactive: popover_devices(&grouped.inactive),
        previous: popover_devices(&grouped.previous),
    };
    let total_device_count = snap_raw.devices.len();
    let popover_snap = RemoteConnectionPopoverSnapshot {
        loading: false,
        available: true,
        enabled: snap_raw.status.enabled,
        running: snap_raw.status.running,
        error: snap_raw.status.error.clone(),
        groups,
        total_device_count,
        now_ms,
        platform: app.peers.platform_str().map(str::to_owned),
        settings_blocked_reason: app.sidebar.settings_blocked.clone(),
    };
    Some(remote_connection_popover::<App>(
        &popover_snap,
        &app.peers.popover,
        |s: &mut App, _tx: &mut Tx| {
            s.peers.popover.open = !s.peers.popover.open;
        },
        |s: &mut App, _tx: &mut Tx| {
            s.peers.popover.previous_open = !s.peers.popover.previous_open;
        },
        |s: &mut App, _tx: &mut Tx| {
            s.peers.popover.open = false;
            s.settings_ui.section = SettingsSection::RemoteAccess;
            s.navigate(Route::Settings { section: Some(SettingsSection::RemoteAccess.id().to_owned()) });
        },
        &p,
        &t,
    ))
}

/// Compact machine switcher control for new-chat view ("Choose where this chat runs"),
/// offering local computer, paired hosts, and "Add this project to another computer…" when the
/// active local workspace is a Git repository and at least one paired host supports cloning.
pub fn new_chat_machine_picker(app: &App) -> Option<El> {
    // A new chat may run on a paired Mac instead (chat-pane `machinePicker`); the composer bar
    // places it after the workspace chip.
    if app.open_chat_id().is_some() {
        return None;
    }
    machine_picker_trigger(app, aiden_peer::LOCAL_HOST_ID, app.composer_snap.is_generating)
}

/// Which new-chat picker menu is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewChatMenu {
    /// `RemoteMachinePicker`: "Run this chat on".
    Machine,
    /// NOTE O-peers7: `RemoteModelPicker`: the host's models, grouped by provider.
    Model,
}

/// The remote model chip's key (`remote_new_chat_view`), the model menu's anchor.
pub const NEW_CHAT_MODEL_TRIGGER_KEY: &str = "remote-new-model-chip";

fn model_choice_value(provider_id: &str, model_id: &str) -> String {
    format!("{provider_id}\u{1f}{model_id}")
}

/// The machine picker trigger's key (`data-new-chat-machine`).
pub const NEW_CHAT_MACHINE_TRIGGER_KEY: &str = "new-chat-machine-trigger";
const ADD_PROJECT_ROW: &str = "add-project";

/// The machines a new chat can run on (`useNewChatMachines`).
fn machines_for(app: &App) -> Vec<NewChatMachine> {
    new_chat_machines(&app.peers.cached_hosts, &app.peers.live_statuses(), app.peers.platform_str())
}

/// `RemoteMachinePicker`'s trigger: "Runs on {label}. Choose where this chat runs", the local
/// monitor or a host's globe, the label and a chevron. `None` when no paired Mac could run it.
pub fn machine_picker_trigger(app: &App, selected: &str, disabled: bool) -> Option<El> {
    let (p, t, _) = crate::hosts::kit(app);
    let open = matches!(app.peers.new_chat_menu, Some((NewChatMenu::Machine, _)));
    aiden_feature_peers::remote_new_chat_pickers::remote_machine_picker_trigger::<App>(
        &machines_for(app),
        selected,
        local_machine_label(app.peers.platform_str()),
        disabled,
        open,
        app.viewport().0,
        |s: &mut App, _tx: &mut Tx| toggle_new_chat_menu(s, NewChatMenu::Machine),
        &p,
        &t,
    )
}

fn toggle_new_chat_menu(app: &mut App, which: NewChatMenu) {
    app.peers.project_picker.open = false;
    app.peers.new_chat_menu = match app.peers.new_chat_menu {
        Some((open, _)) if open == which => None,
        _ => Some((which, aiden_ui::components::overlay::MenuState::default())),
    };
}

/// The local draft's Git project, which "Add this project to another computer…" offers to clone
/// (only a Git project can be cloned: never No workspace, a scratch folder or a plain folder).
fn clonable_draft_workspace(app: &App) -> Option<String> {
    let ws =
        app.composer_snap.active_workspace_id.as_deref().and_then(|id| app.workspaces.iter().find(|w| w.id == id))?;
    let folder = (!ws.no_workspace).then_some(ws.folder_path.as_deref()).flatten().filter(|f| !f.is_empty())?;
    // TS `git.data?.isRepo === true`: the draft folder is inside a Git work tree (the same read
    // the top bar's Git chip uses; asked directly while that read is for another folder).
    let probe = &app.environment_ui.git_probe;
    let is_repo = if probe.folder.as_deref() == Some(folder) {
        probe.is_repo
    } else {
        crate::environment_ui::probe_git_info(std::path::Path::new(folder)).is_repo
    };
    is_repo.then(|| ws.id.clone())
}

fn new_chat_menu_entries(app: &App, which: NewChatMenu) -> Vec<aiden_ui::components::overlay::MenuEntry> {
    use aiden_ui::components::overlay::{MenuEntry, MenuItem};
    let selected = match active_peer_route(app) {
        Some(PeerRoute::NewChat { host_id }) => host_id,
        _ => aiden_peer::LOCAL_HOST_ID.to_owned(),
    };
    match which {
        NewChatMenu::Machine => {
            let mut out = vec![
                MenuEntry::Label("Run this chat on".to_owned()),
                MenuEntry::Radio {
                    item: MenuItem::new(aiden_peer::LOCAL_HOST_ID, local_machine_label(app.peers.platform_str()))
                        .icon(&aiden_icons::lucide::MONITOR),
                    checked: selected == aiden_peer::LOCAL_HOST_ID,
                },
            ];
            for machine in machines_for(app) {
                let mut item = MenuItem::new(&machine.host.id, &machine.host.label)
                    .icon(&aiden_icons::lucide::GLOBE)
                    .disabled(machine.disabled_reason.is_some() && machine.host.id != selected);
                if let Some(reason) = &machine.disabled_reason {
                    item = item.detail(reason.clone());
                }
                out.push(MenuEntry::Radio { item, checked: machine.host.id == selected });
            }
            if selected == aiden_peer::LOCAL_HOST_ID && clonable_draft_workspace(app).is_some() {
                out.push(MenuEntry::Separator);
                out.push(MenuEntry::Item(MenuItem::new(ADD_PROJECT_ROW, "Add this project to another computer…")));
            }
            out
        }
        NewChatMenu::Model => {
            let Some(nc) = app.peers.active_new_chat.as_ref() else {
                return Vec::new();
            };
            let providers = aiden_feature_peers::remote_new_chat_view::remote_model_picker_providers(
                nc.models.as_ref(),
                nc.model.as_ref(),
            );
            let mut out = Vec::new();
            for (index, provider) in providers.iter().enumerate() {
                if index > 0 {
                    out.push(MenuEntry::Separator);
                }
                out.push(MenuEntry::Label(provider.label.clone()));
                for entry in &provider.models {
                    let mut item = MenuItem::new(&model_choice_value(&provider.id, &entry.id), &entry.label);
                    if let Some(logo) = aiden_icons::provider_logo(&provider.id) {
                        item = item.icon(&logo.icon);
                    }
                    let checked =
                        nc.model.as_ref().is_some_and(|m| m.provider_id == provider.id && m.model_id == entry.id);
                    out.push(MenuEntry::Radio { item, checked });
                }
            }
            out
        }
    }
}

fn select_new_chat_menu_row(app: &mut App, which: NewChatMenu, id: &str) {
    app.peers.new_chat_menu = None;
    match which {
        NewChatMenu::Machine => {
            if id == ADD_PROJECT_ROW {
                if let Some(ws_id) = clonable_draft_workspace(app) {
                    app.peers.open_clone_dialog(&ws_id);
                }
            } else if id == aiden_peer::LOCAL_HOST_ID {
                if active_peer_route(app).is_some() {
                    app.navigate(Route::Home);
                }
            } else {
                app.peers.open_remote_new_chat(id);
                app.navigate(Route::parse(&format!("/host/{id}/new")));
            }
        }
        NewChatMenu::Model => {
            if let Some((provider_id, model_id)) = id.split_once('\u{1f}')
                && let Some(nc) = app.peers.active_new_chat.as_mut()
            {
                nc.model = Some(aiden_peer::hosts::host_resources::HostModelChoice {
                    provider_id: provider_id.to_owned(),
                    model_id: model_id.to_owned(),
                });
            }
        }
    }
}

/// The open new-chat picker menu, opening upward from its trigger (`side="top" align="start"`).
pub fn new_chat_menu_overlay(app: &App) -> Option<El> {
    use aiden_ui::components::overlay::{MenuHandlers, menu};
    if app.peers.project_picker.open {
        return project_picker_overlay(app);
    }
    let (which, state) = app.peers.new_chat_menu.as_ref()?;
    let which = *which;
    let (focus_anchor, position_anchor, label, width) = match which {
        NewChatMenu::Machine => {
            (NEW_CHAT_MACHINE_TRIGGER_KEY, NEW_CHAT_MACHINE_TRIGGER_KEY, "Run this chat on", 320.0_f32)
        }
        // `w-[min(18rem,…)]`, `side="top" align="end"`. Anchor to the composer box top edge so the
        // menu clears the composer textarea instead of covering typed draft text.
        NewChatMenu::Model => (NEW_CHAT_MODEL_TRIGGER_KEY, aiden_feature_composer::COMPOSER_KEY, "Model", 288.0_f32),
    };
    let align = if which == NewChatMenu::Model { rune::Align::End } else { rune::Align::Start };
    let entries = new_chat_menu_entries(app, which);
    let (p, t, m) = crate::hosts::kit(app);
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(move |s: &mut App, id: &str, _tx: &mut Tx| select_new_chat_menu_row(s, which, id)),
        highlight: std::rc::Rc::new(|s: &mut App, row: Option<usize>| {
            if let Some((_, menu)) = &mut s.peers.new_chat_menu {
                menu.hover(row);
            }
        }),
        dismiss: Box::new(|s: &mut App, _| s.peers.new_chat_menu = None),
    };
    let width = width.min((app.viewport().0 - 32.0).max(192.0));
    let offset = if which == NewChatMenu::Model { 44.0 } else { 6.0 };
    Some(
        menu("new-chat-menu", focus_anchor, &entries, state.highlighted, handlers, &m, &p, &t)
            .label(label)
            .w(width)
            .anchored(position_anchor, rune::Side::Top, align, offset)
            .raise(),
    )
}

// ---------------------------------------------------------------------------------------------
// NOTE O-peers8: the new remote chat's composer (`RemoteNewChatPane`'s `Composer`): the machine
// and project pickers in the context bar (`remoteContext`), the host's model picker in the action
// row (`modelPicker`, with no thinking control), and the folder browser behind "Choose a folder
// on {host}…" (`RemoteFolderBrowserDialog`).

/// The open new remote chat and its host, when the window shows `/host/<id>/new`.
fn open_new_chat(app: &App) -> Option<RemoteNewChatViewSnapshot> {
    let Some(PeerRoute::NewChat { host_id }) = active_peer_route(app) else { return None };
    app.peers.new_chat_view_snapshot().filter(|nc| nc.host.host.id == host_id)
}

/// `remoteContext`: `RemoteMachinePicker` then `RemoteProjectPicker` on the new chat's host.
pub fn new_chat_remote_context(app: &App) -> Option<El> {
    let nc = open_new_chat(app)?;
    let (p, t, _) = crate::hosts::kit(app);
    let starting = nc.snapshot.as_ref().is_some_and(|s| s.starting);
    let host = &nc.host.host;
    let mut bar = rune::row().items_center().gap(2.0).min_w(0.0).shrink();
    if let Some(machine) = machine_picker_trigger(app, &host.id, starting) {
        bar = bar.child(machine);
    }
    bar = bar.child(aiden_feature_peers::remote_new_chat_pickers::remote_project_picker_trigger::<App>(
        &host.label,
        &nc.projects,
        &nc.project,
        starting || nc.host.disabled_reason.is_some(),
        app.peers.project_picker.open,
        app.viewport().0,
        |s: &mut App, _tx: &mut Tx| toggle_project_picker(s),
        &p,
        &t,
    ));
    Some(bar)
}

/// The composer's model slot on `/host/<id>/new`: `RemoteModelPicker`; the thinking slot is
/// empty (the composer gets no `thinkingControl`). `None` when the window shows no new remote chat.
pub fn new_chat_composer_slot(app: &App, slot: aiden_feature_composer::ComposerSlot) -> Option<Option<El>> {
    let nc = open_new_chat(app)?;
    match slot {
        aiden_feature_composer::ComposerSlot::ModelTrigger => {
            let (p, t, _) = crate::hosts::kit(app);
            let open = matches!(app.peers.new_chat_menu, Some((NewChatMenu::Model, _)));
            Some(Some(aiden_feature_peers::remote_new_chat_pickers::remote_model_picker_trigger::<App>(
                &nc.host.host.label,
                nc.models.as_ref(),
                nc.models_loading,
                nc.model.as_ref(),
                nc.snapshot.as_ref().is_some_and(|s| s.starting),
                open,
                app.viewport().0,
                |s: &mut App, _tx: &mut Tx| toggle_new_chat_menu(s, NewChatMenu::Model),
                &p,
                &t,
            )))
        }
        aiden_feature_composer::ComposerSlot::ThinkingControl => Some(None),
        aiden_feature_composer::ComposerSlot::ApprovalCard => None,
    }
}

/// The new chat's readiness (`sendBlockedReason` → `ready` / `readinessMessage`).
/// Returns whether readiness changed. Recomputed on every background tick too, so the
/// hold lifts as soon as the host's project list, models or snapshot arrive.
fn sync_new_chat_readiness(app: &mut App) -> bool {
    let Some(nc) = open_new_chat(app) else { return false };
    let blocked = remote_new_chat_send_blocked_reason(&nc);
    let snap = &mut app.composer_snap;
    let changed = snap.ready != blocked.is_none() || snap.readiness_message != blocked || snap.has_messages;
    snap.ready = blocked.is_none();
    snap.readiness_message = blocked;
    snap.readiness_settings_section = None;
    snap.has_messages = false;
    changed
}

fn toggle_project_picker(app: &mut App) {
    app.peers.new_chat_menu = None;
    if app.peers.project_picker.open {
        app.peers.project_picker.open = false;
    } else {
        app.peers.project_picker.open();
    }
}

fn project_picker_rows(app: &App) -> Vec<aiden_feature_peers::remote_new_chat_pickers::RemoteProjectPick> {
    let Some(nc) = open_new_chat(app) else { return Vec::new() };
    let can_create = nc.capabilities.contains(&HostChatCapability::CreateWorkspace);
    aiden_feature_peers::remote_new_chat_pickers::remote_project_picker_rows(
        &nc.host.host.label,
        &nc.projects,
        can_create,
        can_create && nc.capabilities.contains(&HostChatCapability::BrowseFolders),
        app.peers.project_picker.query.text.trim(),
    )
}

fn project_picked(app: &mut App, pick: aiden_feature_peers::remote_new_chat_pickers::RemoteProjectPick) {
    use aiden_feature_peers::remote_new_chat_pickers::RemoteProjectPick;
    app.peers.project_picker.open = false;
    match pick {
        RemoteProjectPick::Project(id) => {
            if let Some(nc) = app.peers.active_new_chat.as_mut() {
                nc.project = id;
            }
        }
        RemoteProjectPick::Browse => open_folder_browser(app),
    }
}

fn project_picker_overlay(app: &App) -> Option<El> {
    use aiden_feature_peers::remote_new_chat_pickers::{RemoteProjectPickerHandlers, remote_project_picker_popover};
    let nc = open_new_chat(app)?;
    let (p, t, m) = crate::hosts::kit(app);
    let can_create = nc.capabilities.contains(&HostChatCapability::CreateWorkspace);
    Some(remote_project_picker_popover::<App>(
        &nc.host.host.label,
        &nc.projects,
        &nc.project,
        can_create,
        can_create && nc.capabilities.contains(&HostChatCapability::BrowseFolders),
        &app.peers.project_picker,
        RemoteProjectPickerHandlers {
            state: |s: &mut App| &mut s.peers.project_picker,
            pick: std::rc::Rc::new(|s: &mut App, pick, _tx: &mut Tx| project_picked(s, pick)),
            dismiss: std::rc::Rc::new(|s: &mut App, _tx: &mut Tx| s.peers.project_picker.open = false),
            rows: std::rc::Rc::new(project_picker_rows),
        },
        app.viewport().0,
        &m,
        &p,
        &t,
    ))
}

/// `setBrowsing(true)`: opens the dialog and reads the host's shared roots
/// (`useQuery(hostQueryKeys.browser(host), adapter.roots)`).
fn open_folder_browser(app: &mut App) {
    let Some((adapter, _)) = app.peers.active_new_chat_control.clone() else { return };
    app.peers.folder_browser = Some(aiden_feature_peers::remote_new_chat_pickers::RemoteFolderBrowserState::opened());
    let events = Arc::clone(&app.peers.background);
    let wake = Arc::clone(&app.peers.ui_wake);
    let host_id = adapter.host_id().to_owned();
    app.peers.spawn(async move {
        adapter.ready().await;
        let roots = aiden_peer::hosts::host_chat_adapter::host_result_value(adapter.roots().await)
            .map_err(|error| error.message);
        lock(&events).push(PeerBackgroundEvent::FolderRoots { host_id, roots });
        wake();
    });
}

/// `RemoteFolderList.onOpen` / `onLoadMore`: reads a page of a folder's subfolders.
fn read_folder_page(app: &mut App, location: String, cursor: Option<String>) {
    let Some((adapter, _)) = app.peers.active_new_chat_control.clone() else { return };
    let events = Arc::clone(&app.peers.background);
    let wake = Arc::clone(&app.peers.ui_wake);
    let host_id = adapter.host_id().to_owned();
    app.peers.spawn(async move {
        adapter.ready().await;
        let page = aiden_peer::hosts::host_chat_adapter::host_result_value(
            adapter.children(&location, cursor.as_deref()).await,
        )
        .map_err(|error| error.message);
        lock(&events).push(PeerBackgroundEvent::FolderPage { host_id, location, first: cursor.is_none(), page });
        wake();
    });
}

fn folder_browser_for<'a>(
    app: &'a mut App,
    host_id: &str,
) -> Option<&'a mut aiden_feature_peers::remote_new_chat_pickers::RemoteFolderBrowserState> {
    let open_host = app.peers.active_new_chat_control.as_ref().map(|(adapter, _)| adapter.host_id().to_owned());
    if open_host.as_deref() != Some(host_id) {
        return None;
    }
    app.peers.folder_browser.as_mut()
}

fn folder_roots_loaded(app: &mut App, host_id: &str, roots: Result<Vec<HostBrowserRoot>, String>) {
    let Some(browser) = folder_browser_for(app, host_id) else { return };
    browser.roots_loading = false;
    match roots {
        Ok(roots) => {
            browser.roots = Some(roots);
            browser.roots_error = None;
        }
        Err(error) => browser.roots_error = Some(error),
    }
}

fn folder_page_loaded(
    app: &mut App,
    host_id: &str,
    location: &str,
    first: bool,
    page: Result<aiden_peer::hosts::host_resources::HostBrowserPage, String>,
) {
    let Some(browser) = folder_browser_for(app, host_id) else { return };
    // A late page of a folder the person already left is dropped (the query key moved on).
    if browser.place.as_ref().map(|place| place.location.location.as_str()) != Some(location) {
        return;
    }
    browser.loading = false;
    match page {
        Ok(page) => {
            if first {
                browser.pages = vec![page];
            } else {
                browser.pages.push(page);
            }
            browser.error = None;
        }
        Err(error) => browser.error = Some(error),
    }
}

/// `chooseFolder`: the control mints the single-use selection just before spending it, and
/// replays it after a lost answer.
fn choose_folder(app: &mut App) {
    let Some((adapter, ctrl)) = app.peers.active_new_chat_control.clone() else { return };
    let Some(place) = app.peers.folder_browser.as_ref().and_then(|b| b.place.clone()) else { return };
    if let Some(browser) = app.peers.folder_browser.as_mut() {
        browser.busy = true;
    }
    let choice = aiden_peer::hosts::remote_new_chat::host_folder_choice(&place);
    let events = Arc::clone(&app.peers.background);
    let wake = Arc::clone(&app.peers.ui_wake);
    let host_id = adapter.host_id().to_owned();
    app.peers.spawn(async move {
        let result = ctrl.create_folder_workspace(&choice).await;
        lock(&events).push(PeerBackgroundEvent::FolderCreated { host_id, result });
        wake();
    });
}

fn folder_created(
    app: &mut App,
    host_id: &str,
    result: Result<aiden_peer::hosts::host_resources::HostCreatedWorkspace, HostChatControlError>,
) {
    if folder_browser_for(app, host_id).is_none() {
        return;
    }
    match result {
        Ok(workspace) => {
            // `adopt`: offered until the host's feed lists it, and chosen.
            app.peers.new_chat_created.retain(|p| p.id != workspace.id);
            app.peers.new_chat_created.insert(
                0,
                RemoteProjectChoice { id: workspace.id.clone(), name: workspace.name.clone(), detail: None },
            );
            if let Some(nc) = app.peers.active_new_chat.as_mut() {
                nc.project = workspace.id;
            }
            app.peers.folder_browser = None;
        }
        Err(error) => {
            if let Some(browser) = app.peers.folder_browser.as_mut() {
                browser.busy = false;
            }
            let label = app.peers.live_host(host_id).label;
            let message = if aiden_peer::hosts::host_chat_adapter::is_outcome_unknown(&error) {
                format!(
                    "{label} didn't confirm the new project. Choose the folder again to check; it won't create a second one."
                )
            } else if error.message.is_empty() {
                "That folder could not be used.".to_owned()
            } else {
                error.message
            };
            app.toast_error_now(&message, None);
        }
    }
}

/// The new chat's `RemoteFolderBrowserDialog`, while open.
pub fn folder_browser_overlay(app: &App) -> Option<El> {
    use aiden_feature_peers::remote_new_chat_pickers::{RemoteFolderBrowserHandlers, remote_folder_browser_dialog};
    let browser = app.peers.folder_browser.as_ref()?;
    let nc = open_new_chat(app)?;
    let (p, t, m) = crate::hosts::kit(app);
    Some(remote_folder_browser_dialog::<App>(
        browser,
        &nc.host.host.label,
        app.viewport(),
        RemoteFolderBrowserHandlers {
            on_open: std::rc::Rc::new(|s: &mut App, place, _tx: &mut Tx| {
                let Some(browser) = s.peers.folder_browser.as_mut() else { return };
                browser.place = place.clone();
                browser.pages.clear();
                browser.error = None;
                browser.loading = place.is_some();
                if let Some(place) = place {
                    read_folder_page(s, place.location.location, None);
                }
            }),
            on_load_more: Box::new(|s: &mut App, _tx: &mut Tx| {
                let Some(browser) = s.peers.folder_browser.as_mut() else { return };
                let (Some(place), Some(cursor)) =
                    (browser.place.clone(), browser.pages.last().and_then(|page| page.next_cursor.clone()))
                else {
                    return;
                };
                browser.loading = true;
                read_folder_page(s, place.location.location, Some(cursor));
            }),
            on_confirm: Box::new(|s: &mut App, _tx: &mut Tx| choose_folder(s)),
            on_close: std::rc::Rc::new(|s: &mut App, _tx: &mut Tx| s.peers.folder_browser = None),
        },
        &m,
        &p,
        &t,
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test fixtures fail loudly")]
mod fix_peers_tests {
    use super::*;

    #[test]
    fn the_pairing_device_name_is_the_host_name_up_to_80_utf16_units() {
        assert_eq!(peer_device_name("studio-linux"), "studio-linux");
        assert_eq!(peer_device_name(""), "Aiden desktop");
        assert_eq!(peer_device_name(&"m".repeat(100)), "m".repeat(80));
        // `slice(0, 80)` counts UTF-16 units: 40 two-unit characters fill it.
        assert_eq!(peer_device_name(&"😀".repeat(50)).chars().count(), 40);
    }

    #[test]
    fn a_connection_request_without_the_runtime_refuses_instead_of_pairing_without_its_match_code() {
        let dir = tempfile::tempdir().unwrap();
        let user_data = dir.path().join("userData");
        let roots = aiden_config::ConfigRoots {
            portable: dir.path().join("aiden"),
            user_data: user_data.clone(),
            home: dir.path().join("home"),
        };
        for path in [&roots.portable, &roots.user_data, &roots.home] {
            std::fs::create_dir_all(path).unwrap();
        }
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::SystemClock::new());
        let remote =
            Arc::new(crate::remote_access::DesktopRemoteHost::new(crate::remote_access::DesktopRemoteConfig {
                user_data: user_data.clone(),
                app_version: "0.1.0".to_owned(),
                platform: Platform::current(),
                clock: Arc::clone(&clock),
                profile: aiden_profile::RuntimeProfileId::Development,
                loopback_only: true,
                diagnostics: None,
            }));
        let mut peers = DesktopPeersHost::new(
            user_data,
            Platform::current(),
            "0.1.0".to_owned(),
            clock,
            remote,
            Arc::new(aiden_config::PortableConfigStores::new(roots, aiden_config::StoreHooks::default())),
            Arc::new(|| {}),
            None,
            Arc::new(aiden_secrets::MemorySafeStorage::new(b"peers-test")),
        );
        let attempt = "attempt_1";
        assert!(
            !peers.pair_begin(
                aiden_feature_settings::remote_access::peer_hosts::PeerPairBegin::Request {
                    device_id: "device_x".to_owned(),
                    replace_host_id: None,
                },
                attempt,
            ),
            "no runtime yet: the background pairing cannot start"
        );
        match peers.pair_request("device_x", None, attempt) {
            PeerPairingResult::Err { outcome: PeerPairingFailure::Failed { message }, .. } => {
                assert_eq!(message, PAIR_REQUEST_NOT_READY);
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(peers.cached_hosts.is_empty());
    }
}

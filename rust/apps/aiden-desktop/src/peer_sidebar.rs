//! NOTE O-peers7: the desktop's `usePeerHostSidebar` (TS `chat-sidebar.tsx`): the ported store
//! [`PeerHostSidebarSync`] mounted while the chat shell shows (Settings replaces it, as in React),
//! reading the in-process registry and manager through the same IPC shape
//! (`remote:peersList`, `remote:peerHostStatuses`, `remote:peerHostFeed` and the
//! `remote:peers-changed` / `remote:peer-host-state` / `remote:host-feed` broadcasts). Each host's
//! feed broadcasts are applied once per frame by `PeerHostFeedBatcher`; statuses go through
//! `PeerHostStatusSync`. Its rows go through `remoteSidebarRows` + `combineSidebarRows` into the
//! shared aiden-shell outline, which organizes them with this computer's rows.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_feature_peers::use_peer_host_sidebar::{
    PeerHostQueryCache, PeerHostSidebarData, PeerHostSidebarSync, PeerHostsApi,
};
use aiden_peer::hosts::host_chat_adapter::{
    HostAvailability, HostChatAdapter as _, HostChatCapability, HostChatControlError, HostChatRenameInput, Unsubscribe,
};
use aiden_peer::hosts::peer_host_feed_state::FrameScheduleFn;
use aiden_peer::hosts::remote_host_adapter::{RemoteHostAdapter, remote_host_capabilities};
use aiden_peer::hosts::sidebar_remote_groups::{
    LocalSidebarProject, RemoteChatRowActionId, RemoteSidebarChat, SidebarChatMember, SidebarMachineFilter,
    SidebarProjectGrouping, SidebarProjectMember, effective_machine_filter, project_entry_machine_labels,
    remote_chat_row_actions,
};
use aiden_peer::manager::PeerHostManager;
use aiden_peer::registry::PeerHostRegistry;
use aiden_peer::types::{
    PeerHostFeedMessage, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerRepositoryIdentity,
};
use aiden_shell::host::{SidebarChat, SidebarMachines, SidebarRemoteChatRef, SidebarRemoteProject, SidebarRemoteRows};
use aiden_shell::row_menus::{RemoteRowAction, RemoteRowActionId};
use aiden_shell_core::inbox;
use aiden_shell_core::sidebar::organize as shell_organize;
use rune::Tx;

use crate::app::App;
use crate::peers::{FeedListenerList, PeerRoute, PeerTestFaults, StateListenerList, active_peer_route};
use crate::remote_chat::background;

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `peerHostsApi` over this window's registry and manager.
pub struct DesktopPeerHostsApi {
    pub registry: Arc<PeerHostRegistry>,
    pub manager: Arc<PeerHostManager>,
    pub state_listeners: StateListenerList,
    pub feed_listeners: FeedListenerList,
    pub next_id: Arc<AtomicU64>,
    pub faults: Arc<Mutex<PeerTestFaults>>,
    pub rt_handle: Arc<Mutex<Option<tokio::runtime::Handle>>>,
}

impl DesktopPeerHostsApi {
    #[allow(clippy::expect_used, reason = "the fallback runtime only runs before App::start attaches one")]
    fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        {
            return tokio::task::block_in_place(|| handle.block_on(fut));
        }
        if let Some(handle) = guard(&self.rt_handle).clone() {
            return handle.block_on(fut);
        }
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("peer sidebar runtime").block_on(fut)
    }
}

impl PeerHostsApi for DesktopPeerHostsApi {
    fn list(&self) -> Result<Vec<PeerHostView>, String> {
        {
            let faults = guard(&self.faults);
            if let Some(err) = &faults.list_error {
                return Err(err.clone());
            }
            if let Some(hosts) = &faults.override_hosts {
                return Ok(hosts.clone());
            }
        }
        let registry = Arc::clone(&self.registry);
        self.block_on(async move { registry.list().await }).map_err(|e| e.to_string())
    }

    fn statuses(&self) -> Result<Vec<PeerHostStatus>, String> {
        if let Some(statuses) = &guard(&self.faults).override_statuses {
            return Ok(statuses.clone());
        }
        Ok(self.manager.statuses())
    }

    fn feed(&self, host_id: &str) -> Result<Option<PeerHostFeedSnapshot>, String> {
        self.manager.feed_snapshot(host_id)
    }

    fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        let id = self.registry.on_changed(listener);
        let registry = Arc::clone(&self.registry);
        Box::new(move || registry.off_changed(id))
    }

    fn on_host_state(&self, listener: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        guard(&self.state_listeners).push((id, listener));
        let list = Arc::clone(&self.state_listeners);
        Box::new(move || guard(&list).retain(|(entry, _)| *entry != id))
    }

    fn on_host_feed(&self, listener: Arc<dyn Fn(PeerHostFeedMessage) + Send + Sync>) -> Unsubscribe {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        guard(&self.feed_listeners).push((id, listener));
        let list = Arc::clone(&self.feed_listeners);
        Box::new(move || guard(&list).retain(|(entry, _)| *entry != id))
    }
}

/// How long a local workspace's repository identity stays fresh (`staleTime: 60_000`).
const REPOSITORY_IDENTITY_STALE_MS: i64 = 60_000;

/// `useLocalRepositoryIdentities`: this computer's repository identity per workspace, read only
/// while a cross-machine grouping asks for it. The Git status read runs off the window's thread;
/// until it lands the workspace has no identity.
#[derive(Default)]
struct LocalRepositoryIdentities {
    asked_at: BTreeMap<String, i64>,
}

impl LocalRepositoryIdentities {
    /// The folders of `asked` whose identity is missing or stale, marked as asked at `now`.
    fn due(&mut self, asked: Vec<(String, PathBuf)>, now: i64) -> Vec<PathBuf> {
        self.asked_at.retain(|id, _| asked.iter().any(|(workspace_id, _)| workspace_id == id));
        let is_due = |id: &String| {
            self.asked_at.get(id).is_none_or(|at| now.saturating_sub(*at) >= REPOSITORY_IDENTITY_STALE_MS)
        };
        let due: Vec<(String, PathBuf)> = asked.into_iter().filter(|(id, _)| is_due(id)).collect();
        self.asked_at.extend(due.iter().map(|(id, _)| (id.clone(), now)));
        due.into_iter().map(|(_, folder)| folder).collect()
    }
}

type FrameQueue = Arc<Mutex<Vec<(u64, Box<dyn FnOnce() + Send + Sync>)>>>;

/// The sidebar store as the window keeps it: the query cache outlives a mount.
pub struct PeerSidebarStore {
    api: Arc<DesktopPeerHostsApi>,
    cache: Arc<Mutex<PeerHostQueryCache>>,
    frames: FrameQueue,
    schedule: FrameScheduleFn,
    mounted: Option<PeerHostSidebarSync>,
    identities: LocalRepositoryIdentities,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// The last render (`peerHosts`).
    pub data: PeerHostSidebarData,
    /// Paired computers' rows for the outline; `None` while no computer is paired.
    pub rows: Option<SidebarRemoteRows>,
}

impl PeerSidebarStore {
    pub fn new(api: DesktopPeerHostsApi, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let frames: FrameQueue = Arc::new(Mutex::new(Vec::new()));
        let next = Arc::new(AtomicU64::new(1));
        // `animationFrame`: the callback runs on the window's next frame (`poll`).
        let schedule: FrameScheduleFn = {
            let frames = Arc::clone(&frames);
            let wake = Arc::clone(&wake);
            Arc::new(move |callback| {
                let id = next.fetch_add(1, Ordering::SeqCst);
                guard(&frames).push((id, callback));
                wake();
                let frames = Arc::clone(&frames);
                Box::new(move || guard(&frames).retain(|(entry, _)| *entry != id))
            })
        };
        Self {
            api: Arc::new(api),
            cache: PeerHostQueryCache::new(),
            frames,
            schedule,
            mounted: None,
            identities: LocalRepositoryIdentities::default(),
            wake,
            data: PeerHostSidebarData::default(),
            rows: None,
        }
    }

    /// Mounts or unmounts the store with the chat shell, runs the due frame, renders it and
    /// re-projects the outline's remote rows. Returns whether the rows changed.
    fn tick(&mut self, shell_shown: bool) -> bool {
        if !shell_shown {
            if let Some(mut store) = self.mounted.take() {
                store.unmount();
            }
            return false;
        }
        let store = self.mounted.get_or_insert_with(|| {
            PeerHostSidebarSync::mount(
                Arc::clone(&self.api) as Arc<dyn PeerHostsApi>,
                Arc::clone(&self.cache),
                Arc::clone(&self.schedule),
            )
        });
        let due: Vec<_> = std::mem::take(&mut *guard(&self.frames));
        for (_, callback) in due {
            callback();
        }
        let data = store.render();
        let changed = data != self.data;
        self.data = data;
        changed
    }
}

/// Runs the sidebar store for this frame and refreshes `app.peers.sidebar_store.rows` (called from
/// `peers::poll_background`). Returns whether the outline must redraw.
pub fn tick(s: &mut App) -> bool {
    let shell_shown = !matches!(s.route(), aiden_shell_core::route::Route::Settings { .. });
    let (views, statuses) = (s.peers.sidebar_store.data.views.clone(), s.peers.sidebar_store.data.statuses.clone());
    let changed = s.peers.sidebar_store.tick(shell_shown);
    if !shell_shown {
        return false;
    }
    if changed {
        let now = &s.peers.sidebar_store.data;
        if now.views != views || now.statuses != statuses {
            // The window's own copy (the Bots list, New chat's computers) follows the same change:
            // after a relaunch nothing else reads the saved computers until Settings opens.
            s.peers.refresh_sync();
        }
        crate::bots::sidebar::refresh_remote(s);
    }
    let data = s.peers.sidebar_store.data.clone();
    s.peers.sidebar.apply(&data);
    settle_triage(s);
    refresh_rows(s) || changed
}

/// Projects the outline's remote half again. Returns whether it changed.
pub fn refresh_rows(s: &mut App) -> bool {
    let asked = RefCell::new(Vec::new());
    let rows = remote_rows(s, &asked);
    read_local_identities(s, asked.into_inner());
    let changed = rows != s.peers.sidebar_store.rows;
    s.peers.sidebar_store.rows = rows;
    changed
}

/// Drops this device's optimistic triage once a computer reports the same entry or a newer one.
fn settle_triage(s: &mut App) {
    if s.inbox.ctrl.overlay.is_empty() {
        return;
    }
    let reported = s
        .peers
        .sidebar
        .remote_rows(None)
        .into_iter()
        .flat_map(|rows| rows.chats)
        .filter_map(|chat| Some((chat.key, shell_triage(chat.triage.as_ref()?))))
        .collect();
    s.inbox.ctrl.settle_overlay(Some(&reported));
}

pub fn shell_triage(entry: &aiden_peer::hosts::sidebar_remote_groups::ChatTriageEntry) -> inbox::ChatTriageEntry {
    inbox::ChatTriageEntry {
        revision: entry.revision as f64,
        updated_at: entry.updated_at as f64,
        pinned_at: entry.pinned_at.map(|t| t as f64),
        done_at: entry.done_at.map(|t| t as f64),
        snoozed_until: entry.snoozed_until.map(|t| t as f64),
    }
}

/// The outline's computer filter as the peer rows read it.
pub fn peer_filter(filter: &shell_organize::SidebarMachineFilter) -> SidebarMachineFilter {
    match filter {
        shell_organize::SidebarMachineFilter::All => SidebarMachineFilter::All,
        shell_organize::SidebarMachineFilter::Local => SidebarMachineFilter::Local,
        shell_organize::SidebarMachineFilter::Host(key) => {
            SidebarMachineFilter::Host(key.strip_prefix("host:").unwrap_or(key).to_owned())
        }
    }
}

pub fn peer_grouping(grouping: shell_organize::SidebarProjectGrouping) -> SidebarProjectGrouping {
    match grouping {
        shell_organize::SidebarProjectGrouping::Separate => SidebarProjectGrouping::Separate,
        shell_organize::SidebarProjectGrouping::Repository => SidebarProjectGrouping::Repository,
        shell_organize::SidebarProjectGrouping::RepositoryPath => SidebarProjectGrouping::RepositoryPath,
    }
}

fn machines(s: &App, filter: &SidebarMachineFilter) -> SidebarMachines {
    SidebarMachines {
        hosts: s.peers.sidebar.hosts().into_iter().map(|h| (h.id, h.label)).collect(),
        filter: match filter {
            SidebarMachineFilter::All => shell_organize::SidebarMachineFilter::All,
            SidebarMachineFilter::Local => shell_organize::SidebarMachineFilter::Local,
            SidebarMachineFilter::Host(id) => shell_organize::SidebarMachineFilter::Host(format!("host:{id}")),
        },
        grouping: match s.peers.sidebar.grouping {
            SidebarProjectGrouping::Separate => shell_organize::SidebarProjectGrouping::Separate,
            SidebarProjectGrouping::Repository => shell_organize::SidebarProjectGrouping::Repository,
            SidebarProjectGrouping::RepositoryPath => shell_organize::SidebarProjectGrouping::RepositoryPath,
        },
    }
}

/// A paired computer's chat as its last summary reported it.
pub fn remote_chat(s: &App, host_id: &str, chat_id: &str) -> Option<RemoteSidebarChat> {
    let open = match active_peer_route(s) {
        Some(PeerRoute::Chat { host_id, chat_id }) => Some((host_id, chat_id)),
        _ => None,
    };
    let rows = s.peers.sidebar.remote_rows(open.as_ref().map(|(h, c)| (h.as_str(), c.as_str())));
    rows.into_iter().flat_map(|r| r.chats).find(|c| c.host_id == host_id && c.chat_id == chat_id)
}

/// A connection to a paired computer for one sidebar write; `None` when it is no longer paired.
/// Await its `ready()` before the write, and dispose of it after.
pub fn open_adapter(s: &App, host_id: &str) -> Option<Arc<RemoteHostAdapter>> {
    let view = s.peers.sidebar.views.iter().find(|v| v.id == host_id)?;
    Some(s.peers.host_adapter(view))
}

pub const UNPAIRED: &str = "That computer is no longer paired with this one.";
const MARK_READ_FAILED: &str = "Aiden could not mark that chat read.";

/// `sendRemoteChatRead`: reads through the newest reply the row's summary reported. `then` gets the
/// other computer's answer in a later poll.
pub fn send_chat_read(
    s: &mut App,
    chat: RemoteSidebarChat,
    then: impl FnOnce(&mut App, Result<(), String>) + Send + 'static,
) {
    let Some(adapter) = open_adapter(s, &chat.host_id) else { return then(s, Err(UNPAIRED.to_owned())) };
    let request = async move {
        adapter.ready().await;
        let through = chat.last_assistant_message_id.as_deref();
        let read = adapter.mark_summary_read(&chat.chat_id, through, chat.revision.as_deref()).await;
        adapter.dispose();
        read.map_err(|e| if e.message.is_empty() { MARK_READ_FAILED.to_owned() } else { e.message })
    };
    background::run(s, request, move |s, _tx, read| then(s, read));
}

/// `markRemoteChatRead`: the row updates from the computer's feed.
pub fn mark_chat_read(s: &mut App, host_id: &str, chat_id: &str) {
    let Some(chat) = remote_chat(s, host_id, chat_id) else { return };
    send_chat_read(s, chat, |s, read| {
        if let Err(message) = read {
            s.toast_error_now(&message, None);
        }
    });
}

/// `commitRemoteRename`: the computer's feed broadcasts the new title. `then` gets its answer in a
/// later poll; `Err` when nothing was asked.
pub fn rename_chat(
    s: &mut App,
    chat: &SidebarRemoteChatRef,
    title: &str,
    then: impl FnOnce(&mut App, &mut Tx, Result<(), String>) + Send + 'static,
) -> Result<(), String> {
    let label = chat.host_label.clone();
    let Some(adapter) = open_adapter(s, &chat.host_id) else {
        let noun = aiden_settings_core::copy::local_computer_noun(s.env.platform);
        return Err(format!("{label} is no longer paired with this {noun}."));
    };
    let Some(revision) = remote_chat(s, &chat.host_id, &chat.chat_id).and_then(|chat| chat.revision) else {
        adapter.dispose();
        return Err(format!("That chat is no longer on {label}."));
    };
    let ask =
        RenameAsk { adapter, host_id: chat.host_id.clone(), chat_id: chat.chat_id.clone(), title: title.to_owned() };
    let settle = move |s: &mut App, tx: &mut Tx, result: Result<(), HostChatControlError>| {
        let settled = result.map_err(|error| {
            if is_revision_conflict(&error) {
                format!("This chat changed on {label}. Try again.")
            } else if error.message.is_empty() {
                "Aiden could not rename that chat.".to_owned()
            } else {
                error.message
            }
        });
        then(s, tx, settled);
    };
    ask.send(s, revision, true, Box::new(settle));
    Ok(())
}

fn is_revision_conflict(error: &HostChatControlError) -> bool {
    error.remote_code.as_deref() == Some("revision_conflict")
}

/// A new title on its way to the chat's computer.
struct RenameAsk {
    adapter: Arc<RemoteHostAdapter>,
    host_id: String,
    chat_id: String,
    title: String,
}

impl RenameAsk {
    /// `again`: a chat that moved on since the row was read is tried once more against its newer row.
    fn send(self, s: &App, revision: String, again: bool, then: RenameSettle) {
        let (adapter, chat_id) = (Arc::clone(&self.adapter), self.chat_id.clone());
        let input = HostChatRenameInput { title: self.title.clone(), revision: Some(revision.clone()) };
        let request = async move {
            adapter.ready().await;
            adapter.rename(&chat_id, input).await
        };
        background::run(s, request, move |s, tx, result| {
            let newer = match &result {
                Err(error) if again && is_revision_conflict(error) => remote_chat(s, &self.host_id, &self.chat_id)
                    .and_then(|chat| chat.revision)
                    .filter(|newer| *newer != revision),
                _ => None,
            };
            if let Some(newer) = newer {
                return self.send(s, newer, false, then);
            }
            self.adapter.dispose();
            then(s, tx, result);
        });
    }
}

type RenameSettle = Box<dyn FnOnce(&mut App, &mut Tx, Result<(), HostChatControlError>) + Send>;

/// Every paired computer's chats and their computers, as the Inbox reads them: a chat's triage is
/// this device's newer write while its computer has yet to report it.
fn inbox_rows(s: &App, open: Option<(&str, &str)>) -> (Vec<inbox::InboxRemoteRows>, Vec<inbox::InboxHost>) {
    let rows = s.peers.sidebar.remote_rows(open).into_iter().map(|rows| inbox::InboxRemoteRows {
        projects: rows.projects.into_iter().map(|p| inbox::InboxRemoteProject { key: p.key, name: p.name }).collect(),
        chats: rows.chats.into_iter().map(|chat| inbox_chat(s, chat)).collect(),
    });
    let hosts = s.peers.sidebar.hosts().into_iter().map(|h| inbox::InboxHost {
        id: h.id,
        label: h.label,
        availability: match h.availability {
            HostAvailability::Online => inbox::HostAvailability::Online,
            HostAvailability::Blocked => inbox::HostAvailability::Blocked,
            HostAvailability::Connecting | HostAvailability::Offline => inbox::HostAvailability::Offline,
        },
    });
    (rows.collect(), hosts.collect())
}

fn inbox_chat(s: &App, chat: RemoteSidebarChat) -> inbox::InboxRemoteChat {
    let ms = |t: Option<i64>| t.map(|t| t as f64);
    inbox::InboxRemoteChat {
        triage: s.inbox.ctrl.entry_for(&crate::dock_badge::remote_triage_row(&chat)),
        key: chat.key,
        chat_id: chat.chat_id,
        host_id: chat.host_id,
        host_label: chat.host_label,
        project_key: chat.project_key,
        title: chat.title,
        row_state: chat.row_state,
        unread: chat.unread,
        last_run_failed: chat.last_run_failed,
        stale: chat.stale,
        created_at: ms(chat.created_at),
        last_activity_at: ms(chat.last_activity_at),
        attention_since: ms(chat.attention_since),
        attention_summary: chat.attention_summary,
        run_started_at: ms(chat.run_started_at),
        last_assistant_at: ms(chat.last_assistant_at),
        last_assistant_message_id: chat.last_assistant_message_id,
    }
}

fn workspace_folder(s: &App, workspace_id: &str) -> Option<PathBuf> {
    let workspace = s.sidebar.workspaces.iter().find(|w| w.id == workspace_id)?;
    workspace.folder_path.as_deref().filter(|folder| !folder.is_empty()).map(PathBuf::from)
}

/// Reads the Git status of every asked folder that is due, then redraws with what it recorded.
fn read_local_identities(s: &mut App, asked: Vec<(String, PathBuf)>) {
    let due = s.peers.sidebar_store.identities.due(asked, s.now());
    if due.is_empty() {
        return;
    }
    let git = Arc::clone(&s.services.git);
    let wake = Arc::clone(&s.peers.sidebar_store.wake);
    std::thread::spawn(move || {
        for folder in due {
            git.info(&folder, None).ok();
        }
        wake();
    });
}

/// `remoteSidebarRows` per host, then `combineSidebarRows` with this computer's projects, as the
/// outline's remote half. `None` when no computer is paired (`hasHosts` false).
fn remote_rows(s: &App, asked: &RefCell<Vec<(String, PathBuf)>>) -> Option<SidebarRemoteRows> {
    let hosts = s.peers.sidebar.hosts();
    if hosts.is_empty() {
        return None;
    }
    let open = match active_peer_route(s) {
        Some(PeerRoute::Chat { host_id, chat_id }) => Some((host_id, chat_id)),
        _ => None,
    };
    let local_projects: Vec<LocalSidebarProject> =
        aiden_shell_core::sidebar::local_sidebar_projects(&s.sidebar.workspaces)
            .into_iter()
            .map(|p| LocalSidebarProject {
                key: p.key,
                name: p.name,
                search_text: p.search_text,
                created_at: p.created_at.map(|t| t as i64),
                last_activity_at: p.last_activity_at.map(|t| t as i64),
                workspace_id: p.data.id,
            })
            .collect();
    let combined = s.peers.sidebar.combine(
        &local_projects,
        &[],
        open.as_ref().map(|(h, c)| (h.as_str(), c.as_str())),
        // Asked only for a cross-machine grouping.
        |project| {
            let folder = workspace_folder(s, &project.workspace_id)?;
            let identity = s.services.git.cached_repository_identity(&folder);
            asked.borrow_mut().push((project.workspace_id.clone(), folder));
            let identity = identity?;
            Some(PeerRepositoryIdentity {
                canonical_key: identity.canonical_key,
                relative_path: identity.relative_path,
            })
        },
    );
    let filter = effective_machine_filter(&s.peers.sidebar.filter, &hosts);
    let platform = s.peers.platform_str();
    let (inbox, inbox_hosts) = inbox_rows(s, open.as_ref().map(|(h, c)| (h.as_str(), c.as_str())));
    let capabilities: BTreeMap<&str, _> =
        s.peers.sidebar.views.iter().map(|v| (v.id.as_str(), remote_host_capabilities(v))).collect();
    let mut out = SidebarRemoteRows {
        show_local: matches!(filter, SidebarMachineFilter::All | SidebarMachineFilter::Local),
        machines: machines(s, &filter),
        inbox,
        inbox_hosts,
        ..SidebarRemoteRows::default()
    };
    for entry in &combined.projects {
        if entry.members.len() > 1 {
            out.machine_labels.insert(entry.key.clone(), project_entry_machine_labels(entry, platform));
        }
        if let SidebarProjectMember::Remote(primary) = &entry.primary {
            out.projects.push(SidebarRemoteProject {
                key: entry.key.clone(),
                name: entry.name.clone(),
                search_text: Some(entry.search_text.clone()),
                created_at: entry.created_at.map(|t| t as f64),
                last_activity_at: entry.last_activity_at.map(|t| t as f64),
                host_id: primary.host_id.clone(),
                host_label: primary.host_label.clone(),
                workspace_id: primary.workspace_id.clone(),
                branch_name: primary.branch_name.clone(),
                stale: primary.stale,
            });
        }
    }
    let mut keys = BTreeMap::new();
    let none = std::collections::BTreeSet::new();
    for member in &combined.chats {
        let SidebarChatMember::Remote(chat) = member else { continue };
        let at = chat.created_at.unwrap_or(0) as f64;
        let mut row = SidebarChat::new(&chat.key, &chat.project_key, &chat.title, at);
        row.last_activity_at = chat.last_activity_at.map_or(at, |t| t as f64);
        row.state = chat.row_state;
        row.unread = chat.unread;
        row.failed = chat.last_run_failed;
        let granted = capabilities.get(chat.host_id.as_str()).unwrap_or(&none);
        row.remote = Some(SidebarRemoteChatRef {
            host_id: chat.host_id.clone(),
            host_label: chat.host_label.clone(),
            chat_id: chat.chat_id.clone(),
            stale: chat.stale,
            actions: remote_chat_row_actions(chat, granted)
                .into_iter()
                .map(|a| RemoteRowAction {
                    id: match a.id {
                        RemoteChatRowActionId::Open => RemoteRowActionId::Open,
                        RemoteChatRowActionId::MarkRead => RemoteRowActionId::MarkRead,
                        RemoteChatRowActionId::Rename => RemoteRowActionId::Rename,
                    },
                    disabled: a.disabled,
                })
                .collect(),
            can_triage: granted.contains(&HostChatCapability::Triage),
            can_mark_read: granted.contains(&HostChatCapability::MarkRead),
        });
        keys.insert((chat.host_id.clone(), chat.chat_id.clone()), chat.key.clone());
        out.chats.push(row);
    }
    out.open_key = open.and_then(|key| keys.get(&key).cloned());
    Some(out)
}

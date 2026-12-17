//! NOTE O-peers7: the desktop's `usePeerHostSidebar` (TS `chat-sidebar.tsx`): the ported store
//! [`PeerHostSidebarSync`] mounted while the chat shell shows (Settings replaces it, as in React),
//! reading the in-process registry and manager through the same IPC shape
//! (`remote:peersList`, `remote:peerHostStatuses`, `remote:peerHostFeed` and the
//! `remote:peers-changed` / `remote:peer-host-state` / `remote:host-feed` broadcasts). Each host's
//! feed broadcasts are applied once per frame by `PeerHostFeedBatcher`; statuses go through
//! `PeerHostStatusSync`. Its rows go through `remoteSidebarRows` + `combineSidebarRows` into the
//! shared aiden-shell outline, which organizes them with this computer's rows.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_feature_peers::use_peer_host_sidebar::{
    PeerHostQueryCache, PeerHostSidebarData, PeerHostSidebarSync, PeerHostsApi,
};
use aiden_peer::hosts::host_chat_adapter::Unsubscribe;
use aiden_peer::hosts::peer_host_feed_state::FrameScheduleFn;
use aiden_peer::hosts::sidebar_remote_groups::{
    LocalSidebarProject, SidebarChatMember, SidebarMachineFilter, SidebarProjectMember, effective_machine_filter,
    project_entry_machine_labels,
};
use aiden_peer::manager::PeerHostManager;
use aiden_peer::registry::PeerHostRegistry;
use aiden_peer::types::{PeerHostFeedMessage, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView};
use aiden_shell::host::{SidebarChat, SidebarRemoteChatRef, SidebarRemoteProject, SidebarRemoteRows};

use crate::app::App;
use crate::peers::{FeedListenerList, PeerRoute, PeerTestFaults, StateListenerList, active_peer_route};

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

type FrameQueue = Arc<Mutex<Vec<(u64, Box<dyn FnOnce() + Send + Sync>)>>>;

/// The sidebar store as the window keeps it: the query cache outlives a mount.
pub struct PeerSidebarStore {
    api: Arc<DesktopPeerHostsApi>,
    cache: Arc<Mutex<PeerHostQueryCache>>,
    frames: FrameQueue,
    schedule: FrameScheduleFn,
    mounted: Option<PeerHostSidebarSync>,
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
    let rows = remote_rows(s);
    let rows_changed = rows != s.peers.sidebar_store.rows;
    s.peers.sidebar_store.rows = rows;
    changed || rows_changed
}

/// `remoteSidebarRows` per host, then `combineSidebarRows` with this computer's projects, as the
/// outline's remote half. `None` when no computer is paired (`hasHosts` false).
fn remote_rows(s: &App) -> Option<SidebarRemoteRows> {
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
        // This computer's repository identity is read only for a cross-machine grouping.
        |_| None,
    );
    let filter = effective_machine_filter(&s.peers.sidebar.filter, &hosts);
    let platform = s.peers.platform_str();
    let mut out = SidebarRemoteRows {
        show_local: matches!(filter, SidebarMachineFilter::All | SidebarMachineFilter::Local),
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
    for member in &combined.chats {
        let SidebarChatMember::Remote(chat) = member else { continue };
        let at = chat.created_at.unwrap_or(0) as f64;
        let mut row = SidebarChat::new(&chat.key, &chat.project_key, &chat.title, at);
        row.last_activity_at = chat.last_activity_at.map_or(at, |t| t as f64);
        row.state = chat.row_state;
        row.unread = chat.unread;
        row.failed = chat.last_run_failed;
        row.remote = Some(SidebarRemoteChatRef {
            host_id: chat.host_id.clone(),
            host_label: chat.host_label.clone(),
            chat_id: chat.chat_id.clone(),
            stale: chat.stale,
        });
        keys.insert((chat.host_id.clone(), chat.chat_id.clone()), chat.key.clone());
        out.chats.push(row);
    }
    out.open_key = open.and_then(|key| keys.get(&key).cloned());
    Some(out)
}

//! 1:1 Rust port of `renderer/lib/hosts/use-peer-host-sidebar.ts`:
//! maintains per-host peer feed snapshots, statuses, and combined sidebar rows.

use std::collections::BTreeMap;

use aiden_peer::hosts::peer_host_feed_state::{
    FeedApplyOutcome, apply_peer_host_feed_message, merge_peer_host_statuses, replay_peer_host_feed_messages,
};
use aiden_peer::hosts::sidebar_remote_groups::{
    CombinedSidebarRows, LocalSidebarChat, LocalSidebarProject, RemoteSidebarRows, SidebarHost, SidebarMachineFilter,
    SidebarProjectGrouping, combine_sidebar_rows, remote_sidebar_rows, sidebar_hosts,
};
use aiden_peer::types::{
    PeerHostFeedMessage, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerRepositoryIdentity,
};

/// Renderer-side sidebar mirror for all enabled paired hosts (`usePeerHostSidebar`).
#[derive(Debug, Clone, Default)]
pub struct PeerHostSidebarState {
    pub views: Vec<PeerHostView>,
    pub statuses: Vec<PeerHostStatus>,
    pub feeds: BTreeMap<String, PeerHostFeedSnapshot>,
    /// Messages buffered while an initial or resync snapshot read is in flight.
    pending_messages: BTreeMap<String, Vec<PeerHostFeedMessage>>,
    /// Hosts whose current snapshot needs a fresh read from main.
    needs_resync: Vec<String>,
    pub filter: SidebarMachineFilter,
    pub grouping: SidebarProjectGrouping,
}

impl PeerHostSidebarState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the full registry view list and prunes removed/disabled hosts' feed caches.
    pub fn set_views(&mut self, views: Vec<PeerHostView>) {
        let enabled_ids: std::collections::BTreeSet<&str> =
            views.iter().filter(|v| v.enabled).map(|v| v.id.as_str()).collect();
        self.feeds.retain(|host_id, _| enabled_ids.contains(host_id.as_str()));
        self.pending_messages.retain(|host_id, _| enabled_ids.contains(host_id.as_str()));
        self.views = views;
    }

    /// Applies a complete status list read from main.
    pub fn set_statuses(&mut self, incoming: &[PeerHostStatus]) {
        self.statuses = merge_peer_host_statuses(Some(&self.statuses), incoming, true);
    }

    /// Applies one incremental host-status broadcast (monotonic by generation).
    pub fn receive_status(&mut self, status: PeerHostStatus) {
        self.statuses = merge_peer_host_statuses(Some(&self.statuses), &[status], false);
    }

    /// Marks that a snapshot read has started for `host_id` so concurrent feed messages are buffered.
    pub fn begin_snapshot_read(&mut self, host_id: &str) {
        self.pending_messages.entry(host_id.to_owned()).or_default();
    }

    /// Commits a snapshot returned from main and replays any messages buffered while it was in flight.
    /// Returns `true` if replay succeeded cleanly, or `false` if another resync is required.
    pub fn commit_snapshot(&mut self, snapshot: PeerHostFeedSnapshot) -> bool {
        let host_id = snapshot.host_id.clone();
        let buffered = self.pending_messages.remove(&host_id).unwrap_or_default();
        self.needs_resync.retain(|id| id != &host_id);
        match replay_peer_host_feed_messages(&snapshot, &buffered) {
            FeedApplyOutcome::Snapshot(merged) => {
                self.feeds.insert(host_id, merged);
                true
            }
            FeedApplyOutcome::Resync => {
                self.feeds.insert(host_id.clone(), snapshot);
                self.needs_resync.push(host_id);
                false
            }
        }
    }

    /// Receives one incremental host-feed broadcast. Returns `true` when the host needs a resync.
    pub fn receive_feed_message(&mut self, message: PeerHostFeedMessage) -> bool {
        if let Some(buf) = self.pending_messages.get_mut(&message.host_id) {
            buf.push(message);
            return false;
        }
        let Some(current) = self.feeds.get(&message.host_id) else {
            return false;
        };
        match apply_peer_host_feed_message(current, &message) {
            FeedApplyOutcome::Snapshot(next) => {
                self.feeds.insert(message.host_id, next);
                false
            }
            FeedApplyOutcome::Resync => {
                if !self.needs_resync.contains(&message.host_id) {
                    self.needs_resync.push(message.host_id);
                }
                true
            }
        }
    }

    /// Takes host ids that require a fresh feed snapshot read.
    pub fn take_resync_hosts(&mut self) -> Vec<String> {
        std::mem::take(&mut self.needs_resync)
    }

    /// Current enabled paired hosts in registry order with disambiguated labels.
    pub fn hosts(&self) -> Vec<SidebarHost> {
        sidebar_hosts(&self.views, &self.statuses)
    }

    /// Per-host remote sidebar rows, clearing `unread` for the currently open remote chat.
    pub fn remote_rows(&self, open_remote: Option<(&str, &str)>) -> Vec<RemoteSidebarRows> {
        self.hosts()
            .iter()
            .map(|host| {
                remote_sidebar_rows(host, self.feeds.get(&host.id), |hid, cid| {
                    open_remote.is_some_and(|(oh, oc)| oh == hid && oc == cid)
                })
            })
            .collect()
    }

    /// Combines local and remote sidebar projects and chats under the active machine filter & grouping.
    pub fn combine(
        &self,
        local_projects: &[LocalSidebarProject],
        local_chats: &[LocalSidebarChat],
        open_remote: Option<(&str, &str)>,
        local_repository: impl Fn(&LocalSidebarProject) -> Option<PeerRepositoryIdentity>,
    ) -> CombinedSidebarRows {
        let hosts = self.hosts();
        let remote = self.remote_rows(open_remote);
        combine_sidebar_rows(
            local_projects,
            local_chats,
            &remote,
            &hosts,
            &self.filter,
            self.grouping,
            local_repository,
        )
    }
}

// ---------------------------------------------------------------------------------------------
// `usePeerHostSidebar` itself: the renderer store that keeps paired hosts' rows current.
// ---------------------------------------------------------------------------------------------

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_peer::hosts::host_chat_adapter::Unsubscribe;
use aiden_peer::hosts::peer_host_feed_state::{
    FrameScheduleFn, PeerHostFeedBatchTarget, PeerHostFeedBatcher, PeerHostStatusSync,
};

/// A snapshot that keeps racing a reset is re-read at most this many times per fetch
/// (TS `MAX_FEED_READS`).
pub const MAX_FEED_READS: usize = 3;

/// The IPC the store reads (TS `peerHostsApi`): `remote:peersList`, `remote:peerHostStatuses`,
/// `remote:peerHostFeed`, and the `remote:peers-changed` / `remote:peer-host-state` /
/// `remote:host-feed` broadcasts, each delivered only to the listeners installed at that moment.
pub trait PeerHostsApi: Send + Sync {
    fn list(&self) -> Result<Vec<PeerHostView>, String>;
    fn statuses(&self) -> Result<Vec<PeerHostStatus>, String>;
    fn feed(&self, host_id: &str) -> Result<Option<PeerHostFeedSnapshot>, String>;
    fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe;
    fn on_host_state(&self, listener: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe;
    fn on_host_feed(&self, listener: Arc<dyn Fn(PeerHostFeedMessage) + Send + Sync>) -> Unsubscribe;
}

/// What the store returns (TS `PeerHostSidebarData`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PeerHostSidebarData {
    /// Enabled paired hosts with display labels and availability. Empty when none is paired.
    pub hosts: Vec<SidebarHost>,
    /// Last-known feed snapshot per host ID, in the registry's order (TS `feedsByHost`).
    pub feeds: indexmap::IndexMap<String, PeerHostFeedSnapshot>,
    /// The registry view of each listed host, in list order.
    pub views: Vec<PeerHostView>,
    /// The statuses `hosts` was drawn from (the `hostQueryKeys.statuses()` data).
    pub statuses: Vec<PeerHostStatus>,
}

/// The shared query cache (TS `QueryClient` under `hostQueryKeys`): it outlives a mounted
/// sidebar, as the renderer's does when Settings replaces the chat shell.
#[derive(Default)]
pub struct PeerHostQueryCache {
    list: Option<Vec<PeerHostView>>,
    list_stale: bool,
    statuses: Option<Vec<PeerHostStatus>>,
    statuses_stale: bool,
    feeds: BTreeMap<String, Option<PeerHostFeedSnapshot>>,
    stale_feeds: BTreeSet<String>,
    /// `createPeerHostStatusSync(queryClient, …)` is memoized per query client.
    status_sync: Arc<PeerHostStatusSync>,
}

impl PeerHostQueryCache {
    pub fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::default()))
    }
}

type Cache = Arc<Mutex<PeerHostQueryCache>>;
type Pending = Arc<Mutex<BTreeMap<String, Vec<PeerHostFeedMessage>>>>;

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Polls a future whose inputs are already in hand (the in-process IPC answers at once).
fn ready<F: std::future::Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

/// TS `readPeerHostFeed`: reads one host's snapshot and replays the broadcasts that arrived while
/// it was in flight (the listener buffers them in `pending`).
fn read_peer_host_feed(
    api: &dyn PeerHostsApi,
    pending: &Pending,
    host_id: &str,
) -> Result<Option<PeerHostFeedSnapshot>, String> {
    for _ in 0..MAX_FEED_READS {
        guard(pending).insert(host_id.to_owned(), Vec::new());
        let read = api.feed(host_id);
        let buffered = guard(pending).remove(host_id).unwrap_or_default();
        let Some(snapshot) = read? else { return Ok(None) };
        if let FeedApplyOutcome::Snapshot(replayed) = replay_peer_host_feed_messages(&snapshot, &buffered) {
            return Ok(Some(replayed));
        }
    }
    Err("That computer's rows kept changing while they were read.".to_owned())
}

/// The batcher's view of the cache (`read`/`write`/`resync` over `hostQueryKeys.feed`).
struct CacheTarget(Cache);

impl PeerHostFeedBatchTarget for CacheTarget {
    fn read(&self, host_id: &str) -> Option<PeerHostFeedSnapshot> {
        guard(&self.0).feeds.get(host_id).cloned().flatten()
    }
    fn write(&self, host_id: &str, snapshot: PeerHostFeedSnapshot) {
        guard(&self.0).feeds.insert(host_id.to_owned(), Some(snapshot));
    }
    fn resync(&self, host_id: &str) {
        guard(&self.0).stale_feeds.insert(host_id.to_owned());
    }
}

/// One mounted `usePeerHostSidebar`. [`Self::render`] runs its effects and queries the way a
/// render does; [`Self::unmount`] removes its listeners.
pub struct PeerHostSidebarSync {
    api: Arc<dyn PeerHostsApi>,
    cache: Cache,
    schedule: FrameScheduleFn,
    pending: Pending,
    off_changed: Option<Unsubscribe>,
    listeners: Option<(Unsubscribe, Unsubscribe, Arc<PeerHostFeedBatcher>)>,
    /// The first render's effects ran (`useEffect` on mount).
    mounted: bool,
}

impl PeerHostSidebarSync {
    /// Mounts the store over `cache` (shared across mounts). `schedule` is the frame scheduler
    /// (`animationFrame`): the batcher applies each host's broadcasts once per frame.
    pub fn mount(api: Arc<dyn PeerHostsApi>, cache: Arc<Mutex<PeerHostQueryCache>>, schedule: FrameScheduleFn) -> Self {
        Self {
            api,
            cache,
            schedule,
            pending: Arc::new(Mutex::new(BTreeMap::new())),
            off_changed: None,
            listeners: None,
            mounted: false,
        }
    }

    /// Whether the feed and state listeners are installed (TS `listening`).
    pub fn listening(&self) -> bool {
        self.listeners.is_some()
    }

    /// One render with its effects: reads what is missing or stale, installs or removes the
    /// broadcast listeners as hosts are paired, and returns the sidebar's data.
    pub fn render(&mut self) -> PeerHostSidebarData {
        if !self.mounted {
            self.mounted = true;
            let cache = Arc::clone(&self.cache);
            self.off_changed = Some(self.api.on_changed(Arc::new(move || {
                let mut c = guard(&cache);
                c.list_stale = true;
                c.statuses_stale = true;
            })));
            // A list cached by an earlier mount may have missed changes while nothing listened.
            let mut c = guard(&self.cache);
            if c.list.is_some() {
                c.list_stale = true;
            }
        }
        // `useQuery(hostQueryKeys.list())`, `staleTime: Infinity`.
        let need_list = {
            let c = guard(&self.cache);
            c.list.is_none() || c.list_stale
        };
        if need_list && let Ok(list) = self.api.list() {
            let mut c = guard(&self.cache);
            c.list = Some(list);
            c.list_stale = false;
        }
        let list = guard(&self.cache).list.clone();
        let enabled_ids: Vec<String> = list.iter().flatten().filter(|h| h.enabled).map(|h| h.id.clone()).collect();
        // Drop cached rows for hosts that were unpaired or disabled.
        if list.is_some() {
            let kept: BTreeSet<&str> = enabled_ids.iter().map(String::as_str).collect();
            let mut c = guard(&self.cache);
            c.feeds.retain(|id, _| kept.contains(id.as_str()));
            c.stale_feeds.retain(|id| kept.contains(id.as_str()));
        }
        let supervised = !enabled_ids.is_empty();
        if supervised && self.listeners.is_none() {
            self.listen();
        } else if !supervised && self.listeners.is_some() {
            self.stop_listening();
        }
        if supervised && self.listening() {
            // `useQuery(hostQueryKeys.statuses())` through the status sync.
            let (need, sync) = {
                let c = guard(&self.cache);
                (c.statuses.is_none() || c.statuses_stale, Arc::clone(&c.status_sync))
            };
            if need {
                self.read_statuses(&sync);
            }
            // `useQueries` over each enabled host's feed.
            for host_id in &enabled_ids {
                let need = {
                    let c = guard(&self.cache);
                    !c.feeds.contains_key(host_id) || c.stale_feeds.contains(host_id)
                };
                if need {
                    self.read_feed(host_id);
                }
            }
        }
        let c = guard(&self.cache);
        let views = list.unwrap_or_default();
        // The status sync writes each broadcast into the statuses query (`setQueryData`).
        let statuses = if supervised {
            if c.statuses.is_some() { c.status_sync.cached().or_else(|| c.statuses.clone()) } else { None }
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let hosts = if supervised { sidebar_hosts(&views, &statuses) } else { Vec::new() };
        let feeds = enabled_ids
            .iter()
            .filter_map(|id| c.feeds.get(id).cloned().flatten().map(|f| (f.host_id.clone(), f)))
            .collect();
        PeerHostSidebarData { hosts, feeds, views, statuses }
    }

    fn read_statuses(&self, sync: &PeerHostStatusSync) {
        let api = Arc::clone(&self.api);
        if let Ok(statuses) = ready(sync.read(|| async move { api.statuses() })) {
            let mut c = guard(&self.cache);
            c.statuses = Some(statuses);
            c.statuses_stale = false;
        }
    }

    fn read_feed(&self, host_id: &str) {
        match read_peer_host_feed(self.api.as_ref(), &self.pending, host_id) {
            Ok(snapshot) => {
                let mut c = guard(&self.cache);
                c.feeds.insert(host_id.to_owned(), snapshot);
                c.stale_feeds.remove(host_id);
            }
            // A failed read keeps the last rows and tries again on the next render.
            Err(_) => {
                guard(&self.cache).stale_feeds.insert(host_id.to_owned());
            }
        }
    }

    /// The listening effect: statuses and feeds read only once the broadcast listeners are in,
    /// so no change slips between them; what an earlier mount cached is read again in full.
    fn listen(&mut self) {
        let sync = Arc::clone(&guard(&self.cache).status_sync);
        let off_state = {
            let sync = Arc::clone(&sync);
            self.api.on_host_state(Arc::new(move |status| sync.receive(status)))
        };
        let batcher =
            PeerHostFeedBatcher::new(Arc::clone(&self.schedule), Arc::new(CacheTarget(Arc::clone(&self.cache))));
        let off_feed = {
            let pending = Arc::clone(&self.pending);
            let batcher = Arc::clone(&batcher);
            self.api.on_host_feed(Arc::new(move |message| {
                if let Some(buffer) = guard(&pending).get_mut(&message.host_id) {
                    buffer.push(message.clone());
                }
                batcher.push(message);
            }))
        };
        self.listeners = Some((off_state, off_feed, batcher));
        // Statuses and feeds cached while an earlier listener was installed may have missed
        // broadcasts since it went away, so read them in full now that the listeners are back.
        let (had_statuses, cached_feeds) = {
            let c = guard(&self.cache);
            (
                c.statuses.is_some(),
                c.feeds.iter().filter(|(_, f)| f.is_some()).map(|(id, _)| id.clone()).collect::<Vec<_>>(),
            )
        };
        if had_statuses {
            self.read_statuses(&sync);
        }
        for host_id in cached_feeds {
            self.read_feed(&host_id);
        }
    }

    fn stop_listening(&mut self) {
        if let Some((off_state, off_feed, batcher)) = self.listeners.take() {
            off_state();
            off_feed();
            batcher.dispose();
        }
    }

    /// Unmounts the store: its listeners go away; the cache stays.
    pub fn unmount(&mut self) {
        self.stop_listening();
        if let Some(off) = self.off_changed.take() {
            off();
        }
        self.mounted = false;
    }
}

impl Drop for PeerHostSidebarSync {
    fn drop(&mut self) {
        self.unmount();
    }
}

impl PeerHostSidebarState {
    /// Takes one render of the store into the sidebar projection (`peerHosts` in `chat-sidebar`).
    pub fn apply(&mut self, data: &PeerHostSidebarData) {
        self.views = data.views.clone();
        self.statuses = data.statuses.clone();
        self.feeds = data.feeds.iter().map(|(id, f)| (id.clone(), f.clone())).collect();
    }
}

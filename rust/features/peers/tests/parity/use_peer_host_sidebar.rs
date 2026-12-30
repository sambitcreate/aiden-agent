//! port-of: renderer/lib/hosts/use-peer-host-sidebar.test.tsx
//!
//! The store is the real `PeerHostSidebarSync` the desktop sidebar mounts; main's side of the
//! bridge is a fake that answers reads from its current state and broadcasts each change only to
//! the listeners installed at that moment, as the TS `fakeMain`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_feature_peers::use_peer_host_sidebar::{
    PeerHostQueryCache, PeerHostSidebarData, PeerHostSidebarSync, PeerHostsApi,
};
use aiden_json::json;
use aiden_peer::hosts::host_chat_adapter::{HostAvailability, Unsubscribe};
use aiden_peer::hosts::peer_host_feed_state::FrameScheduleFn;
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionState, PeerFeedState, PeerHostFeedChange, PeerHostFeedMessage,
    PeerHostFeedSnapshot, PeerHostStatus, PeerHostView, PeerSupervisorState,
};

fn view(id: &str, name: &str) -> PeerHostView {
    PeerHostView {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: Vec::new(),
        capabilities: Vec::new(),
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    }
}

fn connected(host_id: &str, generation: u64) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation,
        state: PeerSupervisorState::Connected { since: 1 },
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn blocked(host_id: &str, generation: u64) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation,
        state: PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth },
        feed: PeerFeedState::Live,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn feed(host_id: &str, sequence: u64, chat_ids: &[&str]) -> PeerHostFeedSnapshot {
    PeerHostFeedSnapshot {
        host_id: host_id.to_owned(),
        epoch: Some("e1".to_owned()),
        sequence,
        stale: false,
        summaries: chat_ids.iter().map(|id| json!({ "id": id, "title": id })).collect(),
        workspaces: Vec::new(),
        bots: Vec::new(),
        runs: Vec::new(),
    }
}

type Listeners<T> = Arc<Mutex<Vec<(u64, Arc<dyn Fn(T) + Send + Sync>)>>>;

#[derive(Default)]
struct MainState {
    views: Vec<PeerHostView>,
    statuses: Vec<PeerHostStatus>,
    feeds: BTreeMap<String, PeerHostFeedSnapshot>,
}

type OneShot = Box<dyn FnOnce() + Send>;

/// TS `fakeMain`.
#[derive(Clone)]
struct FakeMain {
    state: Arc<Mutex<MainState>>,
    changed: Listeners<()>,
    host_state: Listeners<PeerHostStatus>,
    host_feed: Listeners<PeerHostFeedMessage>,
    next: Arc<Mutex<u64>>,
    /// One-shot changes main makes just after the renderer starts listening to a method.
    on_listen: Arc<Mutex<BTreeMap<&'static str, OneShot>>>,
    /// Every channel the store invoked (the third case's spy).
    channels: Arc<Mutex<Vec<&'static str>>>,
    /// `remote:peersList` answers `[]` (the third case's `ipc.invoke` override).
    empty_list: bool,
}

fn fire<T: Clone>(listeners: &Listeners<T>, payload: T) {
    let fns: Vec<_> = listeners.lock().unwrap().iter().map(|(_, f)| Arc::clone(f)).collect();
    for f in fns {
        f(payload.clone());
    }
}

fn add<T: 'static>(
    main: &FakeMain,
    list: &Listeners<T>,
    method: &'static str,
    f: Arc<dyn Fn(T) + Send + Sync>,
) -> Unsubscribe {
    let id = {
        let mut n = main.next.lock().unwrap();
        *n += 1;
        *n
    };
    list.lock().unwrap().push((id, f));
    // Lands after the listener is installed, before any read starts.
    let change = main.on_listen.lock().unwrap().remove(method);
    if let Some(change) = change {
        change();
    }
    let list = Arc::clone(list);
    Box::new(move || list.lock().unwrap().retain(|(entry, _)| *entry != id))
}

impl FakeMain {
    fn new() -> Self {
        let mut feeds = BTreeMap::new();
        feeds.insert("studio".to_owned(), feed("studio", 1, &["a"]));
        Self {
            state: Arc::new(Mutex::new(MainState {
                views: vec![view("studio", "Studio")],
                statuses: vec![connected("studio", 1)],
                feeds,
            })),
            changed: Arc::default(),
            host_state: Arc::default(),
            host_feed: Arc::default(),
            next: Arc::default(),
            on_listen: Arc::default(),
            channels: Arc::default(),
            empty_list: false,
        }
    }

    fn after_listening(&self, method: &'static str, change: impl FnOnce() + Send + 'static) {
        self.on_listen.lock().unwrap().insert(method, Box::new(change));
    }

    fn pair(&self, next: PeerHostView, status: PeerHostStatus, rows: PeerHostFeedSnapshot) {
        {
            let mut s = self.state.lock().unwrap();
            s.feeds.insert(next.id.clone(), rows);
            s.views.push(next);
            s.statuses.push(status);
        }
        fire(&self.changed, ());
    }

    fn set_status(&self, status: PeerHostStatus) {
        {
            let mut s = self.state.lock().unwrap();
            for entry in &mut s.statuses {
                if entry.host_id == status.host_id {
                    *entry = status.clone();
                }
            }
        }
        fire(&self.host_state, status);
    }

    fn add_chat(&self, host_id: &str, chat_id: &str) {
        let message = {
            let mut s = self.state.lock().unwrap();
            let current = s.feeds.get_mut(host_id).unwrap();
            let sequence = current.sequence + 1;
            let row = json!({ "id": chat_id, "title": chat_id });
            current.sequence = sequence;
            current.summaries.push(row.clone());
            PeerHostFeedMessage {
                host_id: host_id.to_owned(),
                epoch: current.epoch.clone(),
                sequence,
                change: PeerHostFeedChange::ChatUpsert { row },
            }
        };
        fire(&self.host_feed, message);
    }
}

impl PeerHostsApi for FakeMain {
    fn list(&self) -> Result<Vec<PeerHostView>, String> {
        self.channels.lock().unwrap().push("remote:peersList");
        if self.empty_list {
            return Ok(Vec::new());
        }
        Ok(self.state.lock().unwrap().views.clone())
    }
    fn statuses(&self) -> Result<Vec<PeerHostStatus>, String> {
        self.channels.lock().unwrap().push("remote:peerHostStatuses");
        Ok(self.state.lock().unwrap().statuses.clone())
    }
    fn feed(&self, host_id: &str) -> Result<Option<PeerHostFeedSnapshot>, String> {
        self.channels.lock().unwrap().push("remote:peerHostFeed");
        Ok(self.state.lock().unwrap().feeds.get(host_id).cloned())
    }
    fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        add(self, &self.changed, "remote:peers-changed", Arc::new(move |()| listener()))
    }
    fn on_host_state(&self, listener: Arc<dyn Fn(PeerHostStatus) + Send + Sync>) -> Unsubscribe {
        add(self, &self.host_state, "remote:peer-host-state", listener)
    }
    fn on_host_feed(&self, listener: Arc<dyn Fn(PeerHostFeedMessage) + Send + Sync>) -> Unsubscribe {
        add(self, &self.host_feed, "remote:host-feed", listener)
    }
}

type FrameFn = Box<dyn FnOnce() + Send + Sync>;

/// `animationFrame` for the test: frames run when the test settles.
#[derive(Clone, Default)]
struct Frames(Arc<Mutex<Vec<FrameFn>>>);

impl Frames {
    fn schedule(&self) -> FrameScheduleFn {
        let queue = Arc::clone(&self.0);
        Arc::new(move |callback| {
            queue.lock().unwrap().push(callback);
            Box::new(|| {})
        })
    }
    fn run(&self) {
        let due: Vec<_> = std::mem::take(&mut *self.0.lock().unwrap());
        for callback in due {
            callback();
        }
    }
}

/// A mounted store and its last render (TS `mountSidebar`).
struct Mounted {
    store: PeerHostSidebarSync,
    frames: Frames,
    latest: PeerHostSidebarData,
}

type Rows = (Vec<(String, HostAvailability)>, Vec<(String, Vec<String>)>);

impl Mounted {
    fn mount(main: &FakeMain, cache: &Arc<Mutex<PeerHostQueryCache>>) -> Self {
        let frames = Frames::default();
        let store = PeerHostSidebarSync::mount(Arc::new(main.clone()), Arc::clone(cache), frames.schedule());
        let mut m = Self { store, frames, latest: PeerHostSidebarData::default() };
        m.settle();
        m
    }

    /// Lets broadcasts, frames and renders land.
    fn settle(&mut self) {
        for _ in 0..10 {
            self.frames.run();
            self.latest = self.store.render();
        }
    }

    fn rows(&self) -> Rows {
        (
            self.latest.hosts.iter().map(|h| (h.id.clone(), h.availability)).collect(),
            self.latest
                .feeds
                .values()
                .map(|f| {
                    (
                        f.host_id.clone(),
                        f.summaries
                            .iter()
                            .map(|r| r.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned())
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    fn unmount(mut self) {
        self.store.unmount();
    }
}

fn hosts(list: &[(&str, HostAvailability)]) -> Vec<(String, HostAvailability)> {
    list.iter().map(|(id, a)| ((*id).to_owned(), *a)).collect()
}

fn chats(list: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    list.iter().map(|(id, c)| ((*id).to_owned(), c.iter().map(|s| (*s).to_owned()).collect())).collect()
}

/// ts: changes made while the sidebar is away (in Settings) show once it returns
#[test]
fn changes_made_while_the_sidebar_is_away_in_settings_show_once_it_returns() {
    let main = FakeMain::new();
    let cache = PeerHostQueryCache::new();
    let mut first = Mounted::mount(&main, &cache);
    assert_eq!(first.rows(), (hosts(&[("studio", HostAvailability::Online)]), chats(&[("studio", &["a"])])));
    // While the sidebar is mounted, broadcasts keep it current.
    main.add_chat("studio", "b");
    first.settle();
    assert_eq!(first.rows().1, chats(&[("studio", &["a", "b"])]));

    // Settings replaces the chat shell, so the sidebar and its listeners go away.
    first.unmount();
    main.set_status(blocked("studio", 2));
    main.add_chat("studio", "c");
    main.pair(view("laptop", "Laptop"), connected("laptop", 1), feed("laptop", 1, &["x"]));

    let mut second = Mounted::mount(&main, &cache);
    assert_eq!(
        second.rows(),
        (
            hosts(&[("studio", HostAvailability::Blocked), ("laptop", HostAvailability::Online)]),
            chats(&[("studio", &["a", "b", "c"]), ("laptop", &["x"])]),
        )
    );
    // And the returned sidebar is listening again.
    main.set_status(connected("studio", 3));
    main.add_chat("laptop", "y");
    second.settle();
    assert_eq!(
        second.rows(),
        (
            hosts(&[("studio", HostAvailability::Online), ("laptop", HostAvailability::Online)]),
            chats(&[("studio", &["a", "b", "c"]), ("laptop", &["x", "y"])]),
        )
    );
    second.unmount();
}

/// ts: broadcasts heard as the sidebar returns do not stand in for the rows it missed
#[test]
fn broadcasts_heard_as_the_sidebar_returns_do_not_stand_in_for_the_rows_it_missed() {
    let main = FakeMain::new();
    let cache = PeerHostQueryCache::new();
    let mut first = Mounted::mount(&main, &cache);
    main.pair(view("laptop", "Laptop"), connected("laptop", 1), feed("laptop", 1, &["x"]));
    first.settle();
    assert_eq!(
        first.rows(),
        (
            hosts(&[("studio", HostAvailability::Online), ("laptop", HostAvailability::Online)]),
            chats(&[("studio", &["a"]), ("laptop", &["x"])]),
        )
    );

    first.unmount();
    main.set_status(blocked("laptop", 2));
    main.add_chat("studio", "missed");
    // As the listeners come back, studio reports in and gains a chat before any read starts.
    let m = main.clone();
    main.after_listening("remote:peer-host-state", move || m.set_status(connected("studio", 2)));
    let m = main.clone();
    main.after_listening("remote:host-feed", move || m.add_chat("studio", "live"));

    let second = Mounted::mount(&main, &cache);
    assert_eq!(
        second.rows(),
        (
            hosts(&[("studio", HostAvailability::Online), ("laptop", HostAvailability::Blocked)]),
            chats(&[("studio", &["a", "missed", "live"]), ("laptop", &["x"])]),
        )
    );
    second.unmount();
}

/// ts: with no paired host, the sidebar store never asks for statuses or feeds
#[test]
fn with_no_paired_host_the_sidebar_store_never_asks_for_statuses_or_feeds() {
    let mut main = FakeMain::new();
    main.empty_list = true;
    let cache = PeerHostQueryCache::new();
    let sidebar = Mounted::mount(&main, &cache);
    sidebar.unmount();
    let again = Mounted::mount(&main, &cache);
    assert_eq!(again.rows(), (Vec::new(), Vec::new()));
    let channels: std::collections::BTreeSet<&str> = main.channels.lock().unwrap().iter().copied().collect();
    assert_eq!(channels, ["remote:peersList"].into_iter().collect());
    again.unmount();
}

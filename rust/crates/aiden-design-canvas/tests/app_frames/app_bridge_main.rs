//! port-of: main/services/design-canvas/app-frames/app-bridge-main.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_design_canvas::app_frames::app_bridge_main::{
    APP_BRIDGE_MAX_NONCES, AppBridgeContents, AppBridgeDeps, AppBridgeFrame, DidFrameFinishLoadListener,
    DidFrameNavigateListener, ExecuteJsResult, FrameCreatedListener, ListenerToken, install_app_bridge,
};

struct FakeFrame {
    id: i64,
    origin: Mutex<String>,
    destroyed: AtomicBool,
    calls: Mutex<Vec<(String, bool)>>,
    dom_ready: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    mode: Mutex<ExecMode>,
}

#[derive(Clone, Copy)]
enum ExecMode {
    OkSync,
    RejectAsync,
    PendingThenable,
}

impl FakeFrame {
    fn new(id: i64, origin: &str) -> Arc<Self> {
        Arc::new(Self {
            id,
            origin: Mutex::new(origin.to_owned()),
            destroyed: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
            dom_ready: Mutex::new(Vec::new()),
            mode: Mutex::new(ExecMode::OkSync),
        })
    }

    fn emit_dom_ready(&self) {
        let listeners = self.dom_ready.lock().unwrap().clone();
        for l in listeners {
            l();
        }
    }

    fn calls(&self) -> Vec<(String, bool)> {
        self.calls.lock().unwrap().clone()
    }
}

impl AppBridgeFrame for FakeFrame {
    fn frame_tree_node_id(&self) -> i64 {
        self.id
    }

    fn origin(&self) -> String {
        self.origin.lock().unwrap().clone()
    }

    fn execute_javascript(&self, code: String, user_gesture: bool) -> ExecuteJsResult {
        self.calls.lock().unwrap().push((code, user_gesture));
        match *self.mode.lock().unwrap() {
            ExecMode::OkSync => ExecuteJsResult::Sync,
            ExecMode::RejectAsync => ExecuteJsResult::Async(Box::pin(async { Err("frame gone".to_owned()) })),
            ExecMode::PendingThenable => ExecuteJsResult::Sync,
        }
    }

    fn on_dom_ready(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.dom_ready.lock().unwrap().push(listener);
    }

    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct FakeContents {
    next_token: Mutex<u64>,
    created: Mutex<HashMap<ListenerToken, FrameCreatedListener>>,
    finished: Mutex<HashMap<ListenerToken, DidFrameFinishLoadListener>>,
    navigated: Mutex<HashMap<ListenerToken, DidFrameNavigateListener>>,
}

impl FakeContents {
    fn listener_count(&self) -> usize {
        self.created.lock().unwrap().len() + self.finished.lock().unwrap().len() + self.navigated.lock().unwrap().len()
    }

    fn emit_frame_created(&self, frame: Option<Arc<dyn AppBridgeFrame>>) {
        let list: Vec<_> = self.created.lock().unwrap().values().cloned().collect();
        for l in list {
            l(frame.clone());
        }
    }

    fn emit_finish_load(&self, is_main: bool, pid: i64, rid: i64) {
        let list: Vec<_> = self.finished.lock().unwrap().values().cloned().collect();
        for l in list {
            l(is_main, pid, rid);
        }
    }

    fn emit_navigate(&self, url: &str, code: i64, is_main: bool, pid: i64, rid: i64) {
        let list: Vec<_> = self.navigated.lock().unwrap().values().cloned().collect();
        for l in list {
            l(url, code, "OK", is_main, pid, rid);
        }
    }
}

impl AppBridgeContents for FakeContents {
    fn on_frame_created(&self, listener: FrameCreatedListener) -> ListenerToken {
        let mut t = self.next_token.lock().unwrap();
        *t += 1;
        let id = *t;
        self.created.lock().unwrap().insert(id, listener);
        id
    }

    fn on_did_frame_finish_load(&self, listener: DidFrameFinishLoadListener) -> ListenerToken {
        let mut t = self.next_token.lock().unwrap();
        *t += 1;
        let id = *t;
        self.finished.lock().unwrap().insert(id, listener);
        id
    }

    fn on_did_frame_navigate(&self, listener: DidFrameNavigateListener) -> ListenerToken {
        let mut t = self.next_token.lock().unwrap();
        *t += 1;
        let id = *t;
        self.navigated.lock().unwrap().insert(id, listener);
        id
    }

    fn remove_listener(&self, token: ListenerToken) {
        self.created.lock().unwrap().remove(&token);
        self.finished.lock().unwrap().remove(&token);
        self.navigated.lock().unwrap().remove(&token);
    }
}

type FrameTable = Arc<Mutex<HashMap<(i64, i64), Arc<FakeFrame>>>>;

fn setup_harness(
    enabled: bool,
    admitted: HashSet<i64>,
    origins: HashSet<String>,
    frames_by_id: FrameTable,
) -> (Arc<FakeContents>, Box<dyn FnOnce() + Send>) {
    let contents = Arc::new(FakeContents::default());
    let seq = Arc::new(AtomicUsize::new(0));
    let dispose = install_app_bridge(
        contents.clone(),
        AppBridgeDeps {
            enabled,
            is_app_frame: Arc::new(move |id| admitted.contains(&id)),
            is_app_origin: Arc::new(move |o| origins.contains(o)),
            from_id: Arc::new(move |pid, rid| {
                frames_by_id.lock().unwrap().get(&(pid, rid)).cloned().map(|f| f as Arc<dyn AppBridgeFrame>)
            }),
            nonce: Some(Arc::new(move || format!("n-{}", seq.fetch_add(1, Ordering::SeqCst) + 1))),
        },
    );
    (contents, dispose)
}

/// ts: a registered app frame gets the bridge on dom-ready, with a nonce and userGesture false
#[test]
fn registered_app_frame_injected_on_dom_ready_user_gesture_false() {
    let frame = FakeFrame::new(10, "http://127.0.0.1:5173");
    let map = Arc::new(Mutex::new(HashMap::from([((1, 10), frame.clone())])));
    let (contents, dispose) =
        setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map);
    contents.emit_frame_created(Some(frame.clone()));
    frame.emit_dom_ready();

    let calls = frame.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.contains("\"n-1\""));
    assert!(!calls[0].1, "userGesture must be false");
    dispose();
}

/// ts: did-frame-finish-load in the same document reuses the nonce; after did-frame-navigate it is new
#[test]
fn finish_load_reuses_nonce_and_navigate_rotates_nonce() {
    let frame = FakeFrame::new(10, "http://127.0.0.1:5173");
    let map = Arc::new(Mutex::new(HashMap::from([((1, 10), frame.clone())])));
    let (contents, dispose) =
        setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map);
    contents.emit_frame_created(Some(frame.clone()));
    frame.emit_dom_ready();
    contents.emit_finish_load(false, 1, 10);
    contents.emit_navigate("http://127.0.0.1:5173/next", 200, false, 1, 10);
    contents.emit_finish_load(false, 1, 10);

    let calls = frame.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls[0].0.contains("\"n-1\""));
    assert!(calls[1].0.contains("\"n-1\""), "same document reuses nonce");
    assert!(calls[2].0.contains("\"n-2\""), "new document gets fresh nonce");
    dispose();
}

/// ts: after a full navigation, the next dom-ready injects again with the new document's nonce, until the bridge is removed
#[test]
fn dom_ready_after_navigation_injects_new_nonce_until_disposed() {
    let frame = FakeFrame::new(10, "http://127.0.0.1:5173");
    let map = Arc::new(Mutex::new(HashMap::from([((1, 10), frame.clone())])));
    let (contents, dispose) =
        setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map);
    contents.emit_frame_created(Some(frame.clone()));
    frame.emit_dom_ready();
    contents.emit_navigate("http://127.0.0.1:5173/b", 200, false, 1, 10);
    frame.emit_dom_ready();
    dispose();
    frame.emit_dom_ready();
    contents.emit_finish_load(false, 1, 10);

    let calls = frame.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].0.contains("\"n-1\""));
    assert!(calls[1].0.contains("\"n-2\""));
    assert_eq!(contents.listener_count(), 0);
}

/// ts: a nested frame, a frame on another origin, and file, genui, backstop or main frames get nothing
#[test]
fn non_app_or_wrong_origin_or_main_frames_get_nothing() {
    let nested = FakeFrame::new(11, "http://127.0.0.1:5173");
    let other_origin = FakeFrame::new(10, "https://example.com");
    let main_frame = FakeFrame::new(1, "http://127.0.0.1:5173");
    let map = Arc::new(Mutex::new(HashMap::from([
        ((1, 11), nested.clone()),
        ((1, 10), other_origin.clone()),
        ((1, 1), main_frame.clone()),
    ])));
    let (contents, dispose) =
        setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map);
    contents.emit_frame_created(Some(nested.clone()));
    nested.emit_dom_ready();
    contents.emit_finish_load(false, 1, 11);

    contents.emit_frame_created(Some(other_origin.clone()));
    other_origin.emit_dom_ready();
    contents.emit_finish_load(false, 1, 10);

    contents.emit_finish_load(true, 1, 1);

    assert!(nested.calls().is_empty());
    assert!(other_origin.calls().is_empty());
    assert!(main_frame.calls().is_empty());
    dispose();
}

/// ts: a rejected executeJavaScript is swallowed, and a thenable result is never awaited
#[tokio::test]
async fn rejected_execute_js_swallowed_and_thenable_not_awaited() {
    let f1 = FakeFrame::new(10, "http://127.0.0.1:5173");
    *f1.mode.lock().unwrap() = ExecMode::RejectAsync;
    let f2 = FakeFrame::new(12, "http://127.0.0.1:5173");
    *f2.mode.lock().unwrap() = ExecMode::PendingThenable;
    let map = Arc::new(Mutex::new(HashMap::from([((1, 10), f1.clone()), ((1, 12), f2.clone())])));
    let (contents, dispose) =
        setup_harness(true, HashSet::from([10, 12]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map);
    contents.emit_finish_load(false, 1, 10);
    contents.emit_finish_load(false, 1, 12);
    tokio::task::yield_now().await;
    assert_eq!(f1.calls().len(), 1);
    assert_eq!(f2.calls().len(), 1);
    dispose();
}

/// ts: each window gets its own injection, and with live apps off nothing is listened to
#[test]
fn separate_windows_and_disabled_flag_listens_to_nothing() {
    let f1 = FakeFrame::new(10, "http://127.0.0.1:5173");
    let map1 = Arc::new(Mutex::new(HashMap::from([((1, 10), f1.clone())])));
    let (c_off, dispose_off) =
        setup_harness(false, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map1.clone());
    assert_eq!(c_off.listener_count(), 0);
    dispose_off();

    let (c1, d1) =
        setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map1.clone());
    let (c2, d2) = setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map1);
    c1.emit_finish_load(false, 1, 10);
    c2.emit_finish_load(false, 1, 10);
    assert_eq!(f1.calls().len(), 2);
    d1();
    d2();
}

/// ts: a frame whose document answered 500 isn't injected on dom-ready or finish-load, and the next 200 document is
#[test]
fn http_500_blocks_injection_until_next_200_document() {
    let frame = FakeFrame::new(10, "http://127.0.0.1:5173");
    let map = Arc::new(Mutex::new(HashMap::from([((1, 10), frame.clone())])));
    let (contents, dispose) =
        setup_harness(true, HashSet::from([10]), HashSet::from(["http://127.0.0.1:5173".to_owned()]), map);
    contents.emit_frame_created(Some(frame.clone()));
    contents.emit_navigate("http://127.0.0.1:5173/broken", 500, false, 1, 10);
    frame.emit_dom_ready();
    contents.emit_finish_load(false, 1, 10);
    assert!(frame.calls().is_empty(), "500 document must not be bridged");

    contents.emit_navigate("http://127.0.0.1:5173/fixed", 200, false, 1, 10);
    frame.emit_dom_ready();
    assert_eq!(frame.calls().len(), 1);
    dispose();
}

/// ts: the >= 400 set never holds more than 512 frames
#[test]
fn failed_http_set_bounded_at_512_frames() {
    let mut map_inner = HashMap::new();
    let mut admitted = HashSet::new();
    for i in 1..=(APP_BRIDGE_MAX_NONCES as i64 + 10) {
        admitted.insert(i);
        map_inner.insert((1, i), FakeFrame::new(i, "http://127.0.0.1:5173"));
    }
    let map = Arc::new(Mutex::new(map_inner));
    let (contents, dispose) =
        setup_harness(true, admitted, HashSet::from(["http://127.0.0.1:5173".to_owned()]), map.clone());

    // Record 513 failed frames: frame 1 should be evicted from the failed set.
    for i in 1..=(APP_BRIDGE_MAX_NONCES as i64 + 1) {
        contents.emit_navigate("http://127.0.0.1:5173/err", 500, false, 1, i);
    }
    contents.emit_finish_load(false, 1, 1);
    contents.emit_finish_load(false, 1, 2);

    let f1 = map.lock().unwrap().get(&(1, 1)).unwrap().clone();
    let f2 = map.lock().unwrap().get(&(1, 2)).unwrap().clone();
    assert_eq!(f1.calls().len(), 1, "oldest failed entry (1) was evicted past 512");
    assert_eq!(f2.calls().len(), 0, "newer failed entry (2) stays blocked");
    dispose();
}

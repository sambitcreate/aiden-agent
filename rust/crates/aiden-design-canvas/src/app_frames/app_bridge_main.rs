//! Main-process live app bridge injector (`main/services/design-canvas/app-frames/app-bridge-main.ts`).

use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use uuid::Uuid;

use crate::app_frames::app_bridge_source::app_bridge_injection;
use crate::app_frames::support::BoxFuture;

/// Maximum per-frame nonces and HTTP error flags tracked at once.
pub const APP_BRIDGE_MAX_NONCES: usize = 512;

/// Outcome of calling `execute_javascript` on a frame.
pub enum ExecuteJsResult {
    /// Synchronous completion (or ignored return value).
    Sync,
    /// Asynchronous promise whose rejection must be swallowed without awaiting.
    Async(BoxFuture<'static, Result<(), String>>),
    /// Synchronous error (e.g. frame destroyed between event and call).
    Err(String),
}

/// Minimal `WebFrameMain` interface for bridge injection.
pub trait AppBridgeFrame: Send + Sync {
    /// Unique `frameTreeNodeId`.
    fn frame_tree_node_id(&self) -> i64;
    /// Current frame origin.
    fn origin(&self) -> String;
    /// Execute injected bridge script in the frame's main world (`user_gesture` is always `false`).
    fn execute_javascript(&self, code: String, user_gesture: bool) -> ExecuteJsResult;
    /// Register a `dom-ready` listener on the frame.
    fn on_dom_ready(&self, listener: Arc<dyn Fn() + Send + Sync>);
    /// Whether the frame has been destroyed.
    fn is_destroyed(&self) -> bool {
        false
    }
}

/// Callback registered on `WebContents` for `frame-created`.
pub type FrameCreatedListener = Arc<dyn Fn(Option<Arc<dyn AppBridgeFrame>>) + Send + Sync>;
/// Callback registered on `WebContents` for `did-frame-finish-load`.
pub type DidFrameFinishLoadListener = Arc<dyn Fn(bool, i64, i64) + Send + Sync>;
/// Callback registered on `WebContents` for `did-frame-navigate`.
pub type DidFrameNavigateListener = Arc<dyn Fn(&str, i64, &str, bool, i64, i64) + Send + Sync>;

/// Event listener registration handle returned by [`AppBridgeContents`].
pub type ListenerToken = u64;

/// Minimal `WebContents` event emitter for bridge injection.
pub trait AppBridgeContents: Send + Sync {
    /// Register `frame-created` listener.
    fn on_frame_created(&self, listener: FrameCreatedListener) -> ListenerToken;
    /// Register `did-frame-finish-load` listener.
    fn on_did_frame_finish_load(&self, listener: DidFrameFinishLoadListener) -> ListenerToken;
    /// Register `did-frame-navigate` listener.
    fn on_did_frame_navigate(&self, listener: DidFrameNavigateListener) -> ListenerToken;
    /// Remove any previously registered listener by token.
    fn remove_listener(&self, token: ListenerToken);
}

/// Callback resolving Electron `(processId, routingId)` to an [`AppBridgeFrame`].
pub type FrameFromIdFn = Arc<dyn Fn(i64, i64) -> Option<Arc<dyn AppBridgeFrame>> + Send + Sync>;

/// Dependencies for [`install_app_bridge`].
pub struct AppBridgeDeps {
    /// Feature gate (`enabled`).
    pub enabled: bool,
    /// Admitted app-frame registry lookup (`registry()?.isAppFrame(id)`).
    pub is_app_frame: Arc<dyn Fn(i64) -> bool + Send + Sync>,
    /// Running app origin predicate.
    pub is_app_origin: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// `webFrameMain.fromId(processId, routingId)`.
    pub from_id: FrameFromIdFn,
    /// Optional deterministic nonce generator (defaults to UUID v4).
    pub nonce: Option<Arc<dyn Fn() -> String + Send + Sync>>,
}

struct BridgeInstallState {
    disposed: bool,
    nonces: IndexMap<i64, String>,
    failed: IndexSet<i64>,
}

/// Install the live app bridge injector on `contents`, returning a dispose callback.
pub fn install_app_bridge(contents: Arc<dyn AppBridgeContents>, deps: AppBridgeDeps) -> Box<dyn FnOnce() + Send> {
    if !deps.enabled {
        return Box::new(|| {});
    }

    let make_nonce: Arc<dyn Fn() -> String + Send + Sync> =
        deps.nonce.unwrap_or_else(|| Arc::new(|| Uuid::new_v4().to_string()));
    let state =
        Arc::new(Mutex::new(BridgeInstallState { disposed: false, nonces: IndexMap::new(), failed: IndexSet::new() }));

    let is_app_frame = deps.is_app_frame;
    let is_app_origin = deps.is_app_origin;
    let from_id = deps.from_id;

    let inject = {
        let state = Arc::clone(&state);
        let make_nonce = Arc::clone(&make_nonce);
        let is_app_frame = Arc::clone(&is_app_frame);
        let is_app_origin = Arc::clone(&is_app_origin);
        Arc::new(move |frame_opt: Option<Arc<dyn AppBridgeFrame>>| {
            let Some(frame) = frame_opt else {
                return;
            };
            if frame.is_destroyed() {
                return;
            }
            let frame_id = frame.frame_tree_node_id();
            let origin = frame.origin();

            let nonce = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                if guard.disposed {
                    return;
                }
                if !is_app_frame(frame_id) || !is_app_origin(&origin) {
                    return;
                }
                if guard.failed.contains(&frame_id) {
                    return;
                }
                if let Some(existing) = guard.nonces.get(&frame_id) {
                    existing.clone()
                } else {
                    if guard.nonces.len() >= APP_BRIDGE_MAX_NONCES {
                        guard.nonces.shift_remove_index(0);
                    }
                    let created = make_nonce();
                    guard.nonces.insert(frame_id, created.clone());
                    created
                }
            };

            let code = app_bridge_injection(&nonce);
            match frame.execute_javascript(code, false) {
                ExecuteJsResult::Sync | ExecuteJsResult::Err(_) => {}
                ExecuteJsResult::Async(fut) => {
                    // Never await page result; swallow rejection if an async runtime is active.
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            drop(fut.await);
                        });
                    }
                }
            }
        })
    };

    let created_token = {
        let inject = Arc::clone(&inject);
        contents.on_frame_created(Arc::new(move |frame_opt| {
            if let Some(frame) = frame_opt {
                let inject_cb = Arc::clone(&inject);
                let frame_clone = Arc::clone(&frame);
                frame.on_dom_ready(Arc::new(move || {
                    inject_cb(Some(Arc::clone(&frame_clone)));
                }));
            }
        }))
    };

    let finished_token = {
        let inject = Arc::clone(&inject);
        let from_id = Arc::clone(&from_id);
        contents.on_did_frame_finish_load(Arc::new(move |is_main_frame, process_id, routing_id| {
            if !is_main_frame {
                inject(from_id(process_id, routing_id));
            }
        }))
    };

    let navigated_token = {
        let state = Arc::clone(&state);
        let from_id = Arc::clone(&from_id);
        contents.on_did_frame_navigate(Arc::new(move |_url, code, _status, is_main_frame, process_id, routing_id| {
            if is_main_frame {
                return;
            }
            let Some(frame) = from_id(process_id, routing_id) else {
                return;
            };
            let id = frame.frame_tree_node_id();
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.nonces.shift_remove(&id);
            guard.failed.shift_remove(&id);
            if code >= 400 {
                if guard.failed.len() >= APP_BRIDGE_MAX_NONCES {
                    guard.failed.shift_remove_index(0);
                }
                guard.failed.insert(id);
            }
        }))
    };

    Box::new(move || {
        contents.remove_listener(created_token);
        contents.remove_listener(finished_token);
        contents.remove_listener(navigated_token);
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.disposed = true;
        guard.nonces.clear();
        guard.failed.clear();
    })
}

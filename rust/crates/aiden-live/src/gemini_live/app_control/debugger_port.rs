//! Ported from main/services/gemini-live/app-control/debugger-port.test.ts (implementation:
//! `main/services/gemini-live/app-control/debugger-port.ts`)

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use aiden_json::Value;

/// Another debugger holds the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AidenWindowInspectedError;

impl std::fmt::Display for AidenWindowInspectedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Aiden's window is being inspected.")
    }
}

impl std::error::Error for AidenWindowInspectedError {}

/// The DevTools port on Aiden's own window.
pub trait AidenWindowPort: Send + Sync {
    /// Calls one DevTools method.
    fn call(&self, method: &str, params: Option<Value>) -> BoxFuture;
    /// Subscribes to navigation.
    fn on_navigate(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send>;
    /// Closes the port.
    fn close(&self);
}

type BoxFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send>>;

/// The parts of WebContents the port uses.
pub trait DebuggableContents: Send + Sync {
    /// Destroyed.
    fn is_destroyed(&self) -> bool;
    /// DevTools open.
    fn is_dev_tools_opened(&self) -> bool;
    /// Registers a listener for devtools-opened.
    fn on_dev_tools_opened(&self, listener: Arc<dyn Fn() + Send + Sync>);
    /// Removes the listener.
    fn remove_dev_tools_opened(&self, listener: &Arc<dyn Fn() + Send + Sync>);
    /// Registers navigation listeners.
    fn on_navigate(&self, listener: Arc<dyn Fn() + Send + Sync>);
    /// Removes navigation listeners.
    fn remove_navigate(&self, listener: &Arc<dyn Fn() + Send + Sync>);
    /// Whether any debugger is attached.
    fn debugger_attached(&self) -> bool;
    /// Attaches Live's debugger.
    fn debugger_attach(&self) -> Result<(), String>;
    /// Detaches Live's debugger.
    fn debugger_detach(&self) -> Result<(), String>;
    /// Sends a command.
    fn debugger_send(&self, method: &str, params: Option<Value>) -> BoxFuture;
    /// Registers a detach listener.
    fn on_detach(&self, listener: Arc<dyn Fn() + Send + Sync>);
    /// Removes a detach listener.
    fn remove_detach(&self, listener: &Arc<dyn Fn() + Send + Sync>);
}

struct SharedAttachment {
    users: usize,
    ours: bool,
    detach_listener: Arc<dyn Fn() + Send + Sync>,
    devtools_listener: Arc<dyn Fn() + Send + Sync>,
}

fn attachments() -> &'static Mutex<HashMap<usize, Arc<Mutex<SharedAttachment>>>> {
    static ATTACHMENTS: OnceLock<Mutex<HashMap<usize, Arc<Mutex<SharedAttachment>>>>> = OnceLock::new();
    ATTACHMENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn detach_if_ours(contents: &Arc<dyn DebuggableContents>, shared: &Arc<Mutex<SharedAttachment>>) {
    let should_detach = {
        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
        let was_ours = state.ours;
        state.ours = false;
        was_ours
    };
    if should_detach && !contents.is_destroyed() && contents.debugger_attached() {
        drop(contents.debugger_detach());
    }
}

/// Acquires the shared attachment for one window.
fn acquire(contents: &Arc<dyn DebuggableContents>) -> Arc<Mutex<SharedAttachment>> {
    let key = Arc::as_ptr(contents) as *const () as usize;
    let mut map = attachments().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(shared) = map.get(&key) {
        shared.lock().unwrap_or_else(|e| e.into_inner()).users += 1;
        return Arc::clone(shared);
    }
    let shared = Arc::new(Mutex::new(SharedAttachment {
        users: 1,
        ours: false,
        detach_listener: Arc::new(|| {}),
        devtools_listener: Arc::new(|| {}),
    }));
    let detach_listener: Arc<dyn Fn() + Send + Sync> = {
        let shared = Arc::clone(&shared);
        Arc::new(move || {
            shared.lock().unwrap_or_else(|e| e.into_inner()).ours = false;
        })
    };
    let devtools_listener: Arc<dyn Fn() + Send + Sync> = {
        let contents = Arc::clone(contents);
        let shared = Arc::clone(&shared);
        Arc::new(move || detach_if_ours(&contents, &shared))
    };
    contents.on_detach(Arc::clone(&detach_listener));
    contents.on_dev_tools_opened(Arc::clone(&devtools_listener));
    {
        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
        state.detach_listener = detach_listener;
        state.devtools_listener = devtools_listener;
    }
    map.insert(key, Arc::clone(&shared));
    shared
}

struct SharedPort {
    contents: Arc<dyn DebuggableContents>,
    shared: Arc<Mutex<SharedAttachment>>,
    closed: AtomicBool,
}

impl AidenWindowPort for SharedPort {
    fn call(&self, method: &str, params: Option<Value>) -> BoxFuture {
        let contents = Arc::clone(&self.contents);
        let shared = Arc::clone(&self.shared);
        let method = method.to_owned();
        let closed = self.closed.load(Ordering::SeqCst);
        Box::pin(async move {
            if closed || contents.is_destroyed() {
                return Err("Aiden's window is gone.".to_owned());
            }
            if contents.is_dev_tools_opened() {
                detach_if_ours(&contents, &shared);
                return Err("inspected".to_owned());
            }
            let owns = shared.lock().unwrap_or_else(|e| e.into_inner()).ours;
            if !(owns && contents.debugger_attached()) {
                shared.lock().unwrap_or_else(|e| e.into_inner()).ours = false;
                if contents.debugger_attached() {
                    return Err("inspected".to_owned());
                }
                if contents.debugger_attach().is_err() {
                    return Err("inspected".to_owned());
                }
                shared.lock().unwrap_or_else(|e| e.into_inner()).ours = true;
            }
            contents.debugger_send(&method, params).await
        })
    }

    fn on_navigate(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let listener: Arc<dyn Fn() + Send + Sync> = Arc::from(listener);
        self.contents.on_navigate(Arc::clone(&listener));
        let contents = Arc::clone(&self.contents);
        Box::new(move || {
            if !contents.is_destroyed() {
                contents.remove_navigate(&listener);
            }
        })
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let key = Arc::as_ptr(&self.contents) as *const () as usize;
        let should_remove = {
            let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            state.users = state.users.saturating_sub(1);
            state.users == 0
        };
        if should_remove {
            detach_if_ours(&self.contents, &self.shared);
            let (detach_listener, devtools_listener) = {
                let state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                (Arc::clone(&state.detach_listener), Arc::clone(&state.devtools_listener))
            };
            if !self.contents.is_destroyed() {
                self.contents.remove_detach(&detach_listener);
                self.contents.remove_dev_tools_opened(&devtools_listener);
            }
            attachments().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
    }
}

/// A port for one Live session; closing it releases its share of the attachment.
pub fn create_shared_debugger_port(contents: Arc<dyn DebuggableContents>) -> Option<Arc<dyn AidenWindowPort>> {
    if contents.is_destroyed() {
        return None;
    }
    let shared = acquire(&contents);
    Some(Arc::new(SharedPort { contents, shared, closed: AtomicBool::new(false) }))
}

#[allow(dead_code, reason = "kept for diagnostics")]
static _SEQ: AtomicU64 = AtomicU64::new(0);

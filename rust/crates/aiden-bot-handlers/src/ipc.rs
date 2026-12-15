//! Shared IPC registration and renderer-document-owner primitives for `aiden-bot-handlers`.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;

/// Convert an `aiden_json::Value` to a `serde_json::Value` for `aiden-bots` / `aiden-bot-runtime` APIs.
pub fn to_serde_value(value: &Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// Convert a `serde_json::Value` to an `aiden_json::Value`.
pub fn from_serde_value(value: &serde_json::Value) -> Value {
    aiden_json::to_value(value).unwrap_or(Value::Null)
}

/// Heap-allocated future returned by async IPC handlers.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Result returned by Bot IPC handlers.
pub type IpcResult<T = Value> = Result<T, String>;

/// Unregister callback for `RendererDocumentOwner::on_invalidated`.
pub type DetachListener = Box<dyn FnOnce() + Send>;

/// Invalidation callback registered with a renderer document owner.
pub type InvalidationListener = Box<dyn FnOnce() + Send>;

/// Subscription function for `RendererDocumentOwner::on_invalidated`.
pub type OnInvalidatedFn = Arc<dyn Fn(InvalidationListener) -> DetachListener + Send + Sync>;

/// Lifecycle handle for the renderer document / window that invoked an IPC channel.
/// Port of `RendererDocumentOwner` (`main/services/renderer-document-owner.ts`).
#[derive(Clone)]
pub struct RendererDocumentOwner {
    pub is_destroyed: Arc<dyn Fn() -> bool + Send + Sync>,
    pub on_invalidated: OnInvalidatedFn,
}

impl RendererDocumentOwner {
    /// A document owner that is always live and never invalidates.
    pub fn always_live() -> Self {
        Self { is_destroyed: Arc::new(|| false), on_invalidated: Arc::new(|_listener| Box::new(|| {})) }
    }

    /// A document owner that is already destroyed.
    pub fn destroyed() -> Self {
        Self { is_destroyed: Arc::new(|| true), on_invalidated: Arc::new(|_listener| Box::new(|| {})) }
    }

    /// Create a controllable document owner pair `(owner, trigger)` for desktop windows or tests.
    pub fn controllable() -> (Self, DocumentOwnerController) {
        let state =
            Arc::new(DocumentOwnerState { destroyed: AtomicBool::new(false), listeners: Mutex::new(Vec::new()) });
        let destroyed_state = state.clone();
        let listen_state = state.clone();
        let owner = Self {
            is_destroyed: Arc::new(move || destroyed_state.destroyed.load(Ordering::SeqCst)),
            on_invalidated: Arc::new(move |listener| {
                let id = {
                    let mut guard = listen_state.listeners.lock().unwrap_or_else(|e| e.into_inner());
                    if listen_state.destroyed.load(Ordering::SeqCst) {
                        drop(guard);
                        listener();
                        return Box::new(|| {});
                    }
                    let id = guard.len();
                    guard.push(Some(listener));
                    id
                };
                let detach_state = listen_state.clone();
                Box::new(move || {
                    let mut guard = detach_state.listeners.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(slot) = guard.get_mut(id) {
                        *slot = None;
                    }
                })
            }),
        };
        (owner, DocumentOwnerController { state })
    }

    /// Whether the document has been destroyed or navigated away.
    pub fn is_destroyed(&self) -> bool {
        (self.is_destroyed)()
    }

    /// Register a callback that fires when the document is invalidated or destroyed.
    pub fn on_invalidated(&self, listener: impl FnOnce() + Send + 'static) -> DetachListener {
        (self.on_invalidated)(Box::new(listener))
    }
}

struct DocumentOwnerState {
    destroyed: AtomicBool,
    listeners: Mutex<Vec<Option<InvalidationListener>>>,
}

/// Controller handle paired with [`RendererDocumentOwner::controllable`].
#[derive(Clone)]
pub struct DocumentOwnerController {
    state: Arc<DocumentOwnerState>,
}

impl DocumentOwnerController {
    /// Mark the document destroyed and invoke all registered invalidation listeners.
    pub fn destroy(&self) {
        self.state.destroyed.store(true, Ordering::SeqCst);
        let callbacks: Vec<Box<dyn FnOnce() + Send>> = {
            let mut guard = self.state.listeners.lock().unwrap_or_else(|e| e.into_inner());
            guard.iter_mut().filter_map(Option::take).collect()
        };
        for cb in callbacks {
            cb();
        }
    }
}

/// Simple abort signal shared by long-running handler invocations.
#[derive(Clone, Default)]
pub struct HandlerAbortSignal {
    aborted: Arc<AtomicBool>,
}

impl HandlerAbortSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    pub fn throw_if_aborted(&self) -> IpcResult<()> {
        if self.is_aborted() { Err("This operation was aborted".to_owned()) } else { Ok(()) }
    }
}

/// Drop guard that runs a cleanup closure when dropped.
pub struct Defer<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Defer<F> {
    pub fn new(f: F) -> Self {
        Self(Some(f))
    }
}

impl<F: FnOnce()> Drop for Defer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Type-erased IPC handler function.
pub type IpcHandler = Arc<dyn Fn(RendererDocumentOwner, Value) -> BoxFuture<'static, IpcResult<Value>> + Send + Sync>;

/// Trait implemented by anything that can register IPC channel handlers.
pub trait HandlerRegistrar {
    fn register(&mut self, channel: &str, handler: IpcHandler);
}

/// In-process IPC handler registry mounted by `aiden-desktop` and exercised directly by tests.
#[derive(Default, Clone)]
pub struct BotHandlerRegistry {
    handlers: BTreeMap<String, IpcHandler>,
}

impl BotHandlerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, channel: impl Into<String>, handler: IpcHandler) {
        self.handlers.insert(channel.into(), handler);
    }

    pub fn get(&self, channel: &str) -> Option<&IpcHandler> {
        self.handlers.get(channel)
    }

    pub fn contains(&self, channel: &str) -> bool {
        self.handlers.contains_key(channel)
    }

    pub fn channels(&self) -> Vec<String> {
        self.handlers.keys().cloned().collect()
    }

    pub async fn invoke(&self, channel: &str, owner: RendererDocumentOwner, input: Value) -> IpcResult<Value> {
        let handler = self
            .handlers
            .get(channel)
            .cloned()
            .ok_or_else(|| format!("No handler registered for channel: {channel}"))?;
        handler(owner, input).await
    }

    pub async fn invoke_live(&self, channel: &str, input: Value) -> IpcResult<Value> {
        self.invoke(channel, RendererDocumentOwner::always_live(), input).await
    }
}

impl HandlerRegistrar for BotHandlerRegistry {
    fn register(&mut self, channel: &str, handler: IpcHandler) {
        BotHandlerRegistry::register(self, channel, handler);
    }
}

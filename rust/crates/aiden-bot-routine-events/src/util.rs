//! Shared primitives for the bot routine event sources: bounded JSON copies, JavaScript
//! string semantics, abort signals, keyed serialization, hashing and private durable writes.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use aiden_fs::{StoreError, WriteAtomic, WriteJson, write_json_atomic};
use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size as js_utf8_size};
use aiden_json::{JsString, Object, Value};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

/// Exact UTF-8 byte size of a JavaScript string (`Buffer.byteLength(text, "utf8")`).
pub fn utf8_len(text: &str) -> i64 {
    text.len() as i64
}

/// JavaScript `text.length` (UTF-16 code units).
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JavaScript `text.slice(0, units)` that never splits a scalar.
pub fn slice_utf16(text: &str, units: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|ch| {
            used += ch.len_utf16();
            used <= units
        })
        .collect()
}

/// JavaScript `text.trim()`: ECMAScript white space and line terminators.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}')
}

/// JavaScript `text.slice(0, units)` over exact UTF-16 units (may keep a lone high surrogate, as TS).
pub fn slice_utf16_js(text: &JsString, units: usize) -> JsString {
    let all = text.to_utf16();
    JsString::from_utf16(&all[..units.min(all.len())])
}

/// `capitalize` helper for error messages.
pub fn is_plain_object(value: &Value) -> bool {
    value.is_object()
}

pub fn object(value: &Value) -> Option<&Object> {
    value.as_object()
}

pub fn object_mut(value: &mut Value) -> Option<&mut Object> {
    value.as_object_mut()
}

pub fn string(value: &Value) -> Option<&str> {
    value.as_str()
}

/// A bounded copy of JSON-shaped values (`copyBoundedJson`).
#[derive(Debug, Clone, Copy)]
pub struct BoundedBounds {
    pub max_nodes: usize,
    pub max_depth: usize,
    pub max_size: i64,
}

impl BoundedBounds {
    pub const fn new(max_nodes: usize, max_depth: usize, max_size: i64) -> Self {
        Self { max_nodes, max_depth, max_size }
    }
}

pub fn copy_bounded(value: &Value, bounds: BoundedBounds) -> Option<Value> {
    copy_bounded_json(
        value,
        &JsonCopyBounds {
            max_nodes: bounds.max_nodes,
            max_depth: bounds.max_depth,
            max_size: bounds.max_size,
            measure: |text| js_utf8_size(text),
        },
    )
}

/// `Buffer.byteLength(JSON.stringify(copy), "utf8")`.
pub fn json_bytes(value: &Value) -> i64 {
    aiden_json::to_string(value).len() as i64
}

pub fn sha256_hex(text: &str) -> String {
    sha256_bytes(text.as_bytes())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => out.push_str(&aiden_json::to_string(value)),
        Value::String(text) => out.push_str(&aiden_json::to_string(&Value::String(text.clone()))),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| compare_js(a, b));
            out.push('{');
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&aiden_json::to_string(&Value::from((*key).clone())));
                out.push(':');
                canonical(item, out);
            }
            out.push('}');
        }
    }
}

/// JavaScript `<` string ordering by UTF-16 code units.
pub fn compare_js(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

/// JSON with object keys sorted recursively (`JSON.stringify(canonical(value))`).
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    canonical(value, &mut out);
    out
}

/// SHA-256 of canonical JSON.
pub fn digest_json(value: &Value) -> String {
    sha256_hex(&canonical_json(value))
}

/// Convert a JSON value to `serde_json::Value` for the schema compiler. Lone surrogates are
/// refused because a schema carrying them cannot be understood.
pub fn to_serde_json(value: &Value) -> Result<serde_json::Value, String> {
    fn check(value: &Value) -> Result<(), String> {
        match value {
            Value::String(text) if text.has_lone_surrogates() => {
                Err("JSON text contains an unpaired surrogate.".to_owned())
            }
            Value::Array(items) => items.iter().try_for_each(check),
            Value::Object(map) => map.values().try_for_each(check),
            _ => Ok(()),
        }
    }
    check(value)?;
    serde_json::to_value(value).map_err(|error| error.to_string())
}

pub fn from_serde_json(value: serde_json::Value) -> Value {
    Value::from(value)
}

/// Convert a JSON number that must be a safe integer and non-negative.
pub fn safe_nonneg_int(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|n| *n >= 0)
}

pub fn safe_int(value: &Value) -> Option<i64> {
    value.as_i64()
}

/// JavaScript truthiness for non-boolean checks when needed.
pub fn non_empty_string(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty())
}

// ---------------------------------------------------------------------------------------------
// AbortSignal
// ---------------------------------------------------------------------------------------------

/// The reason a deadline signal aborts with.
pub const TIMEOUT_REASON: &str = "The operation was aborted due to timeout";

type AbortListener = Box<dyn FnOnce(String) + Send>;

#[derive(Default)]
struct SignalState {
    reason: Option<String>,
    next_listener: u64,
    listeners: Vec<(u64, AbortListener)>,
}

struct SignalInner {
    state: Mutex<SignalState>,
    sender: watch::Sender<Option<String>>,
    deadline: Option<(SystemClock, Duration)>,
    timer: Option<tokio::task::JoinHandle<()>>,
    /// The inputs of a combined signal and this signal's listener on each.
    parents: Mutex<Vec<(AbortSignal, Option<u64>)>>,
}

impl SignalInner {
    fn new() -> Self {
        Self {
            state: Mutex::default(),
            sender: watch::channel(None).0,
            deadline: None,
            timer: None,
            parents: Mutex::default(),
        }
    }
}

impl Drop for SignalInner {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
        for (parent, listener) in self.parents.get_mut().unwrap_or_else(PoisonError::into_inner).drain(..) {
            if let Some(id) = listener {
                parent.remove_listener(id);
            }
        }
    }
}

/// A cloneable cancellation signal matching the `AbortSignal` subset used by the TS services.
/// Listeners run synchronously inside `abort`, outside every lock; a combined signal holds its
/// inputs, never the other way round, so a finished operation leaves nothing on a long-lived input.
#[derive(Clone)]
pub struct AbortSignal {
    inner: Arc<SignalInner>,
}

impl std::fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbortSignal").field("aborted", &self.is_aborted()).finish()
    }
}

impl Default for AbortSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl AbortSignal {
    pub fn new() -> Self {
        Self { inner: Arc::new(SignalInner::new()) }
    }

    /// A signal that aborts after `delay` (`AbortSignal.timeout`).
    pub fn timeout(delay: Duration) -> Self {
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + delay;
        Self {
            inner: Arc::new_cyclic(|weak: &Weak<SignalInner>| {
                let weak = weak.clone();
                let timer = tokio::runtime::Handle::try_current().ok().map(|handle| {
                    handle.spawn(async move {
                        tokio::time::sleep(delay).await;
                        if let Some(inner) = weak.upgrade() {
                            Self { inner }.abort(TIMEOUT_REASON);
                        }
                    })
                });
                let mut inner = SignalInner::new();
                inner.deadline = Some((clock, deadline));
                inner.timer = timer;
                inner
            }),
        }
    }

    /// Combine signals: aborts as soon as any input aborts.
    pub fn any(signals: &[Self]) -> Self {
        let combined = Self::new();
        for parent in signals {
            let target = Arc::downgrade(&combined.inner);
            let listener = parent.add_listener(Box::new(move |reason| {
                if let Some(inner) = target.upgrade() {
                    Self { inner }.abort(reason);
                }
            }));
            combined.inner.parents.lock().unwrap_or_else(PoisonError::into_inner).push((parent.clone(), listener));
        }
        combined
    }

    /// This signal as the MCP client's, for as long as the returned value lives.
    pub fn for_mcp(&self) -> McpAbort {
        let signal = aiden_mcp::rpc::AbortSignal::new();
        let source = Self::any(std::slice::from_ref(self));
        let target = signal.clone();
        source.add_listener(Box::new(move |reason| target.abort(aiden_mcp::rpc::McpError::cancelled(reason))));
        McpAbort { signal, _source: source }
    }

    /// Adds a listener; one on an aborted signal runs at once and keeps no registration.
    fn add_listener(&self, listener: AbortListener) -> Option<u64> {
        if let Some(reason) = self.reason() {
            listener(reason);
            return None;
        }
        let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reason) = state.reason.clone() {
            drop(state);
            listener(reason);
            return None;
        }
        let id = state.next_listener;
        state.next_listener += 1;
        state.listeners.push((id, listener));
        Some(id)
    }

    fn remove_listener(&self, id: u64) {
        let removed = {
            let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.listeners.iter().position(|(listener, _)| *listener == id).map(|at| state.listeners.swap_remove(at))
        };
        drop(removed);
    }

    /// Register a synchronous listener for abort (called immediately when already aborted). It
    /// fires at most once, and as long as any input of a combined signal is alive.
    pub fn on_abort(&self, listener: impl FnOnce(String) + Send + 'static) {
        let once: Arc<Mutex<Option<AbortListener>>> = Arc::new(Mutex::new(Some(Box::new(listener))));
        self.attach(&once);
    }

    fn attach(&self, once: &Arc<Mutex<Option<AbortListener>>>) {
        let held = once.clone();
        self.add_listener(Box::new(move |reason| {
            let listener = held.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(listener) = listener {
                listener(reason);
            }
        }));
        for parent in self.parents() {
            parent.attach(once);
        }
    }

    fn parents(&self) -> Vec<Self> {
        self.inner
            .parents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(parent, _)| parent.clone())
            .collect()
    }

    pub fn abort(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let listeners = {
            let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.reason.is_some() {
                return;
            }
            state.reason = Some(reason.clone());
            std::mem::take(&mut state.listeners)
        };
        self.inner.sender.send_replace(Some(reason.clone()));
        for (_, listener) in listeners {
            listener(reason.clone());
        }
    }

    pub fn is_aborted(&self) -> bool {
        self.reason().is_some()
    }

    /// The reason it aborted with. A passed deadline counts before its timer has run.
    pub fn reason(&self) -> Option<String> {
        if let Some(reason) = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner).reason.clone() {
            return Some(reason);
        }
        if self.inner.deadline.as_ref().is_some_and(|(clock, at)| clock.monotonic() >= *at) {
            return Some(TIMEOUT_REASON.to_owned());
        }
        self.parents().iter().find_map(Self::reason)
    }

    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> Result<(), String> {
        self.reason().map_or(Ok(()), Err)
    }

    pub fn throw_if_aborted(&self) -> Result<(), String> {
        self.check()
    }

    /// Resolves once the signal aborts, with its reason.
    pub async fn cancelled(&self) -> String {
        let mut receiver = self.inner.sender.subscribe();
        loop {
            if let Some(reason) = self.reason() {
                return reason;
            }
            // The sender lives in `self`, so this only ends with a change.
            if receiver.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

/// An [`AbortSignal`] mirrored into the MCP client's own type.
pub struct McpAbort {
    pub signal: aiden_mcp::rpc::AbortSignal,
    _source: AbortSignal,
}

/// Race a future against an abort signal, rejecting with the signal's reason.
pub async fn race_abort<T>(signal: &AbortSignal, future: impl Future<Output = T>) -> Result<T, String> {
    if let Some(reason) = signal.reason() {
        return Err(reason);
    }
    tokio::select! {
        biased;
        reason = signal.cancelled() => Err(reason),
        value = future => Ok(value),
    }
}

// ---------------------------------------------------------------------------------------------
// Keyed serial execution
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct KeyedSerial {
    locks: Arc<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>>,
}

impl KeyedSerial {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn run<T>(&self, key: &str, future: impl Future<Output = T>) -> T {
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            match locks.get(key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    locks.retain(|_, held| held.strong_count() > 0);
                    let lock = Arc::new(tokio::sync::Mutex::new(()));
                    locks.insert(key.to_owned(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        let _guard = lock.lock().await;
        future.await
    }
}

// ---------------------------------------------------------------------------------------------
// Private durable writes
// ---------------------------------------------------------------------------------------------

pub type PublishFence<'a> = &'a dyn Fn() -> Result<(), String>;
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Write `value` as compact JSON (optionally with a trailing newline) through the atomic writer.
pub fn write_json_atomic_fenced(
    path: &std::path::Path,
    value: &Value,
    trailing_newline: bool,
    mode: u32,
    mkdir_mode: Option<u32>,
    fence: Option<PublishFence<'_>>,
    io: Option<&dyn aiden_fs::DurableIo>,
) -> Result<(), String> {
    let store_fence = fence.map(|fence| move || fence().map_err(StoreError::other));
    let before_publish = store_fence.as_ref().map(|f| f as &dyn Fn() -> Result<(), StoreError>);
    let write = WriteAtomic { mode: Some(mode), mkdir_mode, before_publish, io, ..WriteAtomic::default() };
    write_json_atomic(path, value, WriteJson { space: None, trailing_newline, write })
        .map_err(|error| error.to_string())
}

/// Write exact bytes atomically: `mode` on the file, `mkdir_mode` on folders it creates, `fence`
/// once the staged bytes are durable and again right before the publish.
pub fn write_bytes_atomic_fenced(
    path: &std::path::Path,
    bytes: &[u8],
    mode: u32,
    mkdir_mode: Option<u32>,
    fence: Option<PublishFence<'_>>,
) -> Result<(), String> {
    let store_fence = fence.map(|fence| move || fence().map_err(StoreError::other));
    let before_publish = store_fence.as_ref().map(|f| f as &dyn Fn() -> Result<(), StoreError>);
    let write = WriteAtomic { mode: Some(mode), mkdir_mode, before_publish, ..WriteAtomic::default() };
    aiden_fs::write_file_atomic(path, bytes, write).map_err(|error| error.to_string())
}

/// Read a file as text; `None` when it doesn't exist.
pub fn read_text_optional(path: &std::path::Path) -> std::io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// A `JsString` from plain text.
pub fn js(text: &str) -> JsString {
    JsString::from(text)
}

/// Build an object from key/value pairs.
pub fn obj(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let mut object = Object::new();
    for (key, value) in entries {
        object.insert(key, value);
    }
    Value::Object(object)
}

/// Parse JSON as `JSON.parse` (preserving lone surrogates and JavaScript key order).
pub fn parse_json(text: &str) -> Result<Value, String> {
    aiden_json::parse(text).map_err(|error| error.to_string())
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &Value) -> String {
    aiden_json::to_string(value)
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(value: &Value) -> String {
    aiden_json::to_string_pretty(value)
}

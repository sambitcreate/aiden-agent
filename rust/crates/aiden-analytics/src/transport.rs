//! port-of: main/services/analytics/analytics-client.test.ts
//!
//! What the service sends through (`PostHogTransport` in `analytics-client.ts`, the logging
//! transport of `analytics-service.ts:127-160`).
//!
//! The default feature set exposes exactly two transports the app can select, neither of which
//! touches the network: [`NoopTransport`] and [`LogTransport`] (`AIDEN_ANALYTICS_DEBUG=1` in a
//! development build). [`PostHogTransport`] exists in every build so the parity tests run the real
//! batching engine against loopback fakes, but only a `distribution` build with a project key
//! constructs it ([`PostHogTransport::new`]), and its host is a fixed constant (AGENTS.md "Network
//! and privacy").
//!
//! The engine is the part of `posthog-node` the app relies on, kept here instead of in an SDK:
//! `flushAt` 20 / every 30 s, `maxQueueSize` 500, batches of at most 100, retries with a fixed
//! delay, a rejected batch dropped instead of retried, the immediate send that reports whether the
//! request was accepted, and the revocation that aborts what is queued or in retry so a discard,
//! opt-out or shutdown cannot leave a request behind. `before_send` is
//! [`crate::core::validate_outgoing_event`], the same guard the log transport uses.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_json::{Object, Value};

use crate::core::{AnalyticsMessage, validate_outgoing_event};

/// The service-side transport (`PostHogTransport` in TS).
pub trait ServiceTransport: Send + Sync {
    /// Queue a message for the next batch.
    fn capture(&self, message: AnalyticsMessage);
    /// Drop whatever is queued and refuse later captures.
    fn revoke_queue(&self);
    /// Send `analytics_disabled` on its own request, then stop. May block (the service bounds it).
    fn capture_opt_out(&self, message: AnalyticsMessage);
    /// Send one message on its own request; whether it was accepted.
    fn capture_now(&self, message: AnalyticsMessage) -> bool;
    /// Begin sending one message on its own request **without blocking**: the decision is made
    /// now (a crash must not be lost to a later consent change), and the returned closure reports
    /// whether the send completed when it is run on a worker thread.
    fn capture_now_begin(&self, message: AnalyticsMessage) -> Box<dyn FnOnce() -> bool + Send> {
        let accepted = self.capture_now(message);
        Box::new(move || accepted)
    }
    /// Send what is queued.
    fn flush(&self);
    /// Send what is queued within `timeout`, then stop.
    fn shutdown(&self, timeout: Duration);
    /// Stop without sending what is queued.
    fn discard(&self);
}

/// The transports this build contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// Drops everything.
    Noop,
    /// Writes would-be events to the development log.
    Log,
    /// Sends to the fixed PostHog US host (`distribution` builds only).
    #[cfg(feature = "distribution")]
    PostHog,
}

/// Every transport compiled into this build.
pub const fn available_transports() -> &'static [TransportKind] {
    #[cfg(feature = "distribution")]
    {
        &[TransportKind::Noop, TransportKind::Log, TransportKind::PostHog]
    }
    #[cfg(not(feature = "distribution"))]
    {
        &[TransportKind::Noop, TransportKind::Log]
    }
}

/// A transport that drops everything (and accepts nothing sent on its own request).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopTransport;

impl ServiceTransport for NoopTransport {
    fn capture(&self, _message: AnalyticsMessage) {}
    fn revoke_queue(&self) {}
    fn capture_opt_out(&self, _message: AnalyticsMessage) {}
    fn capture_now(&self, _message: AnalyticsMessage) -> bool {
        false
    }
    fn flush(&self) {}
    fn shutdown(&self, _timeout: Duration) {}
    fn discard(&self) {}
}

/// Where the log transport writes one line.
pub type LogWriter = Box<dyn Fn(&str) + Send + Sync>;

/// `createLoggingTransport`: every message goes through the same outgoing guard, then to the dev
/// log as `[analytics debug] <event> <json>` instead of the network.
pub struct LogTransport {
    write: LogWriter,
    stopped: AtomicBool,
    revoked: AtomicBool,
}

impl std::fmt::Debug for LogTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogTransport").field("stopped", &self.stopped).finish_non_exhaustive()
    }
}

impl LogTransport {
    /// A log transport writing through `write`.
    pub fn new(write: LogWriter) -> Self {
        Self { write, stopped: AtomicBool::new(false), revoked: AtomicBool::new(false) }
    }

    fn emit(&self, message: &AnalyticsMessage) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let Some(checked) = validate_outgoing_event(&message.event, Some(&message.properties)) else { return };
        // The dev log caps a line at 1,024 characters, so the frames go last.
        let mut fields = Object::new();
        let mut exceptions = None;
        for (key, value) in checked {
            if key == "$exception_list" {
                exceptions = Some(value);
            } else {
                fields.insert(key, value);
            }
        }
        if let Some(exceptions) = exceptions {
            fields.insert("$exception_list", exceptions);
        }
        let line = format!("[analytics debug] {} {}", message.event, aiden_json::to_string(&Value::Object(fields)));
        (self.write)(&line);
    }
}

impl ServiceTransport for LogTransport {
    fn capture(&self, message: AnalyticsMessage) {
        if !self.revoked.load(Ordering::SeqCst) {
            self.emit(&message);
        }
    }
    fn revoke_queue(&self) {
        self.revoked.store(true, Ordering::SeqCst);
    }
    fn capture_opt_out(&self, message: AnalyticsMessage) {
        self.emit(&message);
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn capture_now(&self, message: AnalyticsMessage) -> bool {
        if self.revoked.load(Ordering::SeqCst) || self.stopped.load(Ordering::SeqCst) {
            return false;
        }
        self.emit(&message);
        true
    }
    fn flush(&self) {}
    fn shutdown(&self, _timeout: Duration) {
        self.stopped.store(true, Ordering::SeqCst);
    }
    fn discard(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

/// Wait `duration` without `thread::sleep` (the workspace's clock seam).
fn pause(duration: Duration) {
    let (_keep, idle) = std::sync::mpsc::channel::<()>();
    let _ignored = idle.recv_timeout(duration);
}

/// The analytics host: product analytics go only here (AGENTS.md "Network and privacy").
pub const POSTHOG_HOST: &str = "https://us.i.posthog.com";
/// `ANALYTICS_SHUTDOWN_TIMEOUT_MS`.
pub const ANALYTICS_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1_500);
/// `flushAt: 20`.
pub const FLUSH_AT: usize = 20;
/// `flushInterval: 30_000`.
pub const FLUSH_INTERVAL: Duration = Duration::from_secs(30);
/// `maxQueueSize: 500`.
pub const MAX_QUEUE_SIZE: usize = 500;
/// `requestTimeout: 10_000`.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// `fetchRetryCount: 3`.
pub const FETCH_RETRY_COUNT: u32 = 3;
/// `fetchRetryDelay: 3000` (posthog-node's default; tests shorten it).
pub const FETCH_RETRY_DELAY: Duration = Duration::from_secs(3);

/// How one request ended, classified the way posthog-node classifies a failed send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostError {
    /// A 4xx the server will keep refusing (or a redirect refusal): drop the batch, do not retry.
    Refused,
    /// A network failure, timeout, 408/429 or 5xx: retryable.
    Unavailable,
}

/// Whether a request may still be dispatched. Revoking (`discard`, `revokeQueue`) aborts it; the
/// final opt-out request gets a signal that is never aborted, like the separate client TS builds.
#[derive(Debug, Clone)]
pub struct PostSignal(Arc<AtomicBool>);

impl PostSignal {
    /// A signal that is never aborted.
    pub fn never() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// Whether dispatch was revoked.
    pub fn is_aborted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn abort(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// One POST to the fixed host (`fetch` in `PostHogTransportOptions`).
pub trait PostHogPoster: Send + Sync {
    /// POST `body` to `url`. Implementations never follow redirects and never throw.
    fn post(&self, url: &str, body: &str, signal: &PostSignal) -> Result<(), PostError>;
}

/// The real poster: `aiden-net-trust`'s agent, redirects off, statuses read by hand.
#[derive(Debug, Clone)]
pub struct UreqPoster {
    agent: ureq::Agent,
}

impl UreqPoster {
    /// A poster with the app's certificate check, no proxy and no redirects.
    pub fn new() -> Self {
        let config = aiden_net_trust::agent_config()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .build();
        Self { agent: ureq::Agent::new_with_config(config) }
    }
}

impl Default for UreqPoster {
    fn default() -> Self {
        Self::new()
    }
}

impl PostHogPoster for UreqPoster {
    fn post(&self, url: &str, body: &str, signal: &PostSignal) -> Result<(), PostError> {
        if signal.is_aborted() {
            return Err(PostError::Unavailable);
        }
        let response = self.agent.post(url).header("Content-Type", "application/json").send(body.as_bytes());
        match response {
            Ok(response) if (200..300).contains(&response.status().as_u16()) => Ok(()),
            Ok(response) => Err(classify_status(response.status().as_u16())),
            Err(ureq::Error::StatusCode(code)) => match classify_status(code) {
                PostError::Unavailable => Err(PostError::Unavailable),
                PostError::Refused => Err(PostError::Refused),
            },
            Err(_) => Err(PostError::Unavailable),
        }
    }
}

/// `isPostHogFetchRetryableError`: 408, 429 and 5xx (and a redirect refusal) are transient.
fn classify_status(status: u16) -> PostError {
    match status {
        408 | 429 => PostError::Unavailable,
        300..=399 => PostError::Unavailable,
        500..=599 => PostError::Unavailable,
        _ => PostError::Refused,
    }
}

/// What the transport reports through `onError`: an error kind, never a payload.
pub type PostErrorSink = Box<dyn Fn(&str) + Send + Sync>;

struct QueueState {
    messages: Vec<AnalyticsMessage>,
    stopped: bool,
    revoked: bool,
}

struct Inner {
    api_key: String,
    poster: Arc<dyn PostHogPoster>,
    queue: std::sync::Mutex<QueueState>,
    signal: PostSignal,
    flush_lock: std::sync::Mutex<()>,
    retry_delay: Duration,
    retry_count: u32,
    ids: Arc<dyn aiden_core::IdSource>,
    on_error: PostErrorSink,
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        match self.queue.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn report(&self, kind: &str) {
        (self.on_error)(kind);
    }

    fn payload(message: &AnalyticsMessage) -> Option<Value> {
        let properties = validate_outgoing_event(&message.event, Some(&message.properties))?;
        let mut o = Object::new();
        o.insert("event", message.event.as_str().into());
        o.insert("distinct_id", message.distinct_id.as_str().into());
        o.insert("properties", Value::Object(properties));
        if let Some(uuid) = &message.uuid {
            o.insert("uuid", uuid.as_str().into());
        }
        if let Some(timestamp) = &message.timestamp {
            o.insert("timestamp", timestamp.as_str().into());
        }
        Some(Value::Object(o))
    }

    /// One `/batch/` request. The batch is already validated, exactly like `before_send`.
    fn request(&self, batch: &[Value], signal: &PostSignal) -> Result<(), PostError> {
        let mut body = Object::new();
        body.insert("api_key", self.api_key.as_str().into());
        body.insert("batch", Value::Array(batch.to_vec()));
        let text = aiden_json::to_string(&Value::Object(body));
        let url = format!("{POSTHOG_HOST}/batch/");
        self.poster.post(&url, &text, signal)
    }

    fn dispatch(&self, messages: &[AnalyticsMessage], signal: &PostSignal) -> Result<(), PostError> {
        let batch: Vec<Value> = messages.iter().filter_map(Self::payload).collect();
        if batch.is_empty() {
            // `before_send` dropped everything: nothing is requested and nothing failed.
            return Ok(());
        }
        let mut attempt = 0u32;
        loop {
            if signal.is_aborted() {
                return Err(PostError::Unavailable);
            }
            if attempt > 0 {
                pause(self.retry_delay);
                if signal.is_aborted() {
                    return Err(PostError::Unavailable);
                }
            }
            match self.request(&batch, signal) {
                Ok(()) => return Ok(()),
                Err(PostError::Refused) => return Err(PostError::Refused),
                Err(PostError::Unavailable) if attempt < self.retry_count => attempt += 1,
                Err(PostError::Unavailable) => return Err(PostError::Unavailable),
            }
        }
    }

    fn dispatch_and_report(&self, messages: &[AnalyticsMessage], signal: &PostSignal) -> Result<(), PostError> {
        match self.dispatch(messages, signal) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.report(if signal.is_aborted() { "revoked" } else { "request" });
                Err(error)
            }
        }
    }
}

/// Batches validated messages to the fixed PostHog US host. Only a distribution build with a
/// project key constructs the production form ([`PostHogTransport::new`]); tests inject a loopback
/// poster through [`PostHogTransport::with_poster`].
#[derive(Clone)]
pub struct PostHogTransport {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for PostHogTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostHogTransport").finish_non_exhaustive()
    }
}

impl PostHogTransport {
    /// The production transport: the real poster and the SDK's background flush timer
    /// (`flushAt`/`flushInterval`). Exists only in a distribution build, which is also the only
    /// build whose factory has a key.
    #[cfg(feature = "distribution")]
    pub fn new(api_key: &'static str, on_error: PostErrorSink) -> Self {
        let transport = Self::with_parts(
            api_key.to_owned(),
            Arc::new(UreqPoster::new()),
            FETCH_RETRY_DELAY,
            Arc::new(aiden_core::RandomIds),
            on_error,
        );
        transport.start_flush_timer();
        transport
    }

    /// A transport over an injected poster (tests, and the distribution factory above).
    pub fn with_poster(
        api_key: impl Into<String>,
        poster: Arc<dyn PostHogPoster>,
        retry_delay: Duration,
        on_error: PostErrorSink,
    ) -> Self {
        Self::with_parts(api_key.into(), poster, retry_delay, Arc::new(aiden_core::RandomIds), on_error)
    }

    fn with_parts(
        api_key: String,
        poster: Arc<dyn PostHogPoster>,
        retry_delay: Duration,
        ids: Arc<dyn aiden_core::IdSource>,
        on_error: PostErrorSink,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                api_key,
                poster,
                queue: std::sync::Mutex::new(QueueState { messages: Vec::new(), stopped: false, revoked: false }),
                signal: PostSignal::never(),
                flush_lock: std::sync::Mutex::new(()),
                retry_delay,
                retry_count: FETCH_RETRY_COUNT,
                ids,
                on_error,
            }),
        }
    }

    /// The SDK's flush timer: every [`FLUSH_INTERVAL`], and when the queue reaches [`FLUSH_AT`].
    #[cfg(feature = "distribution")]
    fn start_flush_timer(&self) {
        let transport = self.clone();
        let spawned = std::thread::Builder::new().name("aiden-analytics-flush".to_owned()).spawn(move || {
            loop {
                pause(FLUSH_INTERVAL);
                {
                    let state = transport.inner.lock();
                    if state.stopped || state.revoked {
                        return;
                    }
                }
                transport.flush();
            }
        });
        if spawned.is_err() {
            self.inner.report("timer");
        }
    }

    fn ensure_uuid(&self, message: &mut AnalyticsMessage) {
        if message.uuid.is_none() {
            message.uuid = Some(self.inner.ids.uuid());
        }
    }
}

impl ServiceTransport for PostHogTransport {
    fn capture(&self, mut message: AnalyticsMessage) {
        {
            let mut state = self.inner.lock();
            if state.stopped || state.revoked {
                return;
            }
            if state.messages.len() >= MAX_QUEUE_SIZE {
                state.messages.remove(0);
            }
            self.ensure_uuid(&mut message);
            state.messages.push(message);
            if state.messages.len() < FLUSH_AT {
                return;
            }
        }
        // `flushAt`: the SDK flushes in the background; a capture must never wait on the network.
        let transport = self.clone();
        let spawned = std::thread::Builder::new().name("aiden-analytics-flush-at".to_owned()).spawn(move || {
            transport.flush();
        });
        if spawned.is_err() {
            self.inner.report("timer");
        }
    }

    fn revoke_queue(&self) {
        let mut state = self.inner.lock();
        state.revoked = true;
        state.messages.clear();
        drop(state);
        self.inner.signal.abort();
    }

    fn capture_opt_out(&self, message: AnalyticsMessage) {
        if message.event != "analytics_disabled" {
            return;
        }
        {
            let mut state = self.inner.lock();
            // A stopped client is already past its opt-out. A revoked one still sends it: the
            // service revokes the normal queue before it asks for the final event, as TS does.
            if state.stopped {
                return;
            }
            // A flush or shutdown already in flight must lose its right to dispatch before the
            // final request starts, and the queued lifecycle batch is dropped.
            state.stopped = true;
            state.messages.clear();
        }
        self.inner.signal.abort();
        let mut message = message;
        self.ensure_uuid(&mut message);
        // The separate final client's signal is never aborted by a later discard.
        let _ignored = self.inner.dispatch_and_report(std::slice::from_ref(&message), &PostSignal::never());
    }

    fn capture_now(&self, mut message: AnalyticsMessage) -> bool {
        {
            let state = self.inner.lock();
            if state.stopped || state.revoked {
                return false;
            }
        }
        self.ensure_uuid(&mut message);
        let signal = self.inner.signal.clone();
        self.inner.dispatch_and_report(std::slice::from_ref(&message), &signal).is_ok()
    }

    fn flush(&self) {
        let _guard = match self.inner.flush_lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let queued = {
            let mut state = self.inner.lock();
            if state.stopped || state.revoked {
                return;
            }
            std::mem::take(&mut state.messages)
        };
        if queued.is_empty() {
            return;
        }
        let signal = self.inner.signal.clone();
        let mut remaining: Vec<AnalyticsMessage> = Vec::new();
        for chunk in queued.chunks(100) {
            match self.inner.dispatch_and_report(chunk, &signal) {
                Ok(()) | Err(PostError::Refused) => {}
                Err(PostError::Unavailable) if !signal.is_aborted() => remaining.extend_from_slice(chunk),
                Err(PostError::Unavailable) => {}
            }
        }
        if !remaining.is_empty() {
            let mut state = self.inner.lock();
            if !state.stopped && !state.revoked {
                // posthog-node keeps a network failure queued for the next flush.
                remaining.extend(std::mem::take(&mut state.messages));
                let overflow = remaining.len().saturating_sub(MAX_QUEUE_SIZE);
                if overflow > 0 {
                    remaining.drain(..overflow);
                }
                state.messages = remaining;
            }
        }
    }

    fn shutdown(&self, _timeout: Duration) {
        let _guard = match self.inner.flush_lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let queued = {
            let mut state = self.inner.lock();
            if state.stopped {
                return;
            }
            state.stopped = true;
            std::mem::take(&mut state.messages)
        };
        if queued.is_empty() {
            return;
        }
        let signal = self.inner.signal.clone();
        for chunk in queued.chunks(100) {
            let _ignored = self.inner.dispatch_and_report(chunk, &signal);
        }
    }

    fn discard(&self) {
        {
            let mut state = self.inner.lock();
            state.stopped = true;
            state.messages.clear();
        }
        self.inner.signal.abort();
    }
}

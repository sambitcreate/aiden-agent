//! What the service sends through (`PostHogTransport` in `analytics-client.ts`, the logging
//! transport of `analytics-service.ts:127-160`).
//!
//! The default feature set has exactly two transports, neither of which touches the network:
//! [`NoopTransport`] and [`LogTransport`] (`AIDEN_ANALYTICS_DEBUG=1` in a development build).
//! `PostHogTransport` exists only with the `distribution` cargo feature, and its host is a fixed
//! constant (AGENTS.md "Network and privacy").

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_json::Value;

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
        let line = format!("[analytics debug] {} {}", message.event, aiden_json::to_string(&Value::Object(checked)));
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

/// The analytics host: product analytics go only here (AGENTS.md "Network and privacy").
pub const POSTHOG_HOST: &str = "https://us.i.posthog.com";

#[cfg(feature = "distribution")]
pub use posthog::PostHogTransport;

#[cfg(feature = "distribution")]
mod posthog {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use aiden_json::{Object, Value};

    use std::sync::Mutex;

    use super::{POSTHOG_HOST, ServiceTransport};
    use crate::core::{AnalyticsMessage, validate_outgoing_event};

    /// A queue of validated messages shared by the network transport.
    #[derive(Debug, Default)]
    struct Queue {
        messages: Mutex<Vec<AnalyticsMessage>>,
    }

    impl Queue {
        fn push(&self, message: AnalyticsMessage) {
            if let Ok(mut q) = self.messages.lock() {
                q.push(message);
            }
        }
        fn take(&self) -> Vec<AnalyticsMessage> {
            self.messages.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
        }
    }

    /// Batches validated messages to the fixed PostHog US host. Created only by a distribution
    /// build that carries a project key, and only once sending is allowed.
    pub struct PostHogTransport {
        api_key: &'static str,
        agent: ureq::Agent,
        queue: Queue,
        stopped: AtomicBool,
        on_error: Box<dyn Fn(&str) + Send + Sync>,
    }

    impl std::fmt::Debug for PostHogTransport {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("PostHogTransport").finish_non_exhaustive()
        }
    }

    impl PostHogTransport {
        /// A transport for the compiled-in project key. `on_error` receives an error kind only.
        pub fn new(api_key: &'static str, on_error: Box<dyn Fn(&str) + Send + Sync>) -> Self {
            let config = aiden_net_trust::agent_config().timeout_global(Some(Duration::from_secs(10))).build();
            Self {
                api_key,
                agent: ureq::Agent::new_with_config(config),
                queue: Queue::default(),
                stopped: AtomicBool::new(false),
                on_error,
            }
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

        fn send(&self, messages: &[AnalyticsMessage]) -> bool {
            let batch: Vec<Value> = messages.iter().filter_map(Self::payload).collect();
            if batch.is_empty() {
                return true;
            }
            let mut body = Object::new();
            body.insert("api_key", self.api_key.into());
            body.insert("batch", Value::Array(batch));
            let text = aiden_json::to_string(&Value::Object(body));
            match self
                .agent
                .post(format!("{POSTHOG_HOST}/batch/"))
                .header("Content-Type", "application/json")
                .send(text.as_str())
            {
                Ok(_) => true,
                Err(error) => {
                    (self.on_error)(if aiden_net_trust::is_certificate_refusal(&error) {
                        "certificate"
                    } else {
                        "request"
                    });
                    false
                }
            }
        }
    }

    impl ServiceTransport for PostHogTransport {
        fn capture(&self, message: AnalyticsMessage) {
            if !self.stopped.load(Ordering::SeqCst) {
                self.queue.push(message);
            }
        }
        fn revoke_queue(&self) {
            self.stopped.store(true, Ordering::SeqCst);
            drop(self.queue.take());
        }
        fn capture_opt_out(&self, message: AnalyticsMessage) {
            self.send(std::slice::from_ref(&message));
            self.stopped.store(true, Ordering::SeqCst);
        }
        fn capture_now(&self, message: AnalyticsMessage) -> bool {
            !self.stopped.load(Ordering::SeqCst) && self.send(std::slice::from_ref(&message))
        }
        fn flush(&self) {
            let queued = self.queue.take();
            if !queued.is_empty() {
                self.send(&queued);
            }
        }
        fn shutdown(&self, _timeout: Duration) {
            self.flush();
            self.stopped.store(true, Ordering::SeqCst);
        }
        fn discard(&self) {
            self.stopped.store(true, Ordering::SeqCst);
            drop(self.queue.take());
        }
    }
}

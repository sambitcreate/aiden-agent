//! The one request push makes: `POST /v1/send` to Aiden's relay (`main/services/push/push-client.ts`).
//!
//! Network policy: a fixed HTTPS origin, no redirects, five seconds, never retried, and never
//! something a run waits for. A request nobody waits for any more is cut off. Without an origin and a sender token, or with `AIDEN_PUSH=0`,
//! nothing is requested.

use std::sync::Arc;
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_remote_host::util::BoxFut;
use url::Url;

use super::contract::RelaySendRequest;

/// `AIDEN_PUSH_RELAY_ORIGIN` (`main/services/push/push-relay-origin.ts`): the relay's HTTPS origin.
/// Empty until the owner deploys `services/push-relay/`, so push is off everywhere.
pub const PUSH_RELAY_ORIGIN: &str = "";
/// `PUSH_SEND_TIMEOUT_MS`.
pub const PUSH_SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// The host's sender token, matching the relay's `RELAY_AUTH_TOKEN`.
pub const PUSH_RELAY_TOKEN_ENV: &str = "AIDEN_PUSH_RELAY_TOKEN";
/// `0` turns every push off.
pub const PUSH_SWITCH_ENV: &str = "AIDEN_PUSH";

/// `PushSendOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// The relay took it.
    Sent,
    /// The device token no longer works.
    Gone,
    /// Not sent, or refused. Nothing retries it.
    Dropped,
}

/// `PushSender`.
pub trait PushSender: Send + Sync {
    /// `send(request)`: never fails; a failure is [`PushOutcome::Dropped`].
    fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome>;
    /// `isConfigured()`: false while every send would be dropped for want of a relay.
    fn is_configured(&self) -> bool {
        true
    }
}

/// `createPushSender(...)`.
pub struct RelaySender {
    /// The endpoint and the `Authorization` value.
    relay: Option<Arc<(String, String)>>,
    enabled: bool,
    config: ureq::config::Config,
}

/// One request's connection. Dropping it closes the socket under a request still in progress, and
/// a request that has not connected yet then sends nothing.
struct Connection(ureq::Agent);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.clone().shutdown();
    }
}

/// `createPushSender`'s origin check: HTTPS (or loopback HTTP, for tests) and nothing but an
/// origin.
fn relay_endpoint(origin: &str) -> Result<Option<String>, &'static str> {
    if origin.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(origin).map_err(|_| "Push relay origin must be a valid URL.")?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("Push relay origin must use https (or loopback http in tests).");
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err("Push relay origin must not include a path, query, or hash.");
    }
    Ok(Some(format!("{}/v1/send", url.origin().ascii_serialization())))
}

impl RelaySender {
    /// The app's sender: the built-in origin, and the token and switch from `env`.
    pub fn from_env(env: &EnvSnapshot) -> Self {
        // The built-in origin is checked by a test.
        Self::new(PUSH_RELAY_ORIGIN, env, PUSH_SEND_TIMEOUT).unwrap_or_else(|_| Self {
            relay: None,
            enabled: false,
            config: config("", PUSH_SEND_TIMEOUT),
        })
    }

    /// A sender to `origin`.
    pub fn new(origin: &str, env: &EnvSnapshot, timeout: Duration) -> Result<Self, &'static str> {
        let token = env.get(PUSH_RELAY_TOKEN_ENV).unwrap_or_default().trim();
        let relay = relay_endpoint(origin)?
            .filter(|_| !token.is_empty())
            .map(|endpoint| Arc::new((endpoint, format!("Bearer {token}"))));
        Ok(Self { relay, enabled: env.get(PUSH_SWITCH_ENV) != Some("0"), config: config(origin, timeout) })
    }
}

/// Redirects off and statuses read by hand. An empty or plain origin reads no certificate store.
fn config(origin: &str, timeout: Duration) -> ureq::config::Config {
    let base = if origin.is_empty() { "http://" } else { origin };
    aiden_net_trust::agent_config_for(base)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
}

impl PushSender for RelaySender {
    fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome> {
        let relay = self.relay.clone().filter(|_| self.enabled);
        let config = self.config.clone();
        Box::pin(async move {
            let Some(relay) = relay else { return PushOutcome::Dropped };
            // A thread that has started cannot be cancelled, so the socket under it is closed.
            let connection = Connection(ureq::Agent::new_with_config(config));
            let agent = connection.0.clone();
            let body = aiden_json::to_string(&request.to_value());
            let sent = tokio::task::spawn_blocking(move || {
                let (endpoint, authorization) = relay.as_ref();
                let post = agent.post(endpoint).header("content-type", "application/json");
                post.header("authorization", authorization).send(body.as_bytes())
            });
            match sent.await {
                Ok(Ok(response)) if response.status().is_success() => PushOutcome::Sent,
                Ok(Ok(response)) if response.status().as_u16() == 410 => PushOutcome::Gone,
                _ => PushOutcome::Dropped,
            }
        })
    }

    fn is_configured(&self) -> bool {
        self.relay.is_some()
    }
}

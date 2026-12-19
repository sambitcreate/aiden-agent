//! `main/services/codex-transport.ts`: the transport for a Codex request sent from this process.
//!
//! A persistent WebSocket keeps a conversation on one backend connection, and so on its prompt
//! cache. The request goes over HTTP when the caller asks for SSE, when this build has no
//! WebSocket, or when a proxy is configured for the Codex host: the socket would go around it.

use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use url::Url;

use crate::runtime::OPENAI_CODEX_BASE_URL;

/// Pi's `Transport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexTransport {
    /// Let Pi choose.
    Auto,
    /// HTTP server-sent events.
    Sse,
    /// A WebSocket that sends the whole request.
    Websocket,
    /// A WebSocket that sends only what changed.
    WebsocketCached,
}

/// Every variable [`in_process_codex_transport`] reads: capture these for its environment.
pub const CODEX_PROXY_ENV: [&str; 6] = ["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY"];

/// Where the request is sent from.
#[derive(Debug, Clone, Copy)]
pub struct CodexTransportHost<'a> {
    /// This build can open a WebSocket.
    pub web_socket_available: bool,
    /// The request's base URL; Codex's own when `None`.
    pub base_url: Option<&'a str>,
    /// The provider's environment, which wins over the app's.
    pub env: Option<&'a Object>,
    /// The environment the app captured at launch.
    pub app_env: &'a EnvSnapshot,
}

/// `inProcessCodexTransport`.
pub fn in_process_codex_transport(requested: Option<CodexTransport>, host: CodexTransportHost<'_>) -> CodexTransport {
    if requested == Some(CodexTransport::Sse) || !host.web_socket_available || proxy_configured(host) {
        CodexTransport::Sse
    } else {
        CodexTransport::Websocket
    }
}

fn variable(host: CodexTransportHost<'_>, name: &str) -> Option<String> {
    let (lower, upper) = (name.to_ascii_lowercase(), name.to_ascii_uppercase());
    let provider = |name: &str| host.env.and_then(|env| env.get(name)).and_then(Value::as_str);
    [provider(&lower), provider(&upper), host.app_env.get(&lower), host.app_env.get(&upper)]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Whether HTTP requests to the Codex host would go through a proxy (`NO_PROXY` honored). A proxy
/// in a form the HTTP client can't use still means the network is proxied.
fn proxy_configured(host: CodexTransportHost<'_>) -> bool {
    let Ok(url) = Url::parse(host.base_url.unwrap_or(OPENAI_CODEX_BASE_URL)) else { return false };
    let Some(target) = url.host_str() else { return false };
    let proxied = variable(host, &format!("{}_proxy", url.scheme())).or_else(|| variable(host, "all_proxy"));
    proxied.is_some()
        && !variable(host, "no_proxy")
            .is_some_and(|rules| bypasses_proxy(target, url.port_or_known_default().unwrap_or(0), &rules))
}

/// `NO_PROXY`'s entries: `*`, a domain (its subdomains too) and an optional port.
fn bypasses_proxy(host: &str, port: u16, rules: &str) -> bool {
    let bare = |host: &str| host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let host = bare(host);
    if rules == "*" {
        return true;
    }
    rules.split([',', ' ', '\t', '\r', '\n']).filter(|rule| !rule.is_empty()).any(|rule| {
        let rule = rule.to_ascii_lowercase();
        let (name, rule_port) = match rule.rsplit_once(':') {
            // More than one colon outside brackets is a bare IPv6 address.
            Some((name, port)) if !name.contains(':') || name.ends_with(']') => match port.parse::<u16>() {
                Ok(port) => (name, port),
                Err(_) => (rule.as_str(), 0),
            },
            _ => (rule.as_str(), 0),
        };
        if rule_port != 0 && rule_port != port {
            return false;
        }
        let name = bare(name);
        let domain = name.strip_prefix("*.").or_else(|| name.strip_prefix(['.', '*'])).unwrap_or(&name);
        !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
    })
}

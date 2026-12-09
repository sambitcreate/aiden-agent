//! `aiden-remote-tailscale-route.ts`: the pure Serve-route model. It classifies
//! `tailscale serve status --json` output against Aiden's exact public path, plans the one
//! `serve --https=443 --set-path=/api/aiden/v1 …` mutation (or its `off`), and validates the
//! loopback target. It never resets unrelated handlers and never touches Funnel.

use std::collections::BTreeMap;

/// `AIDEN_REMOTE_BASE_PATH`: the one public Serve prefix and canonical API base.
pub const AIDEN_REMOTE_BASE_PATH: &str = "/api/aiden/v1";

/// `AidenTailscaleHandler`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleHandler {
    /// `Proxy`.
    pub proxy: Option<String>,
}

/// One `Web` listener.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleWebListener {
    /// `Handlers` keyed by path.
    pub handlers: BTreeMap<String, TailscaleHandler>,
    /// Where `serve status --json` records Funnel on the listener.
    pub funnel: Option<bool>,
}

/// One `TCP` entry (`{ HTTPS?: boolean }`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleTcpListener {
    /// `HTTPS`.
    pub https: Option<bool>,
}

/// `AidenTailscaleStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleStatus {
    /// `TCP`.
    pub tcp: BTreeMap<String, TailscaleTcpListener>,
    /// `Web`.
    pub web: BTreeMap<String, TailscaleWebListener>,
    /// `AllowFunnel`.
    pub allow_funnel: BTreeMap<String, bool>,
}

/// `AidenTailscaleOwnership` (the stored `tailscaleOwnership` record).
pub use aiden_remote_host::state::TailscaleOwnership;

/// An ownership record for `target`.
pub fn aiden_ownership(target: impl Into<String>) -> TailscaleOwnership {
    TailscaleOwnership { path: AIDEN_REMOTE_BASE_PATH.to_owned(), target: target.into() }
}

/// `AidenTailscaleRouteClassification`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteClassification {
    /// Nothing is mounted at Aiden's path.
    Available,
    /// Aiden's exact route, recorded in ownership.
    Owned {
        /// The mounted target.
        target: String,
    },
    /// Another Aiden instance (or a pre-ownership Aiden) is mounted.
    OtherAiden {
        /// The mounted target.
        target: String,
    },
    /// A handler Aiden must not touch is mounted.
    UnrelatedConflict,
    /// Funnel exposes the HTTPS 443 listener; Aiden refuses to run behind it.
    FunnelConflict,
}

/// `aidenTailscaleCanonicalRouteSnapshot` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalRouteSnapshot {
    /// Aiden's handler target, when one is mounted.
    pub target: Option<String>,
    /// Funnel on the HTTPS 443 listener.
    pub funnel: bool,
    /// The status with Aiden's own handler (and empty scaffolding) removed.
    pub preserved_status: TailscaleStatus,
}

/// What [`plan_connect`] asks the CLI to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutePlanAction {
    /// Run the mutation.
    Set,
    /// Run the disconnect mutation (`serve … off`).
    Clear,
    /// Already in the wanted state.
    Noop,
}

/// `planAidenTailscaleConnect` / `planAidenTailscaleDisconnect` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlan {
    /// Whether to mutate.
    pub action: RoutePlanAction,
    /// The exact CLI arguments when a mutation runs.
    pub args: Option<Vec<String>>,
    /// The ownership record a successful connect records.
    pub ownership: Option<TailscaleOwnership>,
}

/// A parsed `<host>:<port>` Serve authority.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedAuthority {
    port: u32,
    canonical_port: bool,
}

/// `funnelOn443`: `AllowFunnel` records `host:443` (or `[v6]:443`) when Funnel is on.
fn funnel_on_443(status: &TailscaleStatus) -> bool {
    status
        .allow_funnel
        .iter()
        .any(|(authority, allowed)| *allowed && parse_tailscale_authority(authority).is_some_and(|p| p.port == 443))
}

/// `aidenTailscaleFunnelOn443`: Funnel by either shape `serve status --json` reports it.
pub fn aiden_tailscale_funnel_on_443(status: &TailscaleStatus) -> bool {
    funnel_on_443(status)
        || status.web.iter().any(|(authority, listener)| {
            listener.funnel == Some(true) && parse_tailscale_authority(authority).is_some_and(|p| p.port == 443)
        })
}

/// Characters Tailscale never emits in a Serve authority.
fn has_unsafe_authority_character(value: &str) -> bool {
    value.chars().any(|character| {
        let code_point = character as u32;
        code_point <= 0x20 || code_point == 0x7f || "[]/?#@\\%".contains(character)
    })
}

/// Tailscale serializes Web keys from `net.JoinHostPort` as an SNI host and a decimal port.
/// URL parsing would accept aliases Tailscale never reports, so parse the wire form exactly.
fn parse_tailscale_authority(authority: &str) -> Option<ParsedAuthority> {
    let (host, raw_port) = if let Some(rest) = authority.strip_prefix('[') {
        let closing_bracket = rest.find(']')?;
        // `closingBracket <= 1` in TS: a bare `[]` is not an IPv6 host.
        if closing_bracket == 0 {
            return None;
        }
        let after = &rest[closing_bracket + 1..];
        if !after.starts_with(':') || rest[1..].contains('[') || rest[closing_bracket + 1..].contains(']') {
            return None;
        }
        let host = &rest[..closing_bracket];
        let raw_port = &after[1..];
        (host, raw_port)
    } else {
        let colon = authority.rfind(':')?;
        if colon == 0 || authority.find(':') != Some(colon) {
            return None;
        }
        (&authority[..colon], &authority[colon + 1..])
    };
    if host.is_empty() || has_unsafe_authority_character(host) {
        return None;
    }
    if authority.starts_with('[') {
        // `isIP(host) !== 6`: a bracketed host must parse as a literal IPv6 address.
        match host.parse::<std::net::Ipv6Addr>() {
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    if raw_port.is_empty() || raw_port.len() > 5 || !raw_port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u32 = raw_port.parse().ok()?;
    if !(1..=65_535).contains(&port) {
        return None;
    }
    Some(ParsedAuthority { port, canonical_port: raw_port == port.to_string() })
}

/// `httpsEndpoint`: the one canonical HTTPS 443 listener, or a conflict.
fn https_endpoint(status: &TailscaleStatus) -> Result<(BTreeMap<String, TailscaleHandler>, bool), ()> {
    let mut entries = Vec::new();
    for (authority, listener) in &status.web {
        let Some(parsed) = parse_tailscale_authority(authority) else {
            return Err(());
        };
        if !parsed.canonical_port {
            return Err(());
        }
        if parsed.port == 443 {
            entries.push(listener);
        }
    }
    if entries.len() > 1 {
        return Err(());
    }
    Ok(match entries.first() {
        Some(listener) => (listener.handlers.clone(), listener.funnel == Some(true) || funnel_on_443(status)),
        None => (BTreeMap::new(), funnel_on_443(status)),
    })
}

/// `aidenTailscaleCanonicalRouteSnapshot`.
pub fn aiden_tailscale_canonical_route_snapshot(status: &TailscaleStatus) -> Result<CanonicalRouteSnapshot, String> {
    let (handlers, funnel) = https_endpoint(status).map_err(|()| "tailscale_route_conflict".to_owned())?;
    let mut preserved_status = status.clone();
    let mut empty_web = Vec::new();
    for (authority, listener) in &mut preserved_status.web {
        let Some(parsed) = parse_tailscale_authority(authority) else {
            continue;
        };
        if !parsed.canonical_port || parsed.port != 443 {
            continue;
        }
        listener.handlers.remove(AIDEN_REMOTE_BASE_PATH);
        if !listener.handlers.is_empty() {
            continue;
        }
        if listener.funnel.is_none() {
            empty_web.push(authority.clone());
        }
    }
    for authority in empty_web {
        preserved_status.web.remove(&authority);
    }
    Ok(CanonicalRouteSnapshot {
        target: handlers.get(AIDEN_REMOTE_BASE_PATH).and_then(|handler| handler.proxy.clone()),
        funnel,
        preserved_status,
    })
}

/// `assertHttpsCapability`.
fn assert_https_capability(status: &TailscaleStatus, node_https_available: bool) -> Result<(), String> {
    let configured_listener = status.tcp.get("443");
    if configured_listener.is_some_and(|listener| listener.https != Some(true)) {
        return Err("tailscale_https_unavailable".to_owned());
    }
    if configured_listener.and_then(|listener| listener.https) != Some(true) && !node_https_available {
        return Err("tailscale_https_unavailable".to_owned());
    }
    Ok(())
}

/// A parsed loopback target: `(origin, port)`.
fn parse_loopback_target(target: &str, allow_legacy_origin: bool) -> Option<(String, u32)> {
    let rest = target.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    let canonical = path == AIDEN_REMOTE_BASE_PATH;
    let legacy = allow_legacy_origin && (path.is_empty() || path == "/");
    if !canonical && !legacy {
        return None;
    }
    let (host, raw_port) = authority.rsplit_once(':')?;
    if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return None;
    }
    if raw_port.is_empty() || raw_port.len() > 5 || !raw_port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if raw_port.starts_with('0') {
        return None;
    }
    let port: u32 = raw_port.parse().ok()?;
    if !(1..=65_535).contains(&port) {
        return None;
    }
    Some((host.to_owned(), port))
}

/// `assertServerOwnedLoopbackTarget`: only Aiden's own loopback proxy target.
fn assert_server_owned_loopback_target(target: &str, allow_legacy_origin: bool) -> Result<(), String> {
    parse_loopback_target(target, allow_legacy_origin).map(|_| ()).ok_or_else(|| "tailscale_target_invalid".to_owned())
}

/// `isAidenLoopbackTarget`.
fn is_aiden_loopback_target(target: &str, allow_legacy_origin: bool) -> bool {
    assert_server_owned_loopback_target(target, allow_legacy_origin).is_ok()
}

/// `aidenTailscaleHealthEndpoint`: the loopback `/health` URL for a probe.
pub fn aiden_tailscale_health_endpoint(target: &str) -> Result<String, String> {
    assert_server_owned_loopback_target(target, true)?;
    if parse_loopback_target(target, false).is_some() {
        return Ok(format!("{target}/health"));
    }
    // A pre-acceptance origin-only target is probed at the canonical API path Serve strips to.
    Ok(format!("{}{AIDEN_REMOTE_BASE_PATH}/health", target.trim_end_matches('/')))
}

/// `classifyAidenTailscaleRoute`.
pub fn classify_aiden_tailscale_route(
    status: &TailscaleStatus,
    target: &str,
    ownership: Option<&TailscaleOwnership>,
) -> Result<RouteClassification, String> {
    assert_server_owned_loopback_target(target, false)?;
    let canonical_listeners: Vec<&TailscaleWebListener> = status
        .web
        .iter()
        .filter(|(authority, _)| {
            parse_tailscale_authority(authority).is_some_and(|p| p.canonical_port && p.port == 443)
        })
        .map(|(_, listener)| listener)
        .collect();
    let Ok((handlers, funnel)) = https_endpoint(status) else {
        if canonical_listeners.iter().any(|listener| listener.funnel == Some(true)) || funnel_on_443(status) {
            return Ok(RouteClassification::FunnelConflict);
        }
        return Ok(RouteClassification::UnrelatedConflict);
    };
    let handler = handlers.get(AIDEN_REMOTE_BASE_PATH);
    if funnel {
        return Ok(RouteClassification::FunnelConflict);
    }
    if handler.is_some() && status.tcp.get("443").and_then(|listener| listener.https) != Some(true) {
        return Ok(RouteClassification::UnrelatedConflict);
    }
    if let Some(proxy) = handler.and_then(|handler| handler.proxy.as_deref())
        && Some(proxy) == Some(target)
        && ownership.is_some_and(|ownership| ownership.path == AIDEN_REMOTE_BASE_PATH && ownership.target == target)
    {
        return Ok(RouteClassification::Owned { target: target.to_owned() });
    }
    let Some(handler) = handler else {
        return Ok(RouteClassification::Available);
    };
    if let Some(proxy) = handler.proxy.as_deref()
        && is_aiden_loopback_target(proxy, true)
    {
        return Ok(RouteClassification::OtherAiden { target: proxy.to_owned() });
    }
    Ok(RouteClassification::UnrelatedConflict)
}

/// `aidenTailscaleCanonicalLoopbackTargets`.
pub fn aiden_tailscale_canonical_loopback_targets(status: &TailscaleStatus) -> Vec<(String, u32)> {
    let mut targets: Vec<(String, u32)> = Vec::new();
    for listener in status.web.values() {
        let Some(target) = listener.handlers.get(AIDEN_REMOTE_BASE_PATH).and_then(|handler| handler.proxy.as_deref())
        else {
            continue;
        };
        let Some((_, port)) = parse_loopback_target(target, true) else {
            continue;
        };
        if !targets.iter().any(|(value, _)| value == target) {
            targets.push((target.to_owned(), port));
        }
    }
    targets
}

/// `aidenTailscaleCanonicalLoopbackPort`.
pub fn aiden_tailscale_canonical_loopback_port(status: &TailscaleStatus) -> Option<u32> {
    aiden_tailscale_canonical_loopback_targets(status).first().map(|(_, port)| *port)
}

/// `planAidenTailscaleConnect`.
pub fn plan_aiden_tailscale_connect(
    status: &TailscaleStatus,
    target: &str,
    ownership: Option<&TailscaleOwnership>,
    node_https_available: bool,
) -> Result<RoutePlan, String> {
    assert_https_capability(status, node_https_available)?;
    assert_server_owned_loopback_target(target, false)?;
    let classification = classify_aiden_tailscale_route(status, target, ownership)?;
    let next_ownership = aiden_ownership(target);
    match classification {
        RouteClassification::Available => Ok(RoutePlan {
            action: RoutePlanAction::Set,
            args: Some(vec![
                "serve".to_owned(),
                "--https=443".to_owned(),
                format!("--set-path={AIDEN_REMOTE_BASE_PATH}"),
                target.to_owned(),
            ]),
            ownership: Some(next_ownership),
        }),
        RouteClassification::Owned { .. } => {
            Ok(RoutePlan { action: RoutePlanAction::Noop, args: None, ownership: Some(next_ownership) })
        }
        RouteClassification::FunnelConflict => Err("tailscale_funnel_conflict".to_owned()),
        RouteClassification::OtherAiden { .. } | RouteClassification::UnrelatedConflict => {
            Err("tailscale_route_conflict".to_owned())
        }
    }
}

/// `planAidenTailscaleDisconnect`. Origin-only targets persisted by pre-acceptance builds may be
/// recognized for exact owned cleanup, never for a new connection.
pub fn plan_aiden_tailscale_disconnect(
    status: &TailscaleStatus,
    target: &str,
    ownership: Option<&TailscaleOwnership>,
) -> Result<RoutePlan, String> {
    assert_server_owned_loopback_target(target, true)?;
    let (handlers, funnel) = https_endpoint(status).map_err(|()| "tailscale_route_conflict".to_owned())?;
    if funnel {
        return Err("tailscale_funnel_conflict".to_owned());
    }
    let Some(handler) = handlers.get(AIDEN_REMOTE_BASE_PATH) else {
        return Ok(RoutePlan { action: RoutePlanAction::Noop, args: None, ownership: None });
    };
    if handler.proxy.as_deref() != Some(target)
        || !ownership.is_some_and(|ownership| ownership.path == AIDEN_REMOTE_BASE_PATH && ownership.target == target)
    {
        return Err("tailscale_route_conflict".to_owned());
    }
    Ok(RoutePlan {
        action: RoutePlanAction::Clear,
        args: Some(vec![
            "serve".to_owned(),
            "--https=443".to_owned(),
            format!("--set-path={AIDEN_REMOTE_BASE_PATH}"),
            "off".to_owned(),
        ]),
        ownership: None,
    })
}

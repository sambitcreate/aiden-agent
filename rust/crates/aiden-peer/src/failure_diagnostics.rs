//! What a connection supervisor says about a failure, for diagnostics.
//!
//! Every field is a closed vocabulary or a number: no host name, id, address or key ever leaves
//! the supervisor this way.

use std::sync::Arc;

use crate::registry::PeerRegistryError;
use crate::routes::PeerRouteKind;
use crate::transport::{PeerIdentityErrorSource, PeerTransportError, PeerTransportErrorCode};
use crate::types::{PeerBlockedReason, PeerConnectionFailure, PeerHostView};

/// What the supervisor was doing (`PeerHostFailurePhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerHostFailurePhase {
    Connect,
    Feed,
    Probe,
    Request,
    Stream,
}

impl PeerHostFailurePhase {
    /// The diagnostic spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "peer-connect",
            Self::Feed => "peer-feed",
            Self::Probe => "peer-probe",
            Self::Request => "peer-request",
            Self::Stream => "peer-stream",
        }
    }
}

/// How the host is reached (`PeerHostRouteSummary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerHostRouteSummary {
    Lan,
    Tailscale,
    Mixed,
    Unknown,
}

impl PeerHostRouteSummary {
    /// The diagnostic spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
            Self::Mixed => "mixed",
            Self::Unknown => "unknown",
        }
    }

    fn of(view: &PeerHostView) -> Self {
        let named = |kind| if kind == PeerRouteKind::Lan { Self::Lan } else { Self::Tailscale };
        if let Some(kind) = view.active_route_kind {
            return named(kind);
        }
        let mut kinds = view.routes.iter().flatten().map(|route| route.kind);
        match kinds.next() {
            None => Self::Unknown,
            Some(first) if kinds.all(|kind| kind == first) => named(first),
            Some(_) => Self::Mixed,
        }
    }
}

/// Why the connection failed: for good, or until the next retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerHostFailure {
    /// The supervisor stopped retrying.
    Blocked(PeerBlockedReason),
    /// The supervisor backs off and retries.
    Retrying(PeerConnectionFailure),
}

impl PeerHostFailure {
    /// The diagnostic spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocked(PeerBlockedReason::Auth) => "auth",
            Self::Blocked(PeerBlockedReason::IdentityChanged) => "identity_changed",
            Self::Blocked(PeerBlockedReason::Protocol) => "protocol",
            Self::Retrying(PeerConnectionFailure::Timeout) => "timeout",
            Self::Retrying(PeerConnectionFailure::Dns) => "dns",
            Self::Retrying(PeerConnectionFailure::Refused) => "refused",
            Self::Retrying(PeerConnectionFailure::Network) => "network",
            Self::Retrying(PeerConnectionFailure::Tls) => "tls",
            Self::Retrying(PeerConnectionFailure::Unreachable) => "unreachable",
            Self::Retrying(PeerConnectionFailure::InvalidResponse) => "invalid_response",
        }
    }

    /// Whether the supervisor stopped retrying.
    pub fn is_blocked(self) -> bool {
        matches!(self, Self::Blocked(_))
    }
}

/// One connection failure (`PeerHostFailureDiagnostic`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerHostFailureDiagnostic {
    pub phase: PeerHostFailurePhase,
    pub failure: PeerHostFailure,
    pub attempt: u32,
    pub route: PeerHostRouteSummary,
    pub error_type: &'static str,
    pub http_status: Option<u16>,
}

/// Hears each distinct failure of a host once until it recovers (`onConnectionFailure`).
pub type PeerHostFailureFn = Arc<dyn Fn(&PeerHostFailureDiagnostic) + Send + Sync>;

/// The last failure reported for one host (`lastReportedFailureKey`).
pub(crate) type ReportedFailure = Option<(PeerHostFailurePhase, PeerHostFailure, Option<u16>)>;

/// The diagnostic for `error`, unless `reported` already names the same failure.
pub(crate) fn next_failure_report(
    reported: &mut ReportedFailure,
    phase: PeerHostFailurePhase,
    failure: PeerHostFailure,
    attempt: u32,
    view: &PeerHostView,
    error: &PeerRegistryError,
) -> Option<PeerHostFailureDiagnostic> {
    let (error_type, http_status) = match error {
        PeerRegistryError::Transport(error) => ("PeerTransportError", error.status),
        PeerRegistryError::Pairing(_) | PeerRegistryError::Message(_) => ("Error", None),
    };
    let key = Some((phase, failure, http_status));
    if *reported == key {
        return None;
    }
    *reported = key;
    let route = PeerHostRouteSummary::of(view);
    Some(PeerHostFailureDiagnostic { phase, failure, attempt, route, error_type, http_status })
}

fn is_lan_only_view(view: Option<&PeerHostView>) -> bool {
    let Some(view) = view else { return false };
    if let Some(kind) = view.active_route_kind {
        return kind == PeerRouteKind::Lan;
    }
    view.routes.as_ref().is_some_and(|rs| !rs.is_empty() && rs.iter().all(|r| r.kind == PeerRouteKind::Lan))
}

fn is_retryable_identity_failure(err: &PeerTransportError, view: Option<&PeerHostView>) -> bool {
    if err.code != PeerTransportErrorCode::IdentityChanged || err.identity_source != Some(PeerIdentityErrorSource::Tls)
    {
        return false;
    }
    if let Some(retryable) = err.retryable_identity {
        return retryable;
    }
    is_lan_only_view(view)
}

/// Why `err` stops the supervisor for good, or `None` when a retry may help.
pub(crate) fn blocked_reason(err: &PeerRegistryError, view: Option<&PeerHostView>) -> Option<PeerBlockedReason> {
    let PeerRegistryError::Transport(te) = err else {
        return None;
    };
    match te.code {
        PeerTransportErrorCode::AuthenticationRequired => Some(PeerBlockedReason::Auth),
        PeerTransportErrorCode::IdentityChanged => {
            if is_retryable_identity_failure(te, view) {
                None
            } else {
                Some(PeerBlockedReason::IdentityChanged)
            }
        }
        PeerTransportErrorCode::UnsupportedProtocol => Some(PeerBlockedReason::Protocol),
        _ => None,
    }
}

/// The category a retried failure shows (`PeerHostStatus.failure`).
pub(crate) fn connection_failure(error: &PeerRegistryError) -> PeerConnectionFailure {
    match error {
        PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::InvalidResponse => {
            PeerConnectionFailure::InvalidResponse
        }
        PeerRegistryError::Transport(te) => te.failure.unwrap_or_else(|| {
            if te.code == PeerTransportErrorCode::IdentityChanged
                && te.identity_source == Some(PeerIdentityErrorSource::Tls)
            {
                PeerConnectionFailure::Tls
            } else {
                PeerConnectionFailure::Unreachable
            }
        }),
        _ => PeerConnectionFailure::Unreachable,
    }
}

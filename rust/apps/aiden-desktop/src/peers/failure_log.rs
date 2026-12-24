//! Journals why a paired computer's connection failed (`peer-host-manager-main.ts`'s
//! `onConnectionFailure`). No host name, id, address or key leaves the supervisor.

use std::sync::Arc;

use aiden_analytics::diagnostic_contract::{Area, Code, EventInput, Level, Outcome};
use aiden_analytics::diagnostic_journal::Journal;
use aiden_json::{Object, Value};
use aiden_peer::types::PeerConnectionFailure;
use aiden_peer::{PeerBlockedReason, PeerHostFailure, PeerHostFailureDiagnostic, PeerHostFailureFn};

/// `peerFailureDiagnosticCode`.
fn code(failure: PeerHostFailure) -> Code {
    match failure {
        PeerHostFailure::Blocked(PeerBlockedReason::Auth) => "authentication-failed",
        PeerHostFailure::Blocked(PeerBlockedReason::IdentityChanged | PeerBlockedReason::Protocol)
        | PeerHostFailure::Retrying(PeerConnectionFailure::InvalidResponse) => "contract-rejected",
        PeerHostFailure::Retrying(PeerConnectionFailure::Timeout) => "timed-out",
        PeerHostFailure::Retrying(_) => "network-failed",
    }
}

fn event(info: &PeerHostFailureDiagnostic) -> EventInput {
    let mut fields: Object = [
        ("failurePhase", Value::from(info.phase.as_str())),
        ("peerFailure", Value::from(info.failure.as_str())),
        ("peerRoute", Value::from(info.route.as_str())),
        ("attempt", Value::from(i64::from(info.attempt))),
        ("errorType", Value::from(info.error_type)),
    ]
    .into_iter()
    .collect();
    if let Some(status) = info.http_status {
        fields.insert("httpStatus", Value::from(i64::from(status)));
    }
    let outcome = if info.failure.is_blocked() { Outcome::Rejected } else { Outcome::Degraded };
    EventInput::new(Level::Warn, Area::Remote, "peer-host-connection-failed")
        .outcome(outcome)
        .code(code(info.failure))
        .fields(fields)
}

/// The supervisor's failure hook, writing to `journal`.
pub(super) fn failure_log(journal: Arc<Journal>) -> PeerHostFailureFn {
    Arc::new(move |info| {
        journal.write_event(event(info));
    })
}

#[cfg(test)]
mod tests {
    use aiden_analytics::diagnostic_contract::ms_from_iso;
    use aiden_analytics::diagnostic_journal::{JournalOptions, JournalProfile};
    use aiden_core::FakeClock;
    use aiden_peer::{PeerHostFailurePhase, PeerHostRouteSummary};

    use super::*;

    #[test]
    fn a_failed_connection_reaches_the_journal_with_its_class_and_without_a_host() {
        let root = aiden_testkit::TempRoot::new();
        let path = root.path().join("logs/aiden.log");
        let clock = Arc::new(FakeClock::new(ms_from_iso("2026-08-27T12:00:00.000Z").unwrap()));
        let journal = Arc::new(Journal::open(JournalOptions::new(path.clone(), JournalProfile::Production, clock)));
        let log = failure_log(Arc::clone(&journal));
        let failed = |failure, http_status| PeerHostFailureDiagnostic {
            phase: PeerHostFailurePhase::Connect,
            failure,
            attempt: 1,
            route: PeerHostRouteSummary::Tailscale,
            error_type: "PeerTransportError",
            http_status,
        };
        log(&failed(PeerHostFailure::Retrying(PeerConnectionFailure::InvalidResponse), Some(502)));
        log(&failed(PeerHostFailure::Blocked(PeerBlockedReason::Auth), None));

        assert!(journal.flush(None));
        let text = std::fs::read_to_string(&path).unwrap();
        let events: Vec<Value> = text
            .lines()
            .filter(|line| line.contains("peer-host-connection-failed"))
            .map(|line| aiden_json::parse(line).unwrap())
            .collect();
        assert_eq!(events.len(), 2, "{text}");
        let field = |index: usize, name: &str| events[index].get("fields").and_then(|f| f.get(name)).cloned();
        assert_eq!(events[0].get("code"), Some(&Value::from("contract-rejected")));
        assert_eq!(events[0].get("outcome"), Some(&Value::from("degraded")));
        assert_eq!(field(0, "failurePhase"), Some(Value::from("peer-connect")));
        assert_eq!(field(0, "peerFailure"), Some(Value::from("invalid_response")));
        assert_eq!(field(0, "peerRoute"), Some(Value::from("tailscale")));
        assert_eq!(field(0, "attempt"), Some(Value::from(1)));
        assert_eq!(field(0, "errorType"), Some(Value::from("PeerTransportError")));
        assert_eq!(field(0, "httpStatus"), Some(Value::from(502)));
        assert_eq!(events[1].get("code"), Some(&Value::from("authentication-failed")));
        assert_eq!(events[1].get("outcome"), Some(&Value::from("rejected")));
        assert_eq!(field(1, "httpStatus"), None);
    }
}

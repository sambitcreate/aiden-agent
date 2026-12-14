//! port-of: main/services/approval-gate/decision-table.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_approvals::coordinator::ApprovalOutcome;
use aiden_computer_use::access_gate::{
    AccessGateStatus, AccessPromptOutcome, ComputerUseAccessGate, ComputerUseAccessGateDependencies,
};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

const EXPECTED_COMPUTER_USE: [(&str, &str); 12] = [
    ("not granted | ready | answer allow", "allow, then allow; cards 1"),
    ("not granted | ready | answer deny", "refuse, then refuse; cards 1"),
    ("not granted | needs permissions | answer allow", "refuse, then refuse; cards 1"),
    ("not granted | needs permissions | answer deny", "refuse, then refuse; cards 1"),
    ("not granted | unavailable | answer allow", "refuse, then refuse; cards 0"),
    ("not granted | unavailable | answer deny", "refuse, then refuse; cards 0"),
    ("granted | ready | answer allow", "allow, then allow; cards 0"),
    ("granted | ready | answer deny", "allow, then allow; cards 0"),
    ("granted | needs permissions | answer allow", "refuse, then refuse; cards 0"),
    ("granted | needs permissions | answer deny", "refuse, then refuse; cards 0"),
    ("granted | unavailable | answer allow", "refuse, then refuse; cards 0"),
    ("granted | unavailable | answer deny", "refuse, then refuse; cards 0"),
];

struct TableDeps {
    granted: bool,
    status: &'static str,
    answer: &'static str,
    cards: Arc<AtomicUsize>,
}

#[async_trait]
impl ComputerUseAccessGateDependencies for TableDeps {
    async fn read_grant(&self) -> Result<bool, String> {
        Ok(self.granted)
    }

    async fn status(&self, _force: bool, _cancel: Option<CancellationToken>) -> Result<AccessGateStatus, String> {
        Ok(match self.status {
            "ready" => AccessGateStatus { ready: true, available: true, detail: "Ready.".to_owned() },
            "needs permissions" => {
                AccessGateStatus { ready: false, available: true, detail: "Allow Accessibility.".to_owned() }
            }
            _ => AccessGateStatus { ready: false, available: false, detail: "Not supported.".to_owned() },
        })
    }

    async fn request_access(&self, _tool_call_id: &str, _cancel: Option<CancellationToken>) -> AccessPromptOutcome {
        self.cards.fetch_add(1, Ordering::SeqCst);
        AccessPromptOutcome {
            outcome: if self.answer == "allow" { ApprovalOutcome::Allowed } else { ApprovalOutcome::Denied },
            scope: Some(ToolApprovalScope::Once),
        }
    }

    async fn grant_chat(&self) -> Result<(), String> {
        Ok(())
    }

    async fn grant_always(&self) -> Result<(), String> {
        Ok(())
    }

    async fn set_pending_continue(&self, _pending: bool) -> Result<(), String> {
        Ok(())
    }

    fn cancellation_origin(&self) -> Option<String> {
        None
    }

    fn warn(&self, _message: &str, _error: &str) {}
}

/// ts: Computer Use access in a workspace chat
#[tokio::test]
async fn computer_use_access_in_a_workspace_chat() {
    let _serial = crate::access_gate::serial_gate().await;
    let expected: std::collections::BTreeMap<&str, &str> = EXPECTED_COMPUTER_USE.into_iter().collect();
    let mut seen = std::collections::BTreeSet::new();
    for granted in [false, true] {
        for status in ["ready", "needs permissions", "unavailable"] {
            for answer in ["allow", "deny"] {
                let cards = Arc::new(AtomicUsize::new(0));
                let gate = ComputerUseAccessGate::new(Arc::new(TableDeps {
                    granted,
                    status,
                    answer,
                    cards: Arc::clone(&cards),
                }));
                let first = gate.authorize("call-1", None, None).await;
                let second = gate.authorize("call-2", None, None).await;
                let word = |allowed: bool| if allowed { "allow" } else { "refuse" };
                let actual = format!(
                    "{}, then {}; cards {}",
                    word(first.is_allowed()),
                    word(second.is_allowed()),
                    cards.load(Ordering::SeqCst)
                );
                let key = format!("{} | {status} | answer {answer}", if granted { "granted" } else { "not granted" });
                let Some(want) = expected.get(key.as_str()) else {
                    panic!("no recorded outcome for computerUse: {key}");
                };
                assert_eq!(actual, *want, "computerUse: {key}");
                seen.insert(key);
            }
        }
    }
    // Every recorded row must still be exercised: a dropped scenario is a lost oracle row.
    for key in expected.keys() {
        assert!(seen.contains(*key), "computerUse: {key} was not exercised");
    }
}

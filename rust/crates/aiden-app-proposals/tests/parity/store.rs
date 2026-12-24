//! `proposalStore` in `service-main.ts`: a private, bounded file that is never overwritten blindly.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use aiden_app_proposals::*;
use aiden_core::{RandomIds, SystemClock};
use aiden_json::json;
use pretty_assertions::assert_eq;

fn open(dir: &std::path::Path) -> AppProposalService {
    AppProposalService::new(
        Arc::new(FileProposalStore::open(dir)),
        Arc::new(NoProposalEvents),
        Arc::new(SystemClock::new()),
        Arc::new(RandomIds),
    )
}

#[test]
fn cards_survive_a_restart_in_a_private_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut input = CreateProposal::new(
        "chat-1",
        ProposalKind::SystemSpending,
        "Update Spending Limits",
        "Save limits.",
        json!({ "cap": 10, "note": "é" }),
    );
    input.details = vec![DetailRow::new("Cap", "$10")];
    let view = open(dir.path()).create(input).unwrap().view;
    let path = dir.path().join(APP_PROPOSALS_FILE);
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let reopened = open(dir.path());
    assert_eq!(reopened.get(&view.id).unwrap().unwrap(), view);
    reopened.register(ProposalKind::SystemSpending, Arc::new(|_| Ok(CommitResult::new("Saved."))));
    let settled = reopened.respond(Decision::approve(&view.id, &view.digest), RespondOptions::local(|| true));
    assert_eq!(settled.unwrap().status, ProposalStatus::Approved);
}

#[test]
fn a_damaged_or_newer_file_is_never_replaced() {
    for content in ["{ not json", r#"[{"version":2,"id":"x","chatId":"c","kind":"mcp.save","digest":"d"}]"#] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(APP_PROPOSALS_FILE);
        fs::write(&path, content).unwrap();
        let service = open(dir.path());
        assert!(service.get("x").unwrap().is_none());
        let input = CreateProposal::new("chat-1", ProposalKind::WorkspaceAdd, "Add", "Add.", json!({}));
        assert_eq!(service.create(input).unwrap_err().kind, ProposalErrorKind::Store);
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }
}

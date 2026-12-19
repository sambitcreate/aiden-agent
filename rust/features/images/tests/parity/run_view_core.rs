//! port-of: renderer/images/run-view-core.test.ts

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::ipc_types::GraphIssue;
use aiden_create_images::run_types::{
    AttemptCostStatus, AttemptSnapshot, AttemptState, ImageMediaType, ImageRunConsentRequest, OutputRef, RunScope,
    RunSnapshot, RunState, RunSummary,
};
use aiden_feature_images::core::run_view::{
    accept_snapshot, attempt_detail, attempt_status, consent_title, cost_label, delete_workflow_description,
    format_bytes, issue_notices, outputs_for_node, reference_summary, run_headline, scope_note,
};
use aiden_ui::components::text::BadgeColor;
use pretty_assertions::assert_eq;

use crate::support::{asset, attempt as on_node, snapshot as with_state};

fn attempt(state: AttemptState) -> AttemptSnapshot {
    on_node("g", state)
}

fn snapshot(run_id: &str, version: u64, created_at: i64) -> RunSnapshot {
    let mut snapshot = with_state(run_id, version, RunState::Running);
    snapshot.run.created_at = created_at;
    snapshot
}

fn image(seed: &str) -> OutputRef {
    OutputRef { asset_id: asset(seed), width: 8, height: 8, media_type: ImageMediaType::Png }
}

/// ts: snapshots replace wholesale, older versions of the same run are dropped, and a newer run wins
#[test]
fn a_newer_snapshot_wins() {
    let v2 = snapshot("r1", 2, 1);
    assert_eq!(accept_snapshot(Some(v2.clone()), snapshot("r1", 1, 1)), v2);
    assert_eq!(accept_snapshot(Some(v2.clone()), snapshot("r1", 3, 1)).version, 3);
    assert_eq!(accept_snapshot(Some(v2), snapshot("r2", 1, 5)).run.run_id, "r2");
    assert_eq!(accept_snapshot(Some(snapshot("r2", 1, 5)), snapshot("r1", 9, 1)).run.run_id, "r2");
    assert_eq!(accept_snapshot(None, snapshot("r1", 0, 1)).version, 0);
}

/// ts: stopped and interrupted requests that were sent say they may have been billed
#[test]
fn sent_requests_say_they_may_have_been_billed() {
    let detail = |attempt: AttemptSnapshot| attempt_detail(&attempt).unwrap_or_default();
    let billed = |state| AttemptSnapshot { submitted_at: Some(5), may_have_been_billed: true, ..attempt(state) };
    let stopped = billed(AttemptState::Cancelled);
    assert_eq!(attempt_status(&stopped), ("Stopped", BadgeColor::Warning));
    assert!(detail(stopped).contains("may have been billed"));
    assert_eq!(attempt_detail(&attempt(AttemptState::Cancelled)), None);
    let interrupted = detail(billed(AttemptState::Interrupted));
    assert!(interrupted.split_once("quit").is_some_and(|(_, rest)| rest.contains("may have been billed")));
    let failed = AttemptSnapshot { error_message: Some("Rate limited".to_owned()), ..attempt(AttemptState::Failed) };
    assert_eq!(detail(failed), "Rate limited");
    let running = AttemptSnapshot { submitted_at: Some(1), ..attempt(AttemptState::Running) };
    assert_eq!(attempt_status(&running), ("Generating", BadgeColor::Blue));
    let late = AttemptSnapshot { cancel_requested: true, ..attempt(AttemptState::Succeeded) };
    assert!(detail(late).contains("before Stop"));
    // Truncated covers images skipped as malformed or oversized, not only extras past the count.
    let truncated = detail(AttemptSnapshot { truncated: true, ..attempt(AttemptState::Succeeded) });
    assert!(truncated.contains("not kept"));
    assert!(!truncated.to_lowercase().contains("extra"));
}

/// ts: headlines, costs and consent copy are honest about counts and unknown prices
#[test]
fn headlines_costs_and_consent_are_honest() {
    let run = snapshot("r", 1, 1).run;
    assert_eq!(run_headline(&run), "Running · 1 of 2 requests sent");
    let quit = RunSummary { state: RunState::Cancelled, end_reason: Some("app-quit".to_owned()), ..run };
    assert_eq!(run_headline(&quit), "Stopped when Aiden quit");
    let sent = |cost_usd, cost_status| AttemptSnapshot {
        submitted_at: Some(1),
        cost_usd,
        cost_status: Some(cost_status),
        ..attempt(AttemptState::Succeeded)
    };
    let cost = |attempt: &AttemptSnapshot| cost_label(attempt).unwrap_or_default();
    assert_eq!(cost(&sent(Some(0.039), AttemptCostStatus::Reported)), "$0.0390 reported");
    assert_eq!(cost(&sent(None, AttemptCostStatus::Unavailable)), "Cost not reported");
    assert_eq!(cost_label(&attempt(AttemptState::Skipped)), None);
    let request = ImageRunConsentRequest {
        node_id: "g".to_owned(),
        variant: 0,
        provider: "openrouter".to_owned(),
        provider_label: "OpenRouter".to_owned(),
        model: "m".to_owned(),
        model_label: "M".to_owned(),
        reference_count: 6,
        reference_bytes: 1_572_864,
        pending_reference_count: 4,
        pending_reference_steps: Some(1),
    };
    assert_eq!(
        reference_summary(&request).as_deref(),
        Some("2 reference images (1.5 MB) + up to 4 images from 1 earlier step in this run")
    );
    let without = ImageRunConsentRequest { reference_count: 0, pending_reference_count: 0, ..request };
    assert_eq!(reference_summary(&without), None);
    assert_eq!(format_bytes(900), "900 B");
    assert_eq!(consent_title(1), "Send 1 image request?");
    assert_eq!(consent_title(3), "Send 3 image requests?");
}

/// ts: an Output node shows this run's images, falling back to the latest saved output
#[test]
fn an_output_node_shows_this_runs_images() {
    let latest = BTreeMap::from([("o".to_owned(), vec![image("a")])]);
    assert_eq!(outputs_for_node(None, &latest, "o"), [image("a")]);
    let mut run = snapshot("r", 1, 1);
    run.attempts = vec![AttemptSnapshot { output: vec![image("b")], ..on_node("o", AttemptState::Succeeded) }];
    assert_eq!(outputs_for_node(Some(&run), &latest, "o"), [image("b")]);
    assert_eq!(outputs_for_node(Some(&run), &latest, "missing"), []);
}

/// ts: a node named like an Object.prototype member has no saved output
#[test]
fn a_node_named_like_a_prototype_member_has_no_output() {
    for node_id in ["constructor", "toString", "valueOf", "hasOwnProperty"] {
        assert_eq!(outputs_for_node(None, &BTreeMap::new(), node_id), []);
    }
    let latest = BTreeMap::from([("constructor".to_owned(), vec![image("a")])]);
    assert_eq!(outputs_for_node(None, &latest, "constructor"), [image("a")]);
}

/// ts: every scope's consent says which nodes will run, and node-only says what happens downstream
#[test]
fn every_scope_says_which_nodes_will_run() {
    assert_eq!(scope_note(&RunScope::All), None);
    let in_order = |text: &str, parts: &[&str]| {
        parts.iter().try_fold(text, |rest, part| rest.split_once(part).map(|(_, after)| after)).is_some()
    };
    let from = scope_note(&RunScope::FromNode { node_id: "g".to_owned() }).unwrap_or_default();
    assert!(in_order(&from, &["everything after it will run", "reuse their images"]), "{from}");
    let only = scope_note(&RunScope::NodeOnly { node_id: "g".to_owned() }).unwrap_or_default();
    assert!(in_order(&only, &["Only this node will run", "keep their previous images", "Out of date"]), "{only}");
}

/// ts: the delete confirmation names the image count and says it cannot be undone
#[test]
fn the_delete_confirmation_names_the_image_count() {
    assert!(!delete_workflow_description(0).contains("image"));
    assert!(delete_workflow_description(1).contains("and 1 image."));
    // The count includes imported Image Input pictures, so the copy must not call them all generated.
    assert!(delete_workflow_description(2).contains("and 2 images."));
    for count in [0, 1, 2, 12] {
        let text = delete_workflow_description(count);
        assert!(!text.contains("generated"));
        let (_, after) =
            text.split_once("permanently deletes the workflow and its run history").expect("says what is deleted");
        assert!(after.contains("cannot be undone"));
    }
}

/// ts: graph issues that repeat a message stay separate notices, each naming its node
#[test]
fn repeated_graph_issues_stay_separate() {
    let issues = [
        GraphIssue::on_node("missing-prompt", "g1", "Connect a prompt."),
        GraphIssue::on_node("missing-prompt", "g2", "Connect a prompt."),
        GraphIssue::new("cycle", "The workflow has a loop."),
    ];
    let titles = BTreeMap::from([("g1".to_owned(), "Hero image".to_owned()), ("g2".to_owned(), "Banner".to_owned())]);
    let notices = issue_notices(&issues, &titles);
    assert_eq!(
        notices.iter().map(|notice| notice.text.as_str()).collect::<Vec<_>>(),
        ["Hero image: Connect a prompt.", "Banner: Connect a prompt.", "The workflow has a loop."]
    );
    assert_eq!(notices.iter().map(|notice| &notice.key).collect::<BTreeSet<_>>().len(), notices.len());
}

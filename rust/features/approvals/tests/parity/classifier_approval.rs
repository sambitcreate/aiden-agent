//! port-of: renderer/components/classifier-approval.test.tsx
//!
//! The image approval case needs the tool's own disclosure, so it runs in
//! `apps/aiden-desktop/tests/e2e/classifier_approval.rs`.

use aiden_approvals::classifier_approval::{
    ClassifierApprovalState, classifier_approval_for, classifier_approval_state,
};
use aiden_feature_approvals::fake::{FakeApprovalsHost, view};
use aiden_feature_approvals::{ApprovalsState, CARD_KEY, PendingApproval};
use aiden_json::{Value, json};
use aiden_rune_test::Harness;
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use super::{button_names, subtree_texts};

const LATE: &str = "PRIVATE-LATE-FIELD <script>notExecutable()</script>";

fn request() -> Value {
    json!({
        "provider": "research",
        "model": "judge",
        "state": { "early": "x".repeat(20_000), "late": LATE },
        "questions": {
            "verdict": {
                "type": "bool",
                "instructions": "Inspect every field",
                "criteria": { "true": "Accept", "false": "Reject" },
            },
        },
    })
}

fn details(label: Option<&str>) -> Value {
    classifier_approval_for(&request(), label).expect("details").to_value()
}

fn mount(pending: PendingApproval) -> Harness<FakeApprovalsHost> {
    let mut state = ApprovalsState::default();
    state.present(pending, 1);
    let mut h = Harness::mount(FakeApprovalsHost::new(state), view, (560.0, 900.0), false);
    h.settle();
    h
}

/// A classification that arrives with every broader scope on offer.
fn classify(details: Option<Value>) -> PendingApproval {
    let mut pending = PendingApproval::new("classifier", "classify", "Classify");
    pending.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];
    pending.details = details;
    pending
}

/// Opens both disclosures and returns what the card reads.
fn inspected(h: &mut Harness<FakeApprovalsHost>) -> String {
    h.click("approval-classifier-state-toggle");
    h.settle();
    h.click("approval-classifier-questions-toggle");
    h.settle();
    subtree_texts(h, CARD_KEY).join("\n")
}

/// ts: desktop inspector renders complete late fields, questions, recipient and costs as selectable text
#[test]
fn desktop_inspector_renders_complete_late_fields_questions_recipient_and_costs_as_selectable_text() {
    let mut h = mount(classify(Some(details(Some("Research team")))));
    let toggles: Vec<String> = button_names(&h, CARD_KEY).into_iter().filter(|name| name.ends_with(" bytes")).collect();
    assert_eq!(toggles.len(), 2, "{toggles:?}");
    assert!(toggles[0].starts_with("State · 20,0"), "{toggles:?}");

    let text = inspected(&mut h);
    assert!(text.contains("to Research team (research) using judge. Provider charges may apply."), "{text}");
    assert!(text.contains("Nothing is omitted"));
    // Markup in the payload is text to read, and the last field is all there.
    let state = h.by_key("approval-classifier-state").expect("state");
    assert_eq!(state.name(), Some("Complete classification state"));
    assert!(state.info.text.as_deref().is_some_and(|text| text.ends_with(&format!("\"late\":\"{LATE}\"}}"))));
    let questions = h.by_key("approval-classifier-questions").expect("questions");
    assert_eq!(questions.name(), Some("Complete classification questions"));
    assert!(questions.info.text.as_deref().is_some_and(|text| text.contains("Inspect every field")));
}

/// ts: missing, incomplete, oversized or altered classifier payloads cannot use summary-only approval
#[test]
fn missing_incomplete_oversized_or_altered_classifier_payloads_cannot_use_summary_only_approval() {
    let valid = details(None);
    assert!(matches!(classifier_approval_state("classify", Some(&valid)), ClassifierApprovalState::Valid(_)));
    let with = |key: &str, value: Value| {
        let mut record = valid.as_object().expect("record").clone();
        record.insert(key, value);
        Some(Value::Object(record))
    };
    let huge = aiden_json::to_string(&json!({ "huge": "x".repeat(40_000) }));
    for damaged in [
        None,
        Some(json!({})),
        with("payloadComplete", Value::Bool(false)),
        with("stateBytes", json!(1)),
        with("stateJson", Value::from(huge)),
        // A name that reads as another recipient, and a field the card would not show.
        with("providerLabel", Value::from("Research\u{202e}team")),
        with("note", Value::from("hidden")),
    ] {
        assert_eq!(classifier_approval_state("classify", damaged.as_ref()), ClassifierApprovalState::Invalid);
        let card = mount(classify(damaged));
        assert_eq!(button_names(&card, CARD_KEY), ["Deny"]);
    }
    assert_eq!(classifier_approval_state("run_command", None), ClassifierApprovalState::NotClassifier);
}

/// ts: the shared chat approval card inspects classifier state and fails closed on a missing payload
#[test]
fn the_shared_chat_approval_card_inspects_classifier_state_and_fails_closed_on_a_missing_payload() {
    let mut h = mount(classify(Some(details(None))));
    let buttons = button_names(&h, CARD_KEY);
    assert!(buttons.iter().any(|name| name == "Allow once"), "{buttons:?}");
    assert!(!buttons.iter().any(|name| name == "More ways to allow"), "{buttons:?}");
    assert!(inspected(&mut h).contains("PRIVATE-LATE-FIELD"));

    assert_eq!(button_names(&mount(classify(None)), CARD_KEY), ["Deny"]);
}

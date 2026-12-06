//! port-of: renderer/shared/advisor.test.ts

use aiden_extensions::advisor_shared::{AdvisorSelectionV1, parse_advisor_selection};
use aiden_json::{Value, json};

/// ts: one-call advisor selection parser is strict and never carries persisted policy
#[test]
fn one_call_advisor_selection_parser_is_strict_and_never_carries_persisted_policy() {
    let selection = json!({
        "providerId": "anthropic",
        "modelId": "claude-reviewer",
        "effort": "high"
    });
    assert_eq!(
        parse_advisor_selection(&selection),
        Some(AdvisorSelectionV1 {
            provider_id: "anthropic".to_owned(),
            model_id: "claude-reviewer".to_owned(),
            effort: Some("high".to_owned()),
        })
    );
    assert_eq!(
        parse_advisor_selection(
            &json!({ "providerId": "anthropic", "modelId": "claude-reviewer", "effort": "high", "future": true })
        ),
        None
    );
    assert_eq!(
        parse_advisor_selection(&json!({ "providerId": "anthropic", "modelId": "claude-reviewer", "effort": "ultra" })),
        None
    );
    assert_eq!(parse_advisor_selection(&json!({ "providerId": "anthropic" })), None);
    assert_eq!(
        parse_advisor_selection(
            &json!({ "providerId": "anthropic\u{202E}override", "modelId": "claude-reviewer", "effort": "high" })
        ),
        None
    );
    assert_eq!(
        parse_advisor_selection(
            &json!({ "providerId": "anthropic", "modelId": "claude\u{2028}reviewer", "effort": "high" })
        ),
        None
    );
    assert_eq!(parse_advisor_selection(&Value::Null), None);
}

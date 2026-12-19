//! port-of: renderer/shared/assistant.test.ts
//!
//! The Form Fill half; the other approval kinds are guarded in `aiden-remote-host`.

use aiden_feature_approvals::PendingApproval;
use aiden_feature_approvals::form_fill::{FormFillApprovalState, inspect_form_fill_approval};
use serde_json::{Value, json};

fn form_fill_batch() -> Value {
    json!({
        "kind": "form-fill-batch",
        "planId": "plan_01",
        "sourceDocument": "patient.txt",
        "sourceHashPrefix": "4f43b442e79b",
        "targetApp": "Safari",
        "targetTitle": "Registration",
        "rows": [row()],
        "skippedRows": [{ "label": "Submit", "reason": "Submit is never part of a fill batch." }],
        "fillCount": 1,
        "reviewCount": 1,
        "submitExcluded": true,
    })
}

fn row() -> Value {
    json!({
        "order": 0, "elementIndex": 3, "label": "First name", "value": "Ada", "sourceLabel": "First name", "sourceLine": 1,
    })
}

fn with(mut base: Value, key: &str, value: Value) -> Value {
    base[key] = value;
    base
}

fn accepted(details: Value) -> bool {
    let mut pending = PendingApproval::new("ff-1", "form_fill", "Fill 1 field in Safari");
    pending.details = Some(details.into());
    matches!(inspect_form_fill_approval(&pending), FormFillApprovalState::Valid(_))
}

/// ts: form-fill batch details require exact provenance, safe text, and no submit
#[test]
fn form_fill_batch_details_require_exact_provenance_safe_text_and_no_submit() {
    assert!(accepted(form_fill_batch()));
    let rows = |row: Value| ("rows", json!([row]));
    for (key, value) in [
        ("extra", json!(true)),
        ("kind", json!("subagent-shell")),
        ("submitExcluded", json!(false)),
        ("sourceHashPrefix", json!("not-hex")),
        ("fillCount", json!(5)),
        ("rows", json!([])),
        rows(with(row(), "value", json!("  padded"))),
        rows(with(row(), "value", json!("evil\u{202e}value"))),
        rows(with(row(), "order", json!(-1))),
        rows(with(row(), "sourceLine", json!(0))),
        ("skippedRows", json!([{ "label": "x", "reason": "y", "extra": true }])),
        ("skippedRows", json!([{ "label": "x", "reason": "bad\u{202a}reason" }])),
    ] {
        assert!(!accepted(with(form_fill_batch(), key, value.clone())), "{key}: {value}");
    }
}

/// ts: form-fill values reject every tested Unicode format character
#[test]
fn form_fill_values_reject_every_tested_unicode_format_character() {
    for invisible in ['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{ad}', '\u{feff}', '\u{e0001}'] {
        let hidden = with(row(), "value", json!(format!("Ada{invisible}Lovelace")));
        assert!(!accepted(with(form_fill_batch(), "rows", json!([hidden]))), "{invisible:?}");
    }
}

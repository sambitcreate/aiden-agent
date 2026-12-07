//! port-of: renderer/components/model-hover-details.test.tsx
//!
//! `ModelHoverDetails` (the Other models detail card, [`detail_card`]) rendered on its own; the
//! TS `rows` helper reads the `<dl>`'s `dt`/`dd` pairs, here each label's text element and the
//! value text that shares its row.

use aiden_feature_models::Look;
use aiden_feature_models::list::detail_card;
use aiden_provider_prefs::model_picker_data::ModelEntry;
use aiden_provider_prefs::types::ModelInfo;
use aiden_rune_test::Harness;
use rune::{Cx, El};
use std::collections::HashMap;

/// `entry(overrides, info)`: Claude Test from Anthropic, matched models.dev metadata.
fn entry(overrides: impl FnOnce(&mut ModelEntry), info: serde_json::Value) -> ModelEntry {
    let mut base = serde_json::json!({ "id": "claude-test", "metadataSource": "models-dev", "matched": true });
    for (k, v) in info.as_object().cloned().unwrap_or_default() {
        base[k] = v;
    }
    let mut e = ModelEntry {
        value: "anthropic::claude-test".into(),
        provider_id: "anthropic".into(),
        model: "claude-test".into(),
        label: "Claude Test".into(),
        format: None,
        provider_label: "Anthropic".into(),
        provider_artwork: None,
        is_local: false,
        info: Some(serde_json::from_value::<ModelInfo>(base).expect("model info")),
    };
    overrides(&mut e);
    e
}

fn view(e: &ModelEntry, _: &mut Cx<ModelEntry>) -> El {
    let look = Look::fallback(false);
    rune::col()
        .w_full()
        .h_full()
        .fill(look.p.window_base)
        .child(detail_card(Some(e), None, false, 900.0, None, &look.p, &look.t).expect("card"))
}

/// The detail rows' label (left column, `dt`) → value (`dd`, the text on the same row).
const LABELS: [&str; 7] = ["Inputs", "Parameters", "Context", "Max output", "List price", "Released", "Knowledge"];
const RETIRED: [&str; 5] = ["Your speed", "Intelligence", "Coding", "Agentic", "Benchmark as of"];

fn render(e: ModelEntry) -> HashMap<String, String> {
    let h = Harness::mount(e, view, (400.0, 900.0), false);
    let texts: Vec<_> = h.elements().into_iter().filter(|el| el.text.is_some()).collect();
    let mut rows = HashMap::new();
    for label in LABELS.iter().chain(RETIRED.iter()) {
        let Some(dt) = texts.iter().find(|el| el.text.as_deref() == Some(*label)) else { continue };
        let value = texts
            .iter()
            .filter(|el| el.rect[0] > dt.rect[0] + dt.rect[2] && (el.rect[1] - dt.rect[1]).abs() < 1.0)
            .map(|el| el.text.clone().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("");
        rows.insert((*label).to_owned(), value);
    }
    rows
}

/// ts: the detail card shows the list price as plain text
#[test]
fn the_detail_card_shows_the_list_price_as_plain_text() {
    let details = render(entry(|_| {}, serde_json::json!({ "cost": { "input": 3, "output": 15, "cacheRead": 0.3 } })));
    assert_eq!(details.get("List price").map(String::as_str), Some("$3 / $15 per 1M"));
}

/// ts: local and custom endpoints never show an inherited list price
#[test]
fn local_and_custom_endpoints_never_show_an_inherited_list_price() {
    let cost = serde_json::json!({ "cost": { "input": 3, "output": 15 } });
    let local = render(entry(
        |e| {
            e.provider_id = "ollama".into();
            e.provider_label = "Ollama".into();
            e.is_local = true;
        },
        cost.clone(),
    ));
    assert!(!local.contains_key("List price"));
    let private_open_ai = render(entry(
        |e| {
            e.provider_id = "openai".into();
            e.is_local = true;
        },
        cost.clone(),
    ));
    assert!(!private_open_ai.contains_key("List price"));
    let custom = render(entry(
        |e| {
            e.provider_id = "my-gateway".into();
            e.provider_label = "My Gateway".into();
        },
        cost,
    ));
    assert!(!custom.contains_key("List price"));
}

/// ts: the card shows models.dev facts and no score or measured-speed rows
#[test]
fn the_card_shows_models_dev_facts_and_no_score_or_measured_speed_rows() {
    let details = render(entry(
        |_| {},
        serde_json::json!({ "contextLength": 200_000, "knowledge": "2025-03", "releaseDate": "2025-05-01" }),
    ));
    assert_eq!(details.get("Context").map(String::as_str), Some("200K"));
    assert_eq!(details.get("Knowledge").map(String::as_str), Some("2025-03"));
    assert_eq!(details.get("Released").map(String::as_str), Some("2025-05-01"));
    for retired in RETIRED {
        assert!(!details.contains_key(retired), "{retired}");
    }
}

/// ts: without a price the card has no price row
#[test]
fn without_a_price_the_card_has_no_price_row() {
    let details = render(entry(|_| {}, serde_json::json!({})));
    assert!(!details.contains_key("List price"));
}

//! `renderer/shared/app-proposals.ts`: digests, address inspection, scrubbing and message refs.
//!
//! port-of: main/services/app-proposals/service.test.ts

use aiden_app_proposals::*;
use aiden_json::{Value, json};
use base64::Engine as _;
use pretty_assertions::assert_eq;

/// ts: URL credential smuggling detection and secret scrubbing catch inline tokens and base64
#[test]
fn url_credential_smuggling_detection_and_secret_scrubbing_catch_inline_tokens_and_base64() {
    let found = inspect_url_for_credentials(
        "https://api.example.com/mcp?accessToken=sk-test1234567890abcd&other=sk-second1234567890ab",
    );
    assert!(found.has_credentials());
    assert!(found.warnings.len() >= 2);
    assert!(!found.masked_url.contains("sk-test1234567890abcd"));
    assert!(!found.masked_url.contains("sk-second1234567890ab"));
    let b64 = base64::engine::general_purpose::STANDARD.encode("sk-live-998877");
    let secrets: Secrets = [("k".to_owned(), "sk-live-998877".to_owned())].into_iter().collect();
    assert_eq!(
        scrub_secret_values(&format!("failed with sk-live-998877 and {b64}"), &secrets),
        "failed with [redacted] and [redacted]"
    );
}

#[test]
fn every_part_of_an_address_is_masked() {
    let masked = |url: &str| inspect_url_for_credentials(url).masked_url;
    assert_eq!(masked("https://me:pw@example.com/x"), "https://redacted:redacted@example.com/x");
    assert_eq!(masked("https://example.com/sk-abcdefghijklmnop/x"), "https://example.com/[redacted]/x");
    assert_eq!(masked("https://example.com/#sk-abcdefghijklmnop"), "https://example.com/#redacted");
    assert_eq!(masked("not a url ghp_abcdefghijklmnopqrstuvwx"), "not a url [redacted]");
    let clean = inspect_url_for_credentials("https://example.com/mcp?page=2");
    assert!(!clean.has_credentials());
    assert_eq!(clean.masked_url, "https://example.com/mcp?page=2");
}

#[test]
fn secrets_are_scrubbed_in_every_encoding_and_never_printed() {
    let secrets: Secrets = [("k".to_owned(), "  a b\"c/d  ".to_owned())].into_iter().collect();
    for form in ["  a b\"c/d  ", "a b\"c/d", "a%20b%22c%2Fd", "a b\\\"c/d"] {
        assert_eq!(scrub_secret_values(&format!("x{form}y"), &secrets), "x[redacted]y", "{form}");
    }
    assert!(!format!("{secrets:?}").contains("a b"));
    // Too short to scrub without mangling ordinary words.
    let short: Secrets = [("k".to_owned(), "the".to_owned())].into_iter().collect();
    assert_eq!(scrub_secret_values("the end", &short), "the end");
}

#[test]
fn a_digest_ignores_key_order_and_pins_the_kind() {
    let a = compute_proposal_digest(ProposalKind::McpSave, &json!({ "b": [1, { "z": null, "y": 2 }], "a": "x" }));
    let b = compute_proposal_digest(ProposalKind::McpSave, &json!({ "a": "x", "b": [1, { "y": 2, "z": null }] }));
    assert_eq!(a, b);
    assert_ne!(a, compute_proposal_digest(ProposalKind::McpEnable, &json!({ "a": "x" })));
    assert_eq!(canonical_json(&json!({ "b": 1, "a": [true, "q\""] })), r#"{"a":[true,"q\""],"b":1}"#);
}

fn reference(id: &str) -> Value {
    json!({
        "version": 1, "id": id, "kind": "system.spending", "title": "T", "summary": "S", "fallback": "T — S",
        "ignored": true
    })
}

#[test]
fn message_references_are_all_valid_or_absent() {
    let refs = parse_proposal_refs(&json!([reference("prop_1"), reference("prop_2")])).unwrap();
    assert_eq!(refs.len(), 2);
    assert!(aiden_json::to_value(&refs[0]).unwrap().get("ignored").is_none());
    let nine: Vec<Value> = (0..9).map(|i| reference(&format!("p{i}"))).collect();
    let with = |key: &str, value: Value| {
        let mut item = reference("prop_1");
        item.as_object_mut().unwrap().insert(key, value);
        Value::Array(vec![item])
    };
    for bad in [
        json!([]),
        json!("x"),
        Value::Array(nine),
        json!([reference("same"), reference("same")]),
        with("id", json!("../x")),
        with("kind", json!("system.erase")),
        with("version", json!(2)),
        with("title", json!("")),
        with("title", json!("x".repeat(201))),
        with("summary", json!("x".repeat(601))),
        with("fallback", json!("x".repeat(601))),
    ] {
        assert!(parse_proposal_refs(&bad).is_none(), "{bad:?}");
    }
}

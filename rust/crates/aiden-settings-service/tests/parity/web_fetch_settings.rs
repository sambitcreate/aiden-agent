//! port-of: renderer/shared/web-fetch-settings.test.ts

use aiden_json::{Value, json};
use aiden_settings_service::runtime_settings::{
    default_web_fetch_settings, normalize_web_extract_account_id, parse_web_fetch_settings, web_fetch_renderer_snapshot,
};

const ACCOUNT_ID: &str = "0123456789abcdef0123456789abcdef";

/// ts: page reading is on by default and extract mode is off
#[test]
fn page_reading_is_on_by_default_and_extract_mode_is_off() {
    let settings = default_web_fetch_settings();
    assert_eq!(settings.get("enabled").and_then(Value::as_bool), Some(true));
    assert_eq!(settings.get("extract").and_then(|e| e.get("enabled")).and_then(Value::as_bool), Some(false));
    assert_eq!(parse_web_fetch_settings(&settings), Some(settings));
}

/// ts: stored documents parse strictly; a newer or broken one is not read
#[test]
fn stored_documents_parse_strictly_a_newer_or_broken_one_is_not_read() {
    let valid = json!({
        "version": 1,
        "enabled": false,
        "extract": { "enabled": true, "model": "cloudflare-clairic", "accountId": ACCOUNT_ID },
    });
    assert_eq!(parse_web_fetch_settings(&valid), Some(valid.clone()));
    let bad = [
        Value::Null,
        json!({ "version": 2, "enabled": false, "extract": valid.get("extract").unwrap().clone() }),
        json!({ "version": 1, "enabled": "yes", "extract": valid.get("extract").unwrap().clone() }),
        json!({ "version": 1, "enabled": false, "extract": { "enabled": true, "model": "other-model", "accountId": ACCOUNT_ID } }),
        json!({ "version": 1, "enabled": false, "extract": { "enabled": true, "model": "cloudflare-clairic", "accountId": "not-an-account" } }),
        // Stored IDs are already lowercase; anything else was not written by Aiden.
        json!({ "version": 1, "enabled": false, "extract": { "enabled": true, "model": "cloudflare-clairic", "accountId": ACCOUNT_ID.to_uppercase() } }),
    ];
    for value in bad {
        assert_eq!(parse_web_fetch_settings(&value), None, "{value:?}");
    }
}

/// ts: account IDs are 32 hex characters, trimmed and lowercased
#[test]
fn account_ids_are_32_hex_characters_trimmed_and_lowercased() {
    assert_eq!(
        normalize_web_extract_account_id(&Value::from(format!("  {} ", ACCOUNT_ID.to_uppercase()))),
        Some(ACCOUNT_ID.to_owned())
    );
    for bad in
        [Value::Null, json!(42), json!(""), json!("0123"), Value::from(format!("{ACCOUNT_ID}0")), json!("g".repeat(32))]
    {
        assert_eq!(normalize_web_extract_account_id(&bad), None, "{bad:?}");
    }
}

/// ts: extract mode is active only when it is on and its model has an account ID and a key
#[test]
fn extract_mode_is_active_only_when_it_is_on_and_its_model_has_an_account_id_and_a_key() {
    let on = json!({
        "version": 1,
        "enabled": true,
        "extract": { "enabled": true, "model": "cloudflare-clairic", "accountId": ACCOUNT_ID },
    });
    assert_eq!(
        web_fetch_renderer_snapshot(&on, true, 2).get("extract").unwrap(),
        &json!({ "hasAccountId": true, "keyCount": 2, "ready": true, "active": true })
    );
    assert_eq!(
        web_fetch_renderer_snapshot(&on, true, 0).get("extract").unwrap().get("active"),
        Some(&Value::Bool(false))
    );
    let without_account = json!({
        "version": 1,
        "enabled": true,
        "extract": { "enabled": true, "model": "cloudflare-clairic" },
    });
    assert_eq!(
        web_fetch_renderer_snapshot(&without_account, true, 2).get("extract").unwrap().get("active"),
        Some(&Value::Bool(false))
    );
    let off = json!({
        "version": 1,
        "enabled": true,
        "extract": { "enabled": false, "model": "cloudflare-clairic", "accountId": ACCOUNT_ID },
    });
    assert_eq!(
        web_fetch_renderer_snapshot(&off, true, 2).get("extract").unwrap(),
        &json!({ "hasAccountId": true, "keyCount": 2, "ready": true, "active": false })
    );
}

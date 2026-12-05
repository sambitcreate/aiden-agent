//! port-of: main/services/web-search-core.test.ts

use aiden_json::{Value, json};
use aiden_web::search::core::{
    CaughtError, WEB_SEARCH_NORMALIZED_RESULT_MAX_BYTES, WEB_SEARCH_QUERY_MAX_BYTES, WEB_SEARCH_QUERY_MAX_CHARS,
    WEB_SEARCH_RESULTS_MAX, WebSearchRequest, can_fallback_web_search_error, normalize_web_search_error,
    normalize_web_search_request, normalize_web_search_result_set, snapshot_web_search_route, web_search_error,
    web_search_error_snapshot, web_search_settings_has_secret_metadata,
};
use aiden_web::search::registry::{
    CredentialMode, RouteEntry, Selection, WebSearchSettings, fresh_web_search_settings,
};

/// ts: model-facing request is trimmed, defaulted, bounded, and cannot select recipients
#[test]
fn model_facing_request_is_trimmed_defaulted_bounded_and_cannot_select_recipients() {
    assert_eq!(
        normalize_web_search_request(&json!({ "query": "  current events  " })).unwrap(),
        WebSearchRequest { query: "current events".to_owned(), num_results: 5 }
    );
    assert_eq!(
        normalize_web_search_request(&json!({ "query": "query", "numResults": 10 })).unwrap(),
        WebSearchRequest { query: "query".to_owned(), num_results: 10 }
    );
    let too_many_bytes = "€".repeat(WEB_SEARCH_QUERY_MAX_BYTES / 3 + 1);
    for bad in [
        json!({ "query": " \t " }),
        json!({ "query": "a".repeat(WEB_SEARCH_QUERY_MAX_CHARS + 1) }),
        json!({ "query": too_many_bytes }),
        json!({ "query": "query", "numResults": 0 }),
        json!({ "query": "query", "numResults": 11 }),
        json!({ "query": "query", "provider": "brave" }),
        json!({ "query": "query\nsecret" }),
    ] {
        let error = normalize_web_search_request(&bad).unwrap_err();
        assert!(error.message.contains("invalid"), "{bad:?}");
    }
}

/// ts: result normalization attributes exactly one provider and bounds untrusted evidence
#[test]
fn result_normalization_attributes_exactly_one_provider_and_bounds_untrusted_evidence() {
    let secret = "not-a-provider-secret";
    let results: Vec<Value> = (0..WEB_SEARCH_RESULTS_MAX + 3)
        .map(|index| {
            json!({ "title": format!("{secret} {index}"), "url": format!("https://example.test/{index}?q={index}"), "text": "😀".repeat(10_000) })
        })
        .collect();
    let result = normalize_web_search_result_set("exa", &json!({ "results": Value::Array(results) })).unwrap();
    assert_eq!(result.provider_id, "exa");
    assert_eq!(result.to_value().get("untrusted"), Some(&Value::Bool(true)));
    assert_eq!(result.results.len(), WEB_SEARCH_RESULTS_MAX);
    for entry in &result.results {
        assert!(entry.text.len() <= 4_096);
        assert!(entry.url.starts_with("https://"));
    }
    assert!(
        normalize_web_search_result_set("unknown", &json!({ "results": [] }))
            .unwrap_err()
            .message
            .contains("invalid response")
    );
    assert!(
        normalize_web_search_result_set("exa", &json!({ "items": [] }))
            .unwrap_err()
            .message
            .contains("invalid response")
    );
    assert!(aiden_json::to_string(&result.to_value()).len() <= WEB_SEARCH_NORMALIZED_RESULT_MAX_BYTES);
    let credentialed = normalize_web_search_result_set(
        "exa",
        &json!({ "results": [{ "url": "https://user:password@example.test" }] }),
    )
    .unwrap();
    assert_eq!(
        (
            credentialed.results[0].title.as_str(),
            credentialed.results[0].url.as_str(),
            credentialed.results[0].text.as_str()
        ),
        ("", "", "")
    );
}

/// ts: error normalization exposes only stable categories and safe provider attribution
#[test]
fn error_normalization_exposes_only_stable_categories_and_safe_provider_attribution() {
    let secret = "UPSTREAM_BODY_SECRET";
    for (status, kind) in
        [(401.0, "auth"), (408.0, "timeout"), (429.0, "quota"), (500.0, "transient"), (400.0, "invalid-request")]
    {
        // An Error carrying the body is never inspected.
        assert_eq!(normalize_web_search_error(Some("exa"), &CaughtError::Opaque).kind, "unavailable");
        let mapped = normalize_web_search_error(Some("exa"), &CaughtError::Record { status: Some(status), kind: None });
        assert_eq!(mapped.kind, kind);
        assert_eq!(mapped.provider_id.as_deref(), Some("exa"));
        assert!(!mapped.message.contains(secret));
        assert!(!aiden_json::to_string(&mapped.snapshot()).contains(secret));
    }
    let explicit = web_search_error("unsupported", Some("brave"));
    assert!(explicit.retryable);
    assert_eq!(
        web_search_error_snapshot(&CaughtError::Opaque, Some("brave")),
        json!({ "kind": "unavailable", "providerId": "brave", "retryable": false })
    );
    assert_eq!(
        web_search_error_snapshot(&CaughtError::Opaque, Some("exa")),
        json!({ "kind": "unavailable", "providerId": "exa", "retryable": false })
    );
}

/// ts: automatic fallback uses only the user-selected categories and fixed never falls back
#[test]
fn automatic_fallback_uses_only_the_user_selected_categories_and_fixed_never_falls_back() {
    let only = |k: &str| vec![k.to_owned()];
    let transient = web_search_error("transient", Some("exa"));
    assert!(can_fallback_web_search_error(transient.kind, &only("transient")));
    assert!(!can_fallback_web_search_error(transient.kind, &only("quota")));
    assert!(!can_fallback_web_search_error(web_search_error("auth", Some("exa")).kind, &only("quota")));
    assert!(can_fallback_web_search_error("timeout", &only("timeout")));
    assert!(!can_fallback_web_search_error("route-exhausted", &only("timeout")));

    let fixed = WebSearchSettings {
        selection: Selection::Fixed { provider_id: "exa".to_owned(), credential_mode: CredentialMode::Anonymous },
        ..fresh_web_search_settings()
    };
    let snapshot = snapshot_web_search_route(&fixed).unwrap();
    assert_eq!(snapshot.mode, "fixed");
    assert_eq!(snapshot.route, vec![RouteEntry::new("exa", CredentialMode::Anonymous)]);
    assert!(snapshot.fallback_on.is_empty());
    let automatic = snapshot_web_search_route(&fresh_web_search_settings()).unwrap();
    assert_eq!(automatic.mode, "automatic");
    assert_eq!(automatic.route, vec![RouteEntry::new("exa", CredentialMode::Anonymous)]);
    // The snapshot is an owned copy, not the settings' own route.
    let fresh = fresh_web_search_settings();
    let Selection::Automatic { route, .. } = &fresh.selection else { panic!("automatic") };
    assert_ne!(route.as_ptr(), automatic.route.as_ptr());
}

/// ts: portable Web Search settings have no secret metadata while malformed secret fields are detectable
#[test]
fn portable_web_search_settings_have_no_secret_metadata_while_malformed_secret_fields_are_detectable() {
    let fresh = fresh_web_search_settings().to_value();
    assert!(!web_search_settings_has_secret_metadata(&fresh));
    let mut with_key = fresh.clone();
    with_key.as_object_mut().unwrap().insert("providerConfig", json!({ "exa": { "apiKey": "secret" } }));
    assert!(web_search_settings_has_secret_metadata(&with_key));
    let mut keyed_mode = fresh.clone();
    keyed_mode.as_object_mut().unwrap().insert(
        "selection",
        json!({ "mode": "automatic", "route": [{ "providerId": "exa", "credentialMode": "api-key" }], "fallbackOn": ["quota"] }),
    );
    assert!(!web_search_settings_has_secret_metadata(&keyed_mode));
}

//! port-of: main/services/web-search-provider-registry-core.test.ts
//!
//! The settings model ports in v0.1; the registry inventory (labels, URLs, origins) and the
//! renderer projections arrive with the provider zoo (v0.2) and are excluded in the ledger.

use aiden_json::{Value, json};
use aiden_web::search::registry::{
    ConfigurationStatus, CredentialKind, CredentialMode, ProfileKind, ProviderConfig, ProviderReadiness,
    ProviderStatus, ReleaseState, RouteEntry, Selection, WEB_SEARCH_PROVIDER_IDS, WEB_SEARCH_PROVIDER_REGISTRY,
    assert_web_search_provider_registry, classify_web_search_profile, fresh_web_search_settings,
    is_web_search_provider_id, migrate_web_search_settings, migrate_web_search_settings_with_report,
    normalize_web_search_route, normalize_web_search_settings, project_web_search_provider_for_renderer,
    web_search_provider_definition, web_search_provider_registry_for_renderer, web_search_route_entry_ready,
};

fn fresh_json() -> Value {
    fresh_web_search_settings().to_value()
}

fn with(key: &str, value: Value) -> Value {
    let mut v = fresh_json();
    v.as_object_mut().unwrap().insert(key, value);
    v
}

/// ts: fresh settings are enabled with only anonymous Exa and an explicit fallback policy
#[test]
fn fresh_settings_are_enabled_with_only_anonymous_exa_and_an_explicit_fallback_policy() {
    let settings = fresh_web_search_settings();
    assert_eq!(
        settings.to_value(),
        json!({ "version": 2, "enabled": true, "selection": { "mode": "automatic",
            "route": [{ "providerId": "exa", "credentialMode": "anonymous" }],
            "fallbackOn": ["transient", "quota", "network", "invalid-response", "unsupported"] }, "providerConfig": {} })
    );
    assert_eq!(normalize_web_search_settings(&settings.to_value()).unwrap(), settings);
}

/// ts: settings normalization rejects unknown, blocked, duplicate, and secret-shaped config
#[test]
fn settings_normalization_rejects_unknown_blocked_duplicate_and_secret_shaped_config() {
    let err = |v: Value| normalize_web_search_settings(&v).unwrap_err();
    assert!(err(with("providerConfig", json!({ "unknown": {} }))).contains("Unknown Web Search provider"));
    let selection = |route: Value| json!({ "mode": "automatic", "route": route, "fallbackOn": ["transient", "quota", "network", "invalid-response", "unsupported"] });
    assert!(
        err(with("selection", selection(json!([{ "providerId": "serpbase", "credentialMode": "api-key" }]))))
            .contains("not available")
    );
    assert!(
        err(with("selection", selection(json!([{ "providerId": "exa", "credentialMode": "anonymous" }, { "providerId": "exa", "credentialMode": "anonymous" }]))))
            .contains("duplicate provider exa")
    );
    assert!(err(with("providerConfig", json!({ "exa": { "apiKey": "secret" } }))).contains("unsupported field"));
    assert!(
        err(with("providerConfig", json!({ "searxng": { "endpoint": "https://user:password@example.test" } })))
            .contains("credentials")
    );
    assert!(
        err(with("providerConfig", json!({ "searxng": { "endpoint": "https://example.test/search?q=secret" } })))
            .contains("query")
    );
    assert!(
        normalize_web_search_route(&json!([{ "providerId": "all", "credentialMode": "anonymous" }]))
            .unwrap_err()
            .contains("unknown provider")
    );
}

/// ts: endpoint and zone config is bounded, normalized, and never accepts arbitrary fields
#[test]
fn endpoint_and_zone_config_is_bounded_normalized_and_never_accepts_arbitrary_fields() {
    let settings = normalize_web_search_settings(&with(
        "providerConfig",
        json!({ "searxng": { "endpoint": " https://search.example.test/ " }, "firecrawl": { "endpoint": "http://127.0.0.1:3002/api/" }, "brightdata": { "zone": " serp-zone " } }),
    ))
    .unwrap();
    assert_eq!(settings.config("searxng").and_then(|c| c.endpoint.as_deref()), Some("https://search.example.test/"));
    assert_eq!(settings.config("firecrawl").and_then(|c| c.endpoint.as_deref()), Some("http://127.0.0.1:3002/api"));
    assert_eq!(settings.config("brightdata").and_then(|c| c.zone.as_deref()), Some("serp-zone"));
    assert!(
        normalize_web_search_settings(&with("providerConfig", json!({ "brightdata": { "zone": "x\n" } })))
            .unwrap_err()
            .contains("invalid")
    );
    assert!(
        normalize_web_search_settings(&with(
            "providerConfig",
            json!({ "exa": { "endpoint": "https://example.test" } })
        ))
        .unwrap_err()
        .contains("unsupported field")
    );
}

/// ts: route readiness depends on the matching provider mode and main-owned status only
#[test]
fn route_readiness_depends_on_the_matching_provider_mode_and_main_owned_status_only() {
    let none = ProviderReadiness::default();
    assert!(web_search_route_entry_ready(&RouteEntry::new("exa", CredentialMode::Anonymous), None, none));
    assert!(!web_search_route_entry_ready(
        &RouteEntry::new("exa", CredentialMode::ApiKey),
        None,
        ProviderReadiness { has_credential: false, ..none }
    ));
    assert!(web_search_route_entry_ready(
        &RouteEntry::new("exa", CredentialMode::ApiKey),
        None,
        ProviderReadiness { has_credential: true, ..none }
    ));
    let endpoint = ProviderConfig { endpoint: Some("https://search.example.test".to_owned()), zone: None };
    assert!(web_search_route_entry_ready(&RouteEntry::new("searxng", CredentialMode::Endpoint), Some(&endpoint), none));
    assert!(!web_search_route_entry_ready(&RouteEntry::new("searxng", CredentialMode::Endpoint), None, none));
}

/// ts: migration preserves explicit legacy false and never selects dormant keys
#[test]
fn migration_preserves_explicit_legacy_false_and_never_selects_dormant_keys() {
    let cases = [
        (json!({ "exaEnabled": false, "hasExaKey": false, "freshProfile": true }), (false, "automatic", "anonymous")),
        (
            json!({ "exaEnabled": false, "hasExaKey": true, "profileKind": "upgrade" }),
            (false, "automatic", "anonymous"),
        ),
        (json!({ "exaEnabled": true, "hasExaKey": true, "profileKind": "upgrade" }), (true, "fixed", "api-key")),
        (json!({ "exaEnabled": true, "hasExaKey": false, "profileKind": "upgrade" }), (true, "automatic", "anonymous")),
        (json!({ "profileKind": "fresh", "hasExaKey": true }), (true, "automatic", "anonymous")),
        (json!({ "profileKind": "upgrade", "hasExaKey": true }), (false, "automatic", "anonymous")),
    ];
    for (input, (enabled, mode, credential)) in cases {
        let settings = migrate_web_search_settings(&input).unwrap();
        assert_eq!(settings.enabled, enabled, "{input:?}");
        match &settings.selection {
            Selection::Fixed { credential_mode, .. } => {
                assert_eq!(mode, "fixed");
                assert_eq!(credential_mode.as_str(), credential);
            }
            Selection::Automatic { route, .. } => {
                assert_eq!(mode, "automatic");
                assert_eq!(route[0].credential_mode.as_str(), credential);
            }
        }
    }
    let report = migrate_web_search_settings_with_report(
        &json!({ "exaEnabled": false, "hasExaKey": true, "profileKind": "fresh" }),
    )
    .unwrap();
    assert!(report.dormant_legacy_credential);
    assert!(!report.settings.enabled);
    assert!(!format!("{report:?}").contains("keyPrefix"));
}

/// ts: migration uses durable install/onboarding evidence and treats absent evidence conservatively
#[test]
fn migration_uses_durable_install_onboarding_evidence_and_treats_absent_evidence_conservatively() {
    let c = |v: Value| classify_web_search_profile(Some(&v));
    assert_eq!(c(json!({ "seeded": false })), ProfileKind::Fresh);
    assert_eq!(c(json!({ "install": { "seeded": false } })), ProfileKind::Fresh);
    assert_eq!(c(json!({ "profileInitialized": false })), ProfileKind::Fresh);
    assert_eq!(
        c(
            json!({ "onboarding": { "version": 2, "outcome": "incomplete", "lastSatisfiedStep": "none" }, "hasPersistedProfile": false, "settingsFileExists": false })
        ),
        ProfileKind::Fresh
    );
    assert_eq!(
        c(
            json!({ "onboarding": { "version": 2, "outcome": "incomplete", "lastSatisfiedStep": "none" }, "seeded": true })
        ),
        ProfileKind::Upgrade
    );
    assert_eq!(
        c(
            json!({ "onboarding": { "version": 2, "outcome": "completed", "lastSatisfiedStep": "tour" }, "seeded": true })
        ),
        ProfileKind::Upgrade
    );
    assert_eq!(c(json!({})), ProfileKind::Upgrade);
    assert_eq!(classify_web_search_profile(None), ProfileKind::Upgrade);
    assert!(!migrate_web_search_settings(&json!({})).unwrap().enabled);
}

/// ts: registry is the exact 28-provider Pi inventory and validates reviewed HTTPS origins
#[test]
fn registry_is_the_exact_28_provider_pi_inventory_and_validates_reviewed_https_origins() {
    assert_eq!(WEB_SEARCH_PROVIDER_IDS.len(), 28);
    let mut ids: Vec<&str> = WEB_SEARCH_PROVIDER_IDS.to_vec();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 28);
    let mut registry_ids: Vec<&str> = WEB_SEARCH_PROVIDER_REGISTRY.iter().map(|d| d.id).collect();
    registry_ids.sort_unstable();
    assert_eq!(registry_ids, ids);
    assert_web_search_provider_registry().unwrap();
    for definition in &WEB_SEARCH_PROVIDER_REGISTRY {
        assert!(!definition.label.is_empty(), "{}", definition.id);
        assert!(!definition.description.is_empty(), "{}", definition.id);
        assert!(definition.adapter_version >= 1, "{}", definition.id);
        for url in [definition.privacy_url, definition.terms_url] {
            assert!(url.starts_with("https://"), "{}: {url}", definition.id);
        }
        for origin in definition.fixed_origins {
            let parsed = url::Url::parse(origin).unwrap();
            assert_eq!(parsed.scheme(), "https", "{origin}");
            assert_eq!(parsed.origin().ascii_serialization(), *origin);
            assert!(parsed.username().is_empty());
            assert!(parsed.password().is_none());
            assert!(parsed.query().is_none());
            assert!(parsed.fragment().is_none());
        }
    }
    assert!(web_search_provider_definition("exa").unwrap().automatic_by_default);
    assert_eq!(web_search_provider_definition("serpbase").unwrap().release_state, ReleaseState::Blocked);
    assert!(!is_web_search_provider_id("all"));
    assert!(is_web_search_provider_id("exa"));
    // The registry's credential kinds are the ones settings validation reads.
    assert_eq!(web_search_provider_definition("kimi").unwrap().credential_kind, CredentialKind::ExistingProviderAuth);
}

/// ts: renderer projection is redacted and contains only categorical status
#[test]
fn renderer_projection_is_redacted_and_contains_only_categorical_status() {
    let definition = web_search_provider_definition("exa").unwrap();
    let projected = project_web_search_provider_for_renderer(
        &definition,
        Some(&ProviderStatus {
            configuration_status: ConfigurationStatus::Configured,
            ready: true,
            ..ProviderStatus::default()
        }),
    );
    assert_eq!(projected.get("id").and_then(Value::as_str), Some("exa"));
    assert_eq!(projected.get("ready").and_then(Value::as_bool), Some(true));
    assert_eq!(projected.get("configurationStatus").and_then(Value::as_str), Some("configured"));
    for absent in ["fixedOrigins", "apiKey", "keyPrefix", "keySuffix", "rawError", "adapter"] {
        assert!(projected.get(absent).is_none(), "{absent}");
    }
    let all = web_search_provider_registry_for_renderer(&[]);
    let expected: Vec<&str> = WEB_SEARCH_PROVIDER_IDS.to_vec();
    assert_eq!(all.iter().map(|e| e.get("id").and_then(Value::as_str).unwrap()).collect::<Vec<_>>(), expected);
    assert_eq!(all[0].get("configurationStatus").and_then(Value::as_str), Some("needs-setup"));
}

/// ts: renderer projection keeps API-key and existing-auth readiness distinct
#[test]
fn renderer_projection_keeps_api_key_and_existing_auth_readiness_distinct() {
    let definition = web_search_provider_definition("openai").unwrap();
    let status = |has_credential: bool, has_existing_provider_auth: bool| ProviderStatus {
        configuration_status: ConfigurationStatus::Configured,
        ready: true,
        has_credential,
        has_existing_provider_auth,
    };
    let modes = |has_credential: bool, has_existing_provider_auth: bool| {
        project_web_search_provider_for_renderer(&definition, Some(&status(has_credential, has_existing_provider_auth)))
            .get("configuredCredentialModes")
            .cloned()
            .unwrap()
    };
    assert_eq!(modes(true, false), json!(["api-key"]));
    assert_eq!(modes(false, true), json!(["existing-provider-auth"]));
    assert_eq!(modes(true, true), json!(["api-key", "existing-provider-auth"]));
    for (has_credential, has_existing) in [(true, false), (false, true), (true, true)] {
        let projection =
            project_web_search_provider_for_renderer(&definition, Some(&status(has_credential, has_existing)));
        let object = projection.as_object().unwrap();
        assert!(!object.contains_key("credential") && !object.contains_key("apiKey"), "{projection:?}");
    }
}

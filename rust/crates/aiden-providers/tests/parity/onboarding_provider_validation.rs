//! port-of: main/services/onboarding-provider-validation.test.ts

use std::cell::RefCell;

use aiden_providers::discovery::DiscoveryProvider;
use aiden_providers::http::FetchResponse;
use aiden_providers::onboarding::*;

use crate::support::{FakeFetch, discovery};

fn provider() -> DiscoveryProvider {
    DiscoveryProvider::new("openai", "openai", "https://api.openai.com/v1")
}

fn installed() -> Vec<String> {
    vec!["model-a".into(), "model-b".into()]
}

/// ts: Anthropic onboarding validation uses the versioned models endpoint
#[test]
fn anthropic_onboarding_validation_uses_the_versioned_models_endpoint() {
    let origin = DiscoveryProvider::new("anthropic", "anthropic", "https://api.anthropic.com");
    assert_eq!(normalize_onboarding_validation_provider(&origin).base_url, "https://api.anthropic.com/v1");
    let gateway = DiscoveryProvider::new("anthropic", "anthropic", "https://gateway.example/anthropic");
    assert_eq!(normalize_onboarding_validation_provider(&gateway).base_url, "https://gateway.example/anthropic");
}

/// ts: onboarding validation commits only after the catalog proves a supported model
#[test]
fn onboarding_validation_commits_only_after_the_catalog_proves_a_supported_model() {
    let fetch =
        FakeFetch::new(|_| Ok(FetchResponse::json(200, r#"{"data":[{"id":"model-b"},{"id":"unknown-model"}]}"#)));
    let committed = RefCell::new(Vec::new());
    let usable = validate_onboarding_provider_credential(
        &discovery(&fetch),
        &provider(),
        "validated-key",
        &installed(),
        &|| true,
        &|key| {
            committed.borrow_mut().push(key.to_owned());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(usable, ["model-b", "unknown-model"]);
    assert_eq!(*committed.borrow(), ["validated-key"]);
}

/// ts: failed, unsupported, or stale validation never reaches the credential commit
#[test]
fn failed_unsupported_or_stale_validation_never_reaches_the_credential_commit() {
    let writes = RefCell::new(0);
    let fetch = FakeFetch::new(|_| Ok(FetchResponse::json(401, "unauthorized")));
    let validate = |is_current: &dyn Fn() -> bool| {
        validate_onboarding_provider_credential(
            &discovery(&fetch),
            &provider(),
            "candidate-key",
            &installed(),
            is_current,
            &|_| {
                *writes.borrow_mut() += 1;
                Ok(())
            },
        )
    };
    assert!(validate(&|| true).unwrap_err().contains("rejected those credentials"));
    fetch.set(|_| Ok(FetchResponse::json(200, r#"{"data":[{"id":"unsupported-model"}]}"#)));
    assert!(validate(&|| true).unwrap_err().contains("no supported chat models"));
    fetch.set(|_| Ok(FetchResponse::json(200, r#"{"data":[{"id":"model-a"}]}"#)));
    assert!(validate(&|| false).unwrap_err().contains("no longer active"));
    assert_eq!(*writes.borrow(), 0);
}

//! port-of: renderer/shared/provider-deployment.test.ts

use aiden_feature_models::format::provider_deployment_label;
use aiden_provider_prefs::helpers::{
    is_local_provider_deployment, is_loopback_provider_base_url, resolve_provider_deployment,
};

/// ts: resolves explicit deployment over hostname
#[test]
fn resolves_explicit_deployment_over_hostname() {
    assert_eq!(resolve_provider_deployment(Some("local"), Some("https://model-server.example/v1")), "local");
    assert_eq!(resolve_provider_deployment(Some("hosted"), Some("http://127.0.0.1:1234/v1")), "hosted");
}

/// ts: infers local from loopback when deployment is unset
#[test]
fn infers_local_from_loopback_when_deployment_is_unset() {
    for base_url in ["http://127.0.0.1:9000/v1", "http://[::1]:9000/v1", "http://localhost:11434/v1"] {
        assert_eq!(resolve_provider_deployment(None, Some(base_url)), "local", "{base_url}");
    }
}

/// ts: infers hosted for remote and non-loopback hosts
#[test]
fn infers_hosted_for_remote_and_non_loopback_hosts() {
    assert_eq!(resolve_provider_deployment(None, Some("https://model-server.example/v1")), "hosted");
    assert_eq!(resolve_provider_deployment(None, Some("https://127.models.example/v1")), "hosted");
    assert!(!is_loopback_provider_base_url(Some("https://127.models.example/v1")));
    assert!(!is_local_provider_deployment(None, Some("https://api.openai.com/v1")));
}

/// ts: the picker tag and its spoken description agree on where a model runs
#[test]
fn the_picker_tag_and_its_spoken_description_agree_on_where_a_model_runs() {
    assert_eq!(provider_deployment_label("openai", false), ("Hosted", "Deployment hosted"));
    assert_eq!(provider_deployment_label("custom:ollama", true), ("Local", "Deployment local"));
    // An agent harness runs on this computer but is not a local model; it reads in the same form.
    assert_eq!(provider_deployment_label("antigravity", true), ("Agent", "Deployment agent on this computer"));
    assert_eq!(provider_deployment_label("antigravity", false), ("Agent", "Deployment agent on this computer"));
}

//! port-of: main/services/web-search-rollout.test.ts

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_web::search::core::{CaughtError, WebSearchError, WebSearchRequest, WebSearchResult, WebSearchResultSet};
use aiden_web::search::registry::{
    CredentialMode, ProviderReadiness, RouteEntry, Selection, WebSearchSettings, fresh_web_search_settings,
};
use aiden_web::search::rollout::{
    WebSearchRolloutMutation, WebSearchRolloutPolicy, assert_web_search_rollout_mutation_allowed,
    pin_web_search_rollout_policy, resolve_web_search_rollout_policy, web_search_provider_visible,
    web_search_provider_zoo_enabled, web_search_rollout_mutation_allowed, web_search_settings_for_rollout,
    web_search_visible_provider_ids,
};
use aiden_web::search::{AdapterFor, AdapterRequest, SearchAdapter, WebSearchService};

const QUERY: &str = "current Aiden documentation";
const EXA_KEY: &str = "exa-key-for-rollout-test";

fn evidence(provider_id: &str) -> WebSearchResultSet {
    WebSearchResultSet {
        provider_id: provider_id.to_owned(),
        results: vec![WebSearchResult {
            title: "Evidence".to_owned(),
            url: "https://example.test/result".to_owned(),
            text: "Evidence".to_owned(),
        }],
    }
}

struct RecordingAdapter {
    provider_id: &'static str,
    calls: Arc<AtomicUsize>,
    fail: bool,
    observed: Option<Arc<std::sync::Mutex<Option<String>>>>,
    observed_mode: Option<Arc<std::sync::Mutex<Option<CredentialMode>>>>,
}

impl SearchAdapter for RecordingAdapter {
    fn search(&self, request: &AdapterRequest) -> Result<WebSearchResultSet, CaughtError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(observed) = &self.observed {
            *observed.lock().unwrap() = request.credential.clone();
        }
        if let Some(mode) = &self.observed_mode {
            *mode.lock().unwrap() = Some(request.credential_mode);
        }
        if self.fail {
            return Err(CaughtError::Search(WebSearchError {
                kind: "transient",
                provider_id: Some(self.provider_id.to_owned()),
                retryable: true,
                message: "transient",
            }));
        }
        Ok(evidence(self.provider_id))
    }
}

fn settings(selection: Selection) -> WebSearchSettings {
    let mut settings = fresh_web_search_settings();
    settings.selection = selection;
    settings.provider_config = vec![("perplexity".to_owned(), Default::default())];
    settings
}

fn rollback() -> WebSearchRolloutPolicy {
    resolve_web_search_rollout_policy(&HashMap::from([(
        "AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED".to_owned(),
        "0".to_owned(),
    )]))
}

fn no_keys() -> aiden_web::search::Credentials {
    aiden_web::search::Credentials {
        get_credential: Arc::new(|_| None),
        get_credential_pool: None,
        resolve_existing_auth: None,
    }
}

fn request() -> WebSearchRequest {
    WebSearchRequest { query: QUERY.to_owned(), num_results: 5 }
}

/// ts: the provider-zoo rollout is default-on and exact-zero reversible
#[test]
fn the_provider_zoo_rollout_is_default_on_and_exact_zero_reversible() {
    assert!(web_search_provider_zoo_enabled(&|_| None));
    assert!(web_search_provider_zoo_enabled(&|_| Some("1".to_owned())));
    assert!(!web_search_provider_zoo_enabled(&|_| Some(" 0 ".to_owned())));
    assert!(web_search_provider_zoo_enabled(&|_| Some("false".to_owned())));
    assert_eq!(web_search_visible_provider_ids(rollback()), vec!["exa"]);
    assert_eq!(rollback().mode.as_str(), "exa-baseline");
}

/// ts: rollback fences hidden route/config mutations but permits the global switch and Exa key
#[test]
fn rollback_fences_hidden_route_config_mutations_but_permits_the_global_switch_and_exa_key() {
    let baseline = rollback();
    assert!(web_search_rollout_mutation_allowed(WebSearchRolloutMutation::SetEnabled, None, baseline));
    assert!(web_search_rollout_mutation_allowed(WebSearchRolloutMutation::SetCredential, Some("exa"), baseline));
    assert!(!web_search_rollout_mutation_allowed(
        WebSearchRolloutMutation::SetCredential,
        Some("perplexity"),
        baseline
    ));
    for mutation in [
        WebSearchRolloutMutation::SetSelection,
        WebSearchRolloutMutation::SetAutomaticRoute,
        WebSearchRolloutMutation::SetProviderConfig,
        WebSearchRolloutMutation::ExistingAuth,
    ] {
        assert!(!web_search_rollout_mutation_allowed(mutation, None, baseline));
        let error = assert_web_search_rollout_mutation_allowed(mutation, None, baseline).unwrap_err();
        assert!(error.contains("provider-zoo rollback is active"), "{error}");
    }
    assert!(web_search_rollout_mutation_allowed(
        WebSearchRolloutMutation::SetSelection,
        None,
        WebSearchRolloutPolicy::new(true)
    ));
}

/// ts: rollback projects a fixed anonymous Exa route without mutating durable provider state
#[test]
fn rollback_projects_a_fixed_anonymous_exa_route_without_mutating_durable_provider_state() {
    let durable = settings(Selection::Automatic {
        route: vec![
            RouteEntry::new("perplexity", CredentialMode::ApiKey),
            RouteEntry::new("tavily", CredentialMode::ApiKey),
        ],
        fallback_on: vec!["quota".to_owned()],
    });
    let before = durable.clone();
    let projected = web_search_settings_for_rollout(&durable, rollback());

    assert_eq!(
        projected.selection,
        Selection::Fixed { provider_id: "exa".to_owned(), credential_mode: CredentialMode::Anonymous }
    );
    assert_eq!(projected.provider_config, durable.provider_config);
    assert_eq!(durable, before);
    assert_ne!(projected, durable);
}

/// ts: rollback retains keyed Exa only when the durable route explicitly selected it
#[test]
fn rollback_retains_keyed_exa_only_when_the_durable_route_explicitly_selected_it() {
    let projected = web_search_settings_for_rollout(
        &settings(Selection::Automatic {
            route: vec![
                RouteEntry::new("exa", CredentialMode::ApiKey),
                RouteEntry::new("perplexity", CredentialMode::ApiKey),
            ],
            fallback_on: vec!["quota".to_owned()],
        }),
        rollback(),
    );
    assert_eq!(
        projected.selection,
        Selection::Fixed { provider_id: "exa".to_owned(), credential_mode: CredentialMode::ApiKey }
    );
}

/// ts: rollback never wakes a dormant Exa key or invokes a paid route
#[test]
fn rollback_never_wakes_a_dormant_exa_key_or_invokes_a_paid_route() {
    let exa_calls = Arc::new(AtomicUsize::new(0));
    let paid_calls = Arc::new(AtomicUsize::new(0));
    let credential_reads = Arc::new(AtomicUsize::new(0));
    let mode = Arc::new(std::sync::Mutex::new(None));
    // Overwritten with the request's credential when Exa runs; an anonymous route sends none.
    let credential = Arc::new(std::sync::Mutex::new(Some("<exa not called>".to_owned())));
    let adapters: AdapterFor = {
        let credential = Arc::clone(&credential);
        let exa_calls = Arc::clone(&exa_calls);
        let paid_calls = Arc::clone(&paid_calls);
        let mode = Arc::clone(&mode);
        Arc::new(move |entry: &RouteEntry| {
            if entry.provider_id == "exa" && entry.credential_mode == CredentialMode::Anonymous {
                Some(Arc::new(RecordingAdapter {
                    provider_id: "exa",
                    calls: Arc::clone(&exa_calls),
                    fail: false,
                    observed: Some(Arc::clone(&credential)),
                    observed_mode: Some(Arc::clone(&mode)),
                }) as Arc<dyn SearchAdapter>)
            } else if entry.provider_id == "perplexity" {
                Some(Arc::new(RecordingAdapter {
                    provider_id: "perplexity",
                    calls: Arc::clone(&paid_calls),
                    fail: true,
                    observed: None,
                    observed_mode: None,
                }) as Arc<dyn SearchAdapter>)
            } else {
                None
            }
        })
    };
    let service =
        WebSearchService::new(adapters).with_rollout(rollback()).with_credentials(aiden_web::search::Credentials {
            get_credential: {
                let reads = Arc::clone(&credential_reads);
                Arc::new(move |provider_id: &str| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    Some(if provider_id == "exa" { EXA_KEY } else { "perplexity-key" }.to_owned())
                })
            },
            get_credential_pool: None,
            resolve_existing_auth: None,
        });
    let settings =
        settings(Selection::Fixed { provider_id: "perplexity".to_owned(), credential_mode: CredentialMode::ApiKey });
    let prepared = service.prepare(&settings, &|_| ProviderReadiness::default()).unwrap();
    let result = service.execute(&prepared, &request(), None).unwrap();
    assert_eq!(result.provider_id, "exa");
    assert_eq!(exa_calls.load(Ordering::SeqCst), 1);
    assert_eq!(paid_calls.load(Ordering::SeqCst), 0);
    assert_eq!(credential_reads.load(Ordering::SeqCst), 0);
    assert_eq!(*mode.lock().unwrap(), Some(CredentialMode::Anonymous));
    assert_eq!(*credential.lock().unwrap(), None);
}

/// ts: rollback sends an explicitly keyed Exa route through Exa and preserves that mode
#[test]
fn rollback_sends_an_explicitly_keyed_exa_route_through_exa_and_preserves_that_mode() {
    let observed = Arc::new(std::sync::Mutex::new(None));
    let exa_calls = Arc::new(AtomicUsize::new(0));
    let adapters: AdapterFor = {
        let observed = Arc::clone(&observed);
        let exa_calls = Arc::clone(&exa_calls);
        Arc::new(move |entry: &RouteEntry| {
            (entry.provider_id == "exa").then(|| {
                Arc::new(RecordingAdapter {
                    provider_id: "exa",
                    calls: Arc::clone(&exa_calls),
                    fail: false,
                    observed: Some(Arc::clone(&observed)),
                    observed_mode: None,
                }) as Arc<dyn SearchAdapter>
            })
        })
    };
    let service =
        WebSearchService::new(adapters).with_rollout(rollback()).with_credentials(aiden_web::search::Credentials {
            get_credential: Arc::new(|provider| (provider == "exa").then(|| EXA_KEY.to_owned())),
            get_credential_pool: None,
            resolve_existing_auth: None,
        });
    let settings =
        settings(Selection::Fixed { provider_id: "exa".to_owned(), credential_mode: CredentialMode::ApiKey });
    let prepared = service.prepare(&settings, &|_| ProviderReadiness::default()).unwrap();
    assert_eq!(prepared.route.mode, "fixed");
    assert_eq!(prepared.route.route, vec![RouteEntry::new("exa", CredentialMode::ApiKey)]);
    assert!(prepared.route.fallback_on.is_empty());
    assert_eq!(service.execute(&prepared, &request(), None).unwrap().provider_id, "exa");
    assert_eq!(*observed.lock().unwrap(), Some(EXA_KEY.to_owned()));
}

/// ts: rollback fails closed when Exa has no usable adapter
#[test]
fn rollback_fails_closed_when_exa_has_no_usable_adapter() {
    let service =
        WebSearchService::new(Arc::new(|_: &RouteEntry| None)).with_rollout(rollback()).with_credentials(no_keys());
    let settings =
        settings(Selection::Fixed { provider_id: "tavily".to_owned(), credential_mode: CredentialMode::ApiKey });

    let prepared = service.prepare(&settings, &|_| ProviderReadiness::default()).unwrap();
    assert!(!prepared.has_runnable_attempt());
    let availability = service.availability(&settings, &|_| ProviderReadiness::default());
    assert!(!availability.ready);
    assert_eq!(availability.route.len(), 1);
    assert_eq!(availability.route[0].provider_id, "exa");
    assert!(!availability.route[0].ready);
    assert_eq!(availability.route[0].configuration_status, aiden_web::search::registry::ConfigurationStatus::Invalid);
    let error = service.execute(&prepared, &request(), None).unwrap_err();
    assert_eq!(error.kind, "unavailable");
    assert_eq!(error.provider_id.as_deref(), Some("exa"));
}

/// ts: a resolved startup policy remains unchanged when the caller environment later changes
#[test]
fn a_resolved_startup_policy_remains_unchanged_when_the_caller_environment_later_changes() {
    let mut environment = HashMap::from([("AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED".to_owned(), "0".to_owned())]);
    let policy = resolve_web_search_rollout_policy(&environment);
    environment.insert("AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED".to_owned(), "1".to_owned());
    assert!(!policy.provider_zoo_enabled);
    assert_eq!(policy.mode.as_str(), "exa-baseline");
}

/// ts: service rollout policy is pinned before a generation can observe it
#[test]
fn service_rollout_policy_is_pinned_before_a_generation_can_observe_it() {
    let mutable = rollback();
    let service = WebSearchService::new(Arc::new(|_: &RouteEntry| None)).with_rollout(mutable);
    // The service copied the policy; a later local change cannot widen it.
    let widened = WebSearchRolloutPolicy::new(true);
    let settings =
        settings(Selection::Fixed { provider_id: "tavily".to_owned(), credential_mode: CredentialMode::ApiKey });
    let prepared = service.prepare(&settings, &|_| ProviderReadiness::default()).unwrap();
    assert_eq!(prepared.route.route[0].provider_id, "exa");
    assert!(pin_web_search_rollout_policy(widened).provider_zoo_enabled);
    assert!(web_search_provider_visible("exa", mutable));
    assert!(!web_search_provider_visible("tavily", mutable));
}

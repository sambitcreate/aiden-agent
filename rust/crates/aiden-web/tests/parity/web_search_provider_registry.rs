//! port-of: main/services/web-search-provider-registry.test.ts
//!
//! The release-map cases. The streaming-body cleanup cases (watchdog timing around
//! `readBoundedWebSearchResponse`) have no Rust equivalent: the ureq transport reads the body to
//! the declared bound before parsing, so there is no in-flight body to cancel; the bound itself
//! is covered by the adapter byte-bound cases.

use std::collections::BTreeSet;

use aiden_web::search::adapters::{JSON_PROVIDERS, shipped_provider_ids, web_search_adapter_available};
use aiden_web::search::registry::{ReleaseState, WEB_SEARCH_PROVIDER_REGISTRY, web_search_provider_definition};

const SHIPPED: [&str; 17] = [
    "openai",
    "brave",
    "parallel-mcp",
    "tavily",
    "perplexity",
    "gemini",
    "exa",
    "parallel",
    "tinyfish",
    "search1api",
    "jina",
    "kagi",
    "ollama",
    "serper",
    "serpdive",
    "valyu",
    "xcrawl",
];

/// ts: release state is exactly the reviewed adapter-backed providers
#[test]
fn release_state_is_exactly_the_reviewed_adapter_backed_providers() {
    let shipped: BTreeSet<&str> = WEB_SEARCH_PROVIDER_REGISTRY
        .iter()
        .filter(|d| d.release_state == ReleaseState::Shipped)
        .map(|d| d.id)
        .collect();
    let expected: BTreeSet<&str> = SHIPPED.into_iter().collect();
    assert_eq!(shipped, expected);
    for provider_id in ["openai", "brave", "parallel-mcp", "tavily", "perplexity", "gemini"] {
        let definition = web_search_provider_definition(provider_id).unwrap();
        assert_eq!(definition.release_state, ReleaseState::Shipped);
        assert_eq!(definition.adapter_version, 1);
        assert_eq!(definition.fixed_origins.len(), 1, "{provider_id}");
    }
    assert_eq!(web_search_provider_definition("exa").unwrap().release_state, ReleaseState::Shipped);
    for provider_id in
        ["parallel", "tinyfish", "search1api", "jina", "kagi", "ollama", "serper", "serpdive", "valyu", "xcrawl"]
    {
        let definition = web_search_provider_definition(provider_id).unwrap();
        assert_eq!(definition.release_state, ReleaseState::Shipped, "{provider_id}");
        assert_eq!(definition.adapter_version, 1, "{provider_id}");
        assert!(definition.explicit_only, "{provider_id}");
        assert!(!definition.automatic_by_default, "{provider_id}");
    }
    assert_eq!(web_search_provider_definition("serpbase").unwrap().release_state, ReleaseState::Blocked);
}

/// ts: the main registry exposes only shipped adapter factories and keeps experimental routes closed
#[test]
fn the_main_registry_exposes_only_shipped_adapter_factories_and_keeps_experimental_routes_closed() {
    let available: BTreeSet<&str> = shipped_provider_ids().into_iter().collect();
    assert_eq!(available, SHIPPED.into_iter().collect());
    for provider_id in SHIPPED {
        assert!(web_search_adapter_available(provider_id), "{provider_id}");
        assert!(
            aiden_web::search::adapters::provider_adapter(provider_id).is_some(),
            "{provider_id} constructs without I/O"
        );
        assert!(JSON_PROVIDERS.iter().filter(|p| p.id == provider_id).count() <= 1);
    }
    for provider_id in ["anysearch", "brightdata", "duckduckgo", "firecrawl", "searxng", "serpbase"] {
        assert!(!web_search_adapter_available(provider_id), "{provider_id}");
        assert!(aiden_web::search::adapters::provider_adapter(provider_id).is_none(), "{provider_id}");
    }
}

/// ts: shipped adapter origins are fixed HTTPS origins with no query, fragment, or credentials
#[test]
fn shipped_adapter_origins_are_fixed_https_origins_with_no_query_fragment_or_credentials() {
    for provider_id in SHIPPED {
        let definition = web_search_provider_definition(provider_id).unwrap();
        for origin in definition.fixed_origins {
            let parsed = url::Url::parse(origin).unwrap();
            assert_eq!(parsed.scheme(), "https", "{provider_id}");
            assert_eq!(parsed.origin().ascii_serialization(), *origin, "{provider_id}");
            assert!(parsed.username().is_empty() && parsed.password().is_none(), "{provider_id}");
            assert!(parsed.query().is_none() && parsed.fragment().is_none(), "{provider_id}");
        }
        // Every JSON-transport endpoint stays on one of the definition's fixed origins.
        if let Some(provider) = JSON_PROVIDERS.iter().find(|p| p.id == provider_id) {
            let endpoint = url::Url::parse(provider.endpoint).unwrap();
            assert!(
                definition.fixed_origins.contains(&endpoint.origin().ascii_serialization().as_str()),
                "{provider_id}: {} is outside the registry origins",
                provider.endpoint
            );
        }
    }
}

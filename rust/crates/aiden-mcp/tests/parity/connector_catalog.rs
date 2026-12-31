//! port-of: renderer/shared/connector-catalog.test.ts

use std::collections::BTreeSet;

use aiden_mcp::catalog::{
    ConnectorSearchResult, McpPresetAuth, alias_hint, connector_catalog, filter_connector_catalog,
    get_connector_catalog_entry, is_self_hosted_connector_url, normalize_connector_url,
};
use url::Url;

fn search(text: &str) -> Vec<ConnectorSearchResult> {
    filter_connector_catalog(&connector_catalog(), text, "all")
}

fn ids_in(text: &str, category: &str) -> Vec<String> {
    filter_connector_catalog(&connector_catalog(), text, category).into_iter().map(|result| result.entry.id).collect()
}

fn ids(text: &str) -> Vec<String> {
    ids_in(text, "all")
}

fn scheme(url: &str) -> String {
    Url::parse(url).unwrap().scheme().to_owned()
}

/// ts: catalog entries are unique, documented, and reachable only over HTTPS, this device's loopback, or a Mac app's own server
#[test]
fn catalog_entries_are_unique_documented_and_reachable_only_over_https_loopback_or_a_mac_apps_own_server() {
    let mut seen = BTreeSet::new();
    for entry in connector_catalog() {
        let id = entry.id.as_str();
        assert!(
            !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
            "{id}"
        );
        assert!(seen.insert(id.to_owned()), "{id} is unique");
        assert!(!entry.name.is_empty() && !entry.tagline.is_empty() && !entry.category.is_empty(), "{id}");
        assert!(entry.vendor.starts_with("By "), "{id}");
        assert_eq!(scheme(&entry.docs_url), "https", "{id} documentation is HTTPS");
        if let Some(app) = &entry.mac_app {
            // A Mac app runs its own server from inside its bundle; it is downloaded from the vendor over HTTPS.
            assert_eq!(entry.auth.kind(), "none", "a Mac app's server never receives a credential");
            let bundle = app.bundle_name.strip_suffix(".app").unwrap();
            assert!(!bundle.is_empty() && !bundle.contains('/'));
            let server = app.server_path.strip_prefix("Contents/MacOS/").unwrap();
            assert!(!server.is_empty() && !server.contains('/'));
            assert_eq!(scheme(&app.download_url), "https");
            continue;
        }
        let url = Url::parse(entry.url.as_deref().unwrap()).unwrap();
        assert!(url.username().is_empty() && url.password().is_none(), "{id} carries no credentials in its URL");
        if entry.local {
            assert_eq!(url.scheme(), "http");
            assert_eq!(url.host_str(), Some("127.0.0.1"), "{id} stays on this device");
            assert_eq!(entry.auth.kind(), "none", "a local server never receives a credential");
        } else {
            assert_eq!(url.scheme(), "https", "{id} uses HTTPS");
            assert_ne!(entry.auth.kind(), "none", "{id} is a hosted service that needs a credential");
        }
        if let McpPresetAuth::ApiKey { key_help_url, .. } = &entry.auth {
            assert_eq!(scheme(key_help_url), "https");
        }
        if let Some(self_hosted) = &entry.self_hosted {
            assert!(!self_hosted.cloud_label.is_empty() && !self_hosted.self_hosted_label.is_empty(), "{id}");
            for link in [
                self_hosted.cloud_docs_url.as_deref(),
                self_hosted.self_hosted_docs_url.as_deref(),
                self_hosted.self_hosted_key_help_url.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                assert_eq!(scheme(link), "https", "{id} self-hosted link is HTTPS");
            }
        }
    }
}

/// ts: an unavailable connector explains why and names an alternative that can be set up
#[test]
fn an_unavailable_connector_explains_why_and_names_an_alternative_that_can_be_set_up() {
    let unavailable: Vec<_> = connector_catalog().into_iter().filter(|entry| !entry.is_available()).collect();
    assert_eq!(unavailable.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["figma"]);
    for entry in &unavailable {
        let availability = entry.availability.as_ref().unwrap();
        assert!(!availability.reason.is_empty());
        let alternative = get_connector_catalog_entry(availability.alternative_id.as_deref().unwrap()).unwrap();
        assert!(alternative.is_available(), "{} points at a usable alternative", entry.id);
    }
    let figma = get_connector_catalog_entry("figma").unwrap().availability.unwrap();
    assert_eq!(figma.alternative_id.as_deref(), Some("figma-desktop"));
}

/// ts: searching for an app Composio reaches finds the Composio card with a hint
#[test]
fn searching_for_an_app_composio_reaches_finds_the_composio_card_with_a_hint() {
    for app in ["Gmail", "google calendar", "Google Drive", "slack", "Teams", "outlook", "Zoom", "shopify"] {
        let results = search(app);
        let composio = results.iter().find(|result| result.entry.id == "composio");
        let composio = composio.unwrap_or_else(|| panic!("{app} finds Composio"));
        assert!(composio.matched_alias.is_some(), "{app} matched through an alias");
        assert!(alias_hint(&composio.entry.id).unwrap().contains("500+ apps through Composio"));
    }
}

/// ts: a match on the card itself carries no alias hint, and category filters apply
#[test]
fn a_match_on_the_card_itself_carries_no_alias_hint_and_category_filters_apply() {
    let composio = search("composio").remove(0);
    assert_eq!(composio.entry.id, "composio");
    assert_eq!(composio.matched_alias, None);
    assert_eq!(ids("jira"), ["atlassian-rovo"]);
    assert!(ids("figma").contains(&"figma-desktop".to_owned()));
    assert!(ids_in("gmail", "Developer Tools").is_empty());
    let developer = ids_in("", "Developer Tools");
    assert!(developer.iter().all(|id| get_connector_catalog_entry(id).unwrap().category == "Developer Tools"));
    assert_eq!(ids("").len(), connector_catalog().len());
    assert!(ids("no such connector anywhere").is_empty());
}

/// ts: a connector served by a Mac app is offered only where main reports Mac app connectors
#[test]
fn a_connector_served_by_a_mac_app_is_offered_only_where_main_reports_mac_app_connectors() {
    let imcp = get_connector_catalog_entry("imcp").unwrap();
    assert!(imcp.is_offered(true));
    assert!(!imcp.is_offered(false));
    // Every other connector is offered everywhere.
    for entry in connector_catalog().iter().filter(|entry| entry.id != "imcp") {
        assert!(entry.is_offered(false), "{}", entry.id);
    }
}

/// ts: Umami Analytics is cataloged under Data & Analytics with Cloud and Self-hosted URL helpers
/// rust-only
#[test]
fn umami_analytics_is_cataloged_under_data_and_analytics_with_cloud_and_self_hosted_url_helpers() {
    let umami = get_connector_catalog_entry("umami").expect("umami in catalog");
    assert!(umami.mac_app.is_none());
    assert_eq!(umami.name, "Umami Analytics");
    assert_eq!(umami.category, "Data & Analytics");
    assert_eq!(umami.url.as_deref(), Some("https://cloud.umami.is/mcp"));
    match &umami.auth {
        McpPresetAuth::ApiKey { header_name, header_value_prefix, .. } => {
            assert_eq!(header_name, "Authorization");
            assert_eq!(header_value_prefix.as_deref(), Some("Bearer "));
        }
        other => panic!("expected apiKey auth, got {other:?}"),
    }
    assert!(umami.self_hosted.is_some());
    assert!(ids("umami").contains(&"umami".to_owned()));
    assert!(ids_in("web analytics", "Data & Analytics").contains(&"umami".to_owned()));

    assert!(!is_self_hosted_connector_url(&umami, Some("https://cloud.umami.is/mcp")));
    assert!(!is_self_hosted_connector_url(&umami, None));
    assert!(is_self_hosted_connector_url(&umami, Some("https://analytics.example.com/mcp")));
    assert!(is_self_hosted_connector_url(&umami, Some("http://localhost:3000/mcp")));

    assert_eq!(
        normalize_connector_url("https://analytics.example.com", Some("/mcp")),
        "https://analytics.example.com/mcp"
    );
    assert_eq!(
        normalize_connector_url("  https://analytics.example.com/  ", Some("/mcp")),
        "https://analytics.example.com/mcp"
    );
    assert_eq!(
        normalize_connector_url("https://analytics.example.com/mcp", Some("/mcp")),
        "https://analytics.example.com/mcp"
    );
    assert_eq!(
        normalize_connector_url("https://analytics.example.com/umami/mcp", Some("/mcp")),
        "https://analytics.example.com/umami/mcp"
    );
    assert_eq!(normalize_connector_url("http://localhost:3000", Some("/mcp")), "http://localhost:3000/mcp");
    assert_eq!(normalize_connector_url("not a url", Some("/mcp")), "not a url");
}

/// ts: searching for a Mac app iMCP reaches finds the iMCP card with its hint
#[test]
fn searching_for_a_mac_app_imcp_reaches_finds_the_imcp_card_with_its_hint() {
    for app in ["iMessage", "messages", "reminders", "Apple Notes", "voice memos"] {
        let results = search(app);
        let imcp = results.iter().find(|result| result.entry.id == "imcp");
        assert!(imcp.is_some_and(|result| result.matched_alias.is_some()), "{app} finds iMCP through an alias");
        assert!(alias_hint("imcp").unwrap().contains("through iMCP"));
    }
    assert_eq!(ids("imcp"), ["imcp"]);
}

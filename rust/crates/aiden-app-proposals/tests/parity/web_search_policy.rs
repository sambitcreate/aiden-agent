//! `web-search-remote-policy.ts`: nothing a phone approves may reach a custom search address.

use aiden_app_proposals::web_search_proposal_uses_custom_endpoint;
use aiden_json::{Value, json};
use aiden_web::search::registry::normalize_web_search_settings;

fn uses(payload: Value, selection: Value, config: Value) -> bool {
    let settings = json!({ "version": 2, "enabled": true, "selection": selection, "providerConfig": config });
    web_search_proposal_uses_custom_endpoint(&payload, &normalize_web_search_settings(&settings).unwrap())
}

#[test]
fn a_custom_address_keeps_the_card_on_the_computer() {
    let plain = || json!({ "mode": "fixed", "providerId": "exa", "credentialMode": "api-key" });
    let custom = || json!({ "searxng": { "endpoint": "https://search.example.com" } });
    let searxng = || json!({ "mode": "fixed", "providerId": "searxng", "credentialMode": "endpoint" });
    assert!(!uses(json!({ "enabled": true }), plain(), json!({})));
    assert!(!uses(json!({ "providerId": "exa" }), plain(), custom()), "an unused address does not count");
    assert!(uses(json!("text"), plain(), json!({})));
    assert!(uses(json!({ "endpoint": "https://x.example" }), plain(), json!({})));
    assert!(uses(json!({ "providerId": "searxng" }), plain(), custom()));
    assert!(uses(json!({ "enabled": true }), searxng(), custom()), "turning search on uses the active route");
    assert!(uses(json!({ "providerId": "exa", "enabled": true }), searxng(), custom()));
    assert!(!uses(json!({ "providerId": "exa", "enabled": true, "setActiveProvider": true }), searxng(), custom()));
}

//! Rust-only checks with no TS counterpart: the manual catalog refresh (AGENTS.md: catalogs
//! are manual-only, once per click, never on render) and the custom endpoint editor's focus.

use aiden_feature_providers::dialogs::{EDITOR_DIALOG, EDITOR_NAME};
use aiden_feature_providers::fake::FakeProvidersHost;
use aiden_feature_providers::page::{ADD_CUSTOM_KEY, ADVANCED_KEY, UPDATE_CATALOGS_KEY};
use aiden_feature_providers::{CatalogUpdate, ProvidersReply, ProvidersRequest};

use crate::{click, has_text, mount};

fn catalog_requests(s: &FakeProvidersHost) -> usize {
    s.count(|r| matches!(r, ProvidersRequest::UpdateCatalogs))
}

#[test]
fn update_model_catalogs_sends_one_request_per_click_and_none_on_render() {
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, ADVANCED_KEY);
    for _ in 0..3 {
        h.update(|_, _| {});
        h.settle();
    }
    assert_eq!(catalog_requests(h.state()), 0, "rendering never refreshes catalogs");
    assert!(h.state().requests.is_empty(), "rendering sends nothing");

    click(&mut h, UPDATE_CATALOGS_KEY);
    assert_eq!(catalog_requests(h.state()), 1);
    assert!(h.by_role("button", "Updating…").is_some());
    click(&mut h, UPDATE_CATALOGS_KEY);
    assert_eq!(catalog_requests(h.state()), 1, "a click while updating sends nothing");

    h.update(|s, tx| {
        s.respond(ProvidersReply::Catalogs(Ok(CatalogUpdate { inventory_ok: true, models_dev_ok: false })), tx)
    });
    h.settle();
    assert!(has_text(&h, "Provider inventory updated; model details kept cached data."));
    click(&mut h, UPDATE_CATALOGS_KEY);
    assert_eq!(catalog_requests(h.state()), 2, "the next click refreshes once more");
    h.update(|s, tx| s.respond(ProvidersReply::Catalogs(Err(String::new())), tx));
    h.settle();
    assert!(has_text(&h, "Catalog update failed; cached data is still available."));
}

#[test]
fn the_custom_endpoint_editor_focuses_its_name_and_returns_focus_to_its_opener() {
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, ADVANCED_KEY);
    click(&mut h, ADD_CUSTOM_KEY);
    assert!(h.by_role("dialog", "Configure Custom Provider").is_some() || has_text(&h, "Configure Custom Provider"));
    assert!(h.focused().is_some_and(|k| k.ends_with(EDITOR_NAME)), "{:?}", h.focused());
    assert!(h.state().requests.is_empty(), "opening the editor discovers nothing");
    h.press("Tab");
    assert!(h.focused().is_some_and(|k| !k.ends_with(EDITOR_NAME)), "Tab leaves the name field");
    click(&mut h, &format!("{EDITOR_DIALOG}-cancel"));
    assert!(h.state().ui.editor.is_none());
    assert!(h.focused().is_some_and(|k| k.ends_with(ADD_CUSTOM_KEY)), "{:?}", h.focused());
}

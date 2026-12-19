//! port-of: renderer/components/settings/providers-catalog-update.test.tsx

use aiden_feature_providers::fake::FakeProvidersHost;
use aiden_feature_providers::page::{ADVANCED_KEY, UPDATE_CATALOGS_KEY};
use aiden_feature_providers::{CatalogUpdate, ProvidersReply, ProvidersRequest};
use aiden_rune_test::Harness;

use crate::{click, mount, text_in};

const ROW: &str = "providers-model-catalog";

fn open() -> Harness<FakeProvidersHost> {
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, ADVANCED_KEY);
    assert!(h.by_role("group", "Model catalog").expect("Model catalog row").key().ends_with(ROW));
    h
}

fn updates(h: &Harness<FakeProvidersHost>) -> usize {
    h.state().count(|request| matches!(request, ProvidersRequest::UpdateCatalogs))
}

fn update(h: &mut Harness<FakeProvidersHost>, reply: Result<CatalogUpdate, String>) {
    assert_eq!(h.by_key(UPDATE_CATALOGS_KEY).unwrap().name(), Some("Update model catalogs"));
    click(h, UPDATE_CATALOGS_KEY);
    h.update(|s, tx| s.respond(ProvidersReply::Catalogs(reply), tx));
    h.settle();
}

/// ts: catalogs update only when the person asks, and the row reports the result
#[test]
fn catalogs_update_only_when_the_person_asks_and_the_row_reports_the_result() {
    let mut h = open();
    assert!(text_in(&h, ROW).contains("Model details: bundled snapshot"), "{}", text_in(&h, ROW));
    assert_eq!(updates(&h), 0);
    update(&mut h, Ok(CatalogUpdate { inventory_ok: true, models_dev_ok: true }));
    assert!(text_in(&h, ROW).contains("Provider inventory and model details are up to date."), "{}", text_in(&h, ROW));
    assert_eq!(updates(&h), 1);
}

/// ts: a partial update says which half kept its cached data
#[test]
fn a_partial_update_says_which_half_kept_its_cached_data() {
    let mut h = open();
    update(&mut h, Ok(CatalogUpdate { inventory_ok: false, models_dev_ok: true }));
    assert!(
        text_in(&h, ROW).contains("Provider inventory kept cached data; model details updated."),
        "{}",
        text_in(&h, ROW)
    );
}

/// ts: a failed update says cached data is still available
#[test]
fn a_failed_update_says_cached_data_is_still_available() {
    let mut h = open();
    update(&mut h, Err("Offline".to_owned()));
    assert!(
        text_in(&h, ROW).contains("Catalog update failed; cached data is still available."),
        "{}",
        text_in(&h, ROW)
    );
}

/// ts: the row says what the update contacts and sends, and the hint what the data changes
#[test]
fn the_row_says_what_the_update_contacts_and_sends_and_the_hint_what_the_data_changes() {
    let mut h = open();
    let row = text_in(&h, ROW);
    // What leaves the device stays readable without opening anything.
    assert!(row.contains("contacts built-in catalog services and models.dev"));
    assert!(row.contains("sends no prompts, chats or device identifier"));
    // A provider's own catalog service can use that provider's sign-in, so keys are not ruled out.
    assert!(row.contains("may use your sign-in for that provider; models.dev gets no credentials"));
    let hint = h.by_role("button", "About model catalogs").expect("catalog hint");
    h.click_node(&hint);
    h.settle();
    let tooltip = h.all_by_role("tooltip").pop().expect("tooltip");
    assert!(text_in(&h, tooltip.key()).contains("display details only, never which models can run"));
}

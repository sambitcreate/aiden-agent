//! An inventory lease that is lost while the Bot's access is saved.

use super::*;

/// rust-only: a lost inventory lease found inside the real store's commit stays a lost lease, so the save is retried
#[test]
fn a_lost_lease_inside_the_stores_commit_stays_a_lost_lease() {
    use aiden_bots::application_service::BotCapabilityStoreAppPort;
    use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions};

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || dir.clone())));
    store.initialize().unwrap();
    let port = BotCapabilityStoreAppPort::new(store);
    let catalog = AppFixture::new(vec![], false, false).st.lock().unwrap().build_catalog(false).catalog;
    let access = |model: Option<&str>| AppBotAccessUpdate {
        access_mode: "full".into(),
        catalog_revision: catalog.revision.clone(),
        confirmed_foreground: Some(true),
        web_search_enabled: None,
        provider_id: model.map(|_| catalog.providers[0].id.clone()),
        model_id: model.map(str::to_owned),
        custom: None,
        vision_model: None,
    };
    let calls = AtomicUsize::new(0);
    let lost = || {
        calls.fetch_add(1, Ordering::SeqCst);
        Err(BotApplicationError::InventoryLeaseInvalid("The inventory changed.".into()))
    };
    let refused = port.create_bot_policy("bot:ada", &catalog, &access(None), None, None, &lost).unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the store runs the fence: {refused:?}");
    assert!(matches!(refused, BotApplicationError::InventoryLeaseInvalid(_)), "{refused:?}");
    assert!(port.get_bot_policy("bot:ada").is_err(), "nothing was saved");

    // Without a snapshot a chosen model cannot be bound, so it is refused, never dropped.
    let unbound = port
        .create_bot_policy("bot:ada", &catalog, &access(Some(&catalog.providers[0].models[0].id)), None, None, &|| {
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(unbound, BotApplicationError::CapabilityUnavailable(_)), "{unbound:?}");
    assert!(port.get_bot_policy("bot:ada").is_err());
}

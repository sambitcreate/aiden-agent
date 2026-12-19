//! port-of: renderer/lib/google-provider-migration.test.ts

use std::collections::BTreeMap;

use aiden_provider_prefs::google_provider_migration::{SelectedProviderStorage, migrate_google_provider_preferences};

struct MemoryStorage(Option<String>);

impl SelectedProviderStorage for MemoryStorage {
    fn selected_provider(&self) -> Result<Option<String>, String> {
        Ok(self.0.clone())
    }
    fn set_selected_provider(&mut self, provider_id: &str) -> Result<(), String> {
        self.0 = Some(provider_id.to_owned());
        Ok(())
    }
}

fn selected(id: &str) -> MemoryStorage {
    MemoryStorage(Some(id.to_owned()))
}

fn aliases(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries.iter().map(|(from, to)| ((*from).to_owned(), (*to).to_owned())).collect()
}

/// ts: migrates the selected Google identity idempotently
#[test]
fn migrates_the_selected_google_identity_idempotently() {
    let mut storage = selected("gemini");
    assert!(migrate_google_provider_preferences(&mut storage, &aliases(&[])));
    assert_eq!(storage.0.as_deref(), Some("google"));
    assert!(!migrate_google_provider_preferences(&mut storage, &aliases(&[])));
}

/// ts: an absent or current selection is left alone
#[test]
fn an_absent_or_current_selection_is_left_alone() {
    let mut empty = MemoryStorage(None);
    assert!(!migrate_google_provider_preferences(&mut empty, &aliases(&[])));
    assert_eq!(empty.0, None);

    let mut current = selected("openai");
    assert!(!migrate_google_provider_preferences(&mut current, &aliases(&[])));
    assert_eq!(current.0.as_deref(), Some("openai"));
}

/// ts: storage denial does not block startup
#[test]
fn storage_denial_does_not_block_startup() {
    struct Denied;
    impl SelectedProviderStorage for Denied {
        fn selected_provider(&self) -> Result<Option<String>, String> {
            Err("denied".into())
        }
        fn set_selected_provider(&mut self, _: &str) -> Result<(), String> {
            Err("denied".into())
        }
    }
    assert!(!migrate_google_provider_preferences(&mut Denied, &aliases(&[])));
}

/// ts: migrates legacy Moonshot selections into Pi's moonshotai provider
#[test]
fn migrates_legacy_moonshot_selections_into_pis_moonshotai_provider() {
    let mut storage = selected("moonshot");
    assert!(migrate_google_provider_preferences(&mut storage, &aliases(&[])));
    assert_eq!(storage.0.as_deref(), Some("moonshotai"));
}

/// ts: moves an edited legacy-provider selection into its reserved custom identity
#[test]
fn moves_an_edited_legacy_provider_selection_into_its_reserved_custom_identity() {
    let mut storage = selected("openai");
    assert!(migrate_google_provider_preferences(&mut storage, &aliases(&[("openai", "custom:openai-legacy")])));
    assert_eq!(storage.0.as_deref(), Some("custom:openai-legacy"));
}

/// ts: keeps the local selection through onboarding ID aliases
#[test]
fn keeps_the_local_selection_through_onboarding_id_aliases() {
    let map = aliases(&[("custom:onboarding-lmstudio", "custom:lmstudio")]);
    let mut storage = selected("custom:onboarding-lmstudio");
    assert!(migrate_google_provider_preferences(&mut storage, &map));
    assert_eq!(storage.0.as_deref(), Some("custom:lmstudio"));
    assert!(!migrate_google_provider_preferences(&mut storage, &map));
}

/// ts: Azure selections migrate while custom aliases retain ownership
#[test]
fn azure_selections_migrate_while_custom_aliases_retain_ownership() {
    for (map, target) in
        [(aliases(&[]), "azure"), (aliases(&[("azure-openai-responses", "custom:azure")]), "custom:azure")]
    {
        let mut storage = selected("azure-openai-responses");
        assert!(migrate_google_provider_preferences(&mut storage, &map));
        assert_eq!(storage.0.as_deref(), Some(target));
        assert!(!migrate_google_provider_preferences(&mut storage, &map));
    }
}

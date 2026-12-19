//! `renderer/lib/google-provider-migration.ts`: re-homes the remembered provider selection.

use std::collections::BTreeMap;

use aiden_shared::google_provider::migrate_legacy_pi_provider_id;

/// Where the selected provider is remembered. Either call may be denied.
pub trait SelectedProviderStorage {
    /// The remembered provider id.
    ///
    /// # Errors
    /// The storage refused the read.
    fn selected_provider(&self) -> Result<Option<String>, String>;
    /// Remembers `provider_id`.
    ///
    /// # Errors
    /// The storage refused the write.
    fn set_selected_provider(&mut self, provider_id: &str) -> Result<(), String>;
}

/// `migrateGoogleProviderPreferences`: run before anything reads the remembered provider, and
/// again with the providers' `legacyIds`. Safe to repeat on every launch. Returns whether the
/// selection moved; a denied storage never blocks startup.
pub fn migrate_google_provider_preferences(
    storage: &mut dyn SelectedProviderStorage,
    aliases: &BTreeMap<String, String>,
) -> bool {
    let Ok(Some(selected)) = storage.selected_provider() else { return false };
    if selected.is_empty() {
        return false;
    }
    let migrated = match aliases.get(&selected) {
        Some(target) => target.clone(),
        None => migrate_legacy_pi_provider_id(Some(&selected)).unwrap_or_default().to_owned(),
    };
    !migrated.is_empty() && migrated != selected && storage.set_selected_provider(&migrated).is_ok()
}

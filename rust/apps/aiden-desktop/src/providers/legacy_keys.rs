//! The API keys that versions before Pi's credential store kept move into it
//! (`main/services/legacy-pi-credential-migration.ts`, `ProviderRegistry.migrateLegacyApiKeys`).
//!
//! It reads and writes the encrypted stores, so it runs on its own thread: at launch, and again at a
//! later provider list while a run could not finish. A key Pi's store already holds always wins.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_json::Value;
use aiden_providers::legacy_migration::{
    LEGACY_API_KEY_PROVIDER_IDS, LegacyApiKeyMigrationDependencies, LegacyApiKeyMigrationOutcome, NextCredential,
    PiCredentialStore, migrate_legacy_api_keys_to_pi,
};
use aiden_secrets::SecretsError;
use aiden_secrets::migration::{
    LegacyPiCredentialMigrationDependencies, list_providers_with_safe_legacy_pi_credential_migration,
};
use aiden_secrets::pi_store::EncryptedPiCredentialStore;
use aiden_secrets::provider_keys::ProviderKeyStore;
use aiden_settings_service::ConfigStore;

use crate::app::{App, UiEvent};

/// The internal record that keeps a signed-out provider's old key from coming back.
pub(super) fn signed_out_marker(legacy_id: &str) -> String {
    format!("aiden-internal:legacy-pi-signed-out:{legacy_id}")
}

/// `createLegacyPiCredentialMigrationGate`'s latch: one run at a time, and none once a run found
/// nothing left to move. This app never adds such a key, so nothing opens the latch again.
#[derive(Debug, Default)]
pub struct LegacyKeyMove {
    running: AtomicBool,
    done: AtomicBool,
}

impl LegacyKeyMove {
    /// Whether no run is under way.
    pub fn is_idle(&self) -> bool {
        !self.running.load(Ordering::Acquire)
    }
}

/// The two stores a key moves between.
#[derive(Clone)]
struct KeyStores {
    old: Arc<ProviderKeyStore>,
    pi: EncryptedPiCredentialStore,
}

impl KeyStores {
    fn signed_out(&self, legacy_id: &str) -> Result<bool, String> {
        let marker = self.old.get_key_strict(&signed_out_marker(legacy_id)).map_err(|error| error.to_string())?;
        Ok(marker.is_some())
    }
}

impl PiCredentialStore for KeyStores {
    fn list(&self) -> Result<Vec<String>, String> {
        let stored = self.pi.list(None).map_err(|error| error.to_string())?;
        Ok(stored.into_iter().map(|info| info.provider_id).collect())
    }

    /// The person may have signed out, or cleared every key, since the old key was read. Both remove
    /// or mark the old record before they delete Pi's credential, so asking again while Pi's store
    /// holds this provider's lock never brings a removed key back.
    fn modify(&self, provider_id: &str, next: NextCredential) -> Result<Option<Value>, String> {
        let stores = self.clone();
        let legacy_id =
            LEGACY_API_KEY_PROVIDER_IDS.iter().find(|(_, pi)| *pi == provider_id).map(|(legacy, _)| *legacy);
        let modifier = move |current: Option<aiden_json::Object>| {
            let wanted = legacy_id.is_some_and(|id| stores.old.has_key(id) && stores.signed_out(id) == Ok(false));
            if current.is_none() && !wanted {
                return Ok(None);
            }
            match next(current.map(Value::Object)) {
                None => Ok(None),
                Some(Value::Object(credential)) => Ok(Some(credential)),
                Some(_) => Err(SecretsError::msg("A credential must be an object.")),
            }
        };
        let stored = self.pi.modify(provider_id, Box::new(modifier), None).map_err(|error| error.to_string())?;
        Ok(stored.map(Value::Object))
    }
}

/// One run, on the calling thread (`listProvidersWithLegacyPiCredentialMigration`). What went wrong
/// goes to the diagnostics; it never says a key.
fn move_keys(stores: &KeyStores, config: &ConfigStore) -> LegacyApiKeyMigrationOutcome {
    let mut outcome = LegacyApiKeyMigrationOutcome::default();
    let gate = list_providers_with_safe_legacy_pi_credential_migration(LegacyPiCredentialMigrationDependencies {
        list_providers: &mut || Ok(Vec::<()>::new()),
        migration_ready: &mut || {
            config.try_provider_legacy_credential_migration_ready().map_err(|error| error.to_string())
        },
        migrate: &mut || {
            outcome = migrate_legacy_api_keys_to_pi(&LegacyApiKeyMigrationDependencies {
                read_legacy: &|id| {
                    let key = stores.old.get_key_strict(id).map_err(|error| error.to_string())?;
                    Ok(key.map(|key| key.to_string()))
                },
                delete_legacy: &|id| stores.old.delete_key(id).map_err(|error| error.to_string()),
                signed_out: &|id| stores.signed_out(id),
                credentials: stores,
            });
            outcome.failure.clone().map_or(Ok(()), Err)
        },
        on_deferred: Some(&mut || {
            eprintln!("aiden: deferred moving the old provider keys until the provider aliases are safe.");
        }),
        on_migration_error: Some(&mut |error| {
            eprintln!("aiden: could not move an old provider key into Pi's credentials: {error}");
        }),
    });
    if let Err(error) = gate {
        eprintln!("aiden: could not tell whether the provider aliases are safe: {error}");
    }
    outcome
}

impl App {
    /// Starts a run unless one is under way or nothing is left to move. A run that moved a key asks
    /// for the provider list to be read again.
    pub(crate) fn move_legacy_keys(&self) {
        let services = &self.services.provider_services;
        let state = Arc::clone(&services.legacy_keys);
        if state.done.load(Ordering::Acquire) || !state.is_idle() || state.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let stores = KeyStores { old: Arc::clone(&services.key_store), pi: services.pi_credentials.clone() };
        let (config, ui) = (Arc::clone(&self.services.config), self.services.ui.clone());
        std::thread::spawn(move || {
            let outcome = move_keys(&stores, &config);
            state.done.store(outcome.complete, Ordering::Release);
            state.running.store(false, Ordering::Release);
            if outcome.moved > 0 {
                ui.send(UiEvent::Providers(super::Event::LegacyKeysMoved));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::json;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::providers::services::{install_memory_keyring_for_test, key_store, pi_credential_store, secure_storage};

    fn stores(root: &std::path::Path) -> KeyStores {
        install_memory_keyring_for_test();
        let env = EnvSnapshot::empty();
        KeyStores {
            old: key_store(root.to_path_buf(), Platform::MacOs, &env),
            pi: pi_credential_store(root, secure_storage("Aiden Agent", Platform::MacOs, &env), Arc::new(|| {})),
        }
    }

    fn config(root: &std::path::Path, stores: &KeyStores, written: &str) -> ConfigStore {
        let portable = root.join("portable");
        std::fs::create_dir_all(&portable).expect("the config folder");
        std::fs::write(portable.join("config.json"), written).expect("config.json");
        let roots = ConfigRoots { portable, user_data: root.to_path_buf(), home: root.join("home") };
        ConfigStore::new_shared(Arc::new(PortableConfigStores::new(roots, StoreHooks::default())), stores.old.clone())
    }

    fn pi_key(stores: &KeyStores, id: &str) -> Option<String> {
        let credential = stores.pi.read(id, None).expect("readable")?;
        Some(credential.get("key")?.as_str()?.to_owned())
    }

    /// A provider list that cannot be read may hide that an old id belongs to another server.
    #[test]
    fn nothing_moves_while_the_provider_aliases_are_not_safe() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let stores = stores(tmp.path());
        stores.old.set_key("openai", "sk-old").expect("saved");
        assert_eq!(
            move_keys(&stores, &config(tmp.path(), &stores, "{ damaged")),
            LegacyApiKeyMigrationOutcome::default()
        );
        assert_eq!(pi_key(&stores, "openai"), None);
        assert_eq!(stores.old.get_key("openai").as_deref().map(String::as_str), Some("sk-old"));
    }

    #[test]
    fn a_sign_out_after_the_old_key_was_read_wins() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let stores = stores(tmp.path());
        let add = |id: &str| {
            stores.modify(id, Box::new(|current| current.or_else(|| Some(json!({ "type": "api_key", "key": "sk" })))))
        };
        // Its key was removed, or its key belongs to another server and only the marker says so.
        assert_eq!(add("openai"), Ok(None));
        stores.old.set_key("moonshot", "sk-other-server").expect("saved");
        stores.old.set_internal_key(&signed_out_marker("moonshot"), "1", 1).expect("marked");
        assert_eq!(add("moonshotai"), Ok(None));
        assert_eq!((pi_key(&stores, "openai"), pi_key(&stores, "moonshotai")), (None, None));

        stores.old.set_key("google", "sk").expect("saved");
        assert!(add("google").is_ok_and(|stored| stored.is_some()));
        assert_eq!(pi_key(&stores, "google").as_deref(), Some("sk"));
    }
}

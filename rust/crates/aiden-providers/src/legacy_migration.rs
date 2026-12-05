//! Port of `main/services/provider-registry-legacy-migration-core.ts`: pre-Pi API-key records
//! move into Pi's credential store once, and a logout keeps them from coming back.

use aiden_json::{Object, Value};

/// IDs used by Aiden before Pi became the provider authority: legacy id → Pi id.
pub const LEGACY_API_KEY_PROVIDER_IDS: [(&str, &str); 5] = [
    ("openai", "openai"),
    ("anthropic", "anthropic"),
    ("google", "google"),
    ("deepseek", "deepseek"),
    ("moonshot", "moonshotai"),
];

/// The part of Pi's `CredentialStore` migration uses. Credentials are opaque JSON
/// (`{ type: "api_key", key }`, OAuth records, ...).
pub trait PiCredentialStore {
    /// The current credential.
    fn read(&self, provider_id: &str) -> Result<Option<Value>, String>;
    /// Replace the credential with `next(current)`; `None` leaves it absent.
    fn modify(
        &self,
        provider_id: &str,
        next: &mut dyn FnMut(Option<Value>) -> Option<Value>,
    ) -> Result<Option<Value>, String>;
}

/// `LegacyApiKeyMigrationDependencies`.
pub struct LegacyApiKeyMigrationDependencies<'a> {
    /// The legacy record.
    pub read_legacy: &'a dyn Fn(&str) -> Result<Option<String>, String>,
    /// Deletes a legacy record.
    pub delete_legacy: &'a dyn Fn(&str) -> Result<(), String>,
    /// A built-in signed out while its legacy record was kept; an unreadable marker is an error.
    pub signed_out: &'a dyn Fn(&str) -> Result<bool, String>,
    /// Pi's credential store.
    pub credentials: &'a dyn PiCredentialStore,
}

fn api_key_credential(key: &str) -> Value {
    let mut o = Object::new();
    o.insert("type", Value::from("api_key"));
    o.insert("key", Value::from(key));
    Value::Object(o)
}

fn migrate_one(deps: &LegacyApiKeyMigrationDependencies<'_>, legacy_id: &str, pi_id: &str) -> Result<(), String> {
    if deps.credentials.read(pi_id)?.is_some() {
        return Ok(());
    }
    // A marker that cannot be read fails closed: skip this run rather than undo a logout.
    if (deps.signed_out)(legacy_id).unwrap_or(true) {
        return Ok(());
    }
    let Some(key) = (deps.read_legacy)(legacy_id)? else { return Ok(()) };
    let key = aiden_shared::js::trim(&key).to_owned();
    if key.is_empty() {
        return Ok(());
    }
    deps.credentials.modify(pi_id, &mut |current| current.or_else(|| Some(api_key_credential(&key))))?;
    (deps.delete_legacy)(legacy_id)
}

/// `migrateLegacyApiKeysToPi`: a current Pi credential always wins; the legacy record is
/// deleted once Pi holds one. Every provider is tried; the first failure is returned.
pub fn migrate_legacy_api_keys_to_pi(deps: &LegacyApiKeyMigrationDependencies<'_>) -> Result<(), String> {
    let mut first = None;
    for (legacy_id, pi_id) in LEGACY_API_KEY_PROVIDER_IDS {
        if let Err(error) = migrate_one(deps, legacy_id, pi_id) {
            first.get_or_insert(error);
        }
    }
    first.map_or(Ok(()), Err)
}

/// `LegacyApiKeyLogoutDependencies`.
pub struct LegacyApiKeyLogoutDependencies<'a> {
    /// The legacy record provably belongs to the built-in provider.
    pub owned_by_builtin: &'a dyn Fn(&str) -> Result<bool, String>,
    /// Deletes a legacy record.
    pub delete_legacy: &'a dyn Fn(&str) -> Result<(), String>,
    /// Durably records the sign-out.
    pub mark_signed_out: &'a dyn Fn(&str) -> Result<(), String>,
}

/// `deleteLegacyApiKeysForPiProvider`: logout removes the pre-Pi record too; a record whose
/// owner is unclear is kept, and a sign-out marker keeps the logout in force.
pub fn delete_legacy_api_keys_for_pi_provider(
    pi_provider_id: &str,
    deps: &LegacyApiKeyLogoutDependencies<'_>,
) -> Result<(), String> {
    for (legacy_id, pi_id) in LEGACY_API_KEY_PROVIDER_IDS {
        if pi_id != pi_provider_id {
            continue;
        }
        if (deps.owned_by_builtin)(legacy_id)? {
            // Deleting the record is what keeps this logout; the marker is only a second guard.
            if (deps.mark_signed_out)(legacy_id).is_err() {
                // Best effort: the deletion below is what makes the logout stick.
            }
            (deps.delete_legacy)(legacy_id)?;
        } else {
            (deps.mark_signed_out)(legacy_id)?;
        }
    }
    Ok(())
}

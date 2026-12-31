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

/// The new credential of a provider, made from its current one; `None` leaves it as it is.
pub type NextCredential = Box<dyn FnOnce(Option<Value>) -> Option<Value> + Send>;

/// The part of Pi's `CredentialStore` migration uses. Credentials are opaque JSON
/// (`{ type: "api_key", key }`, OAuth records, ...).
pub trait PiCredentialStore {
    /// The ids of the providers that have a credential. Nothing is decrypted for it.
    fn list(&self) -> Result<Vec<String>, String>;
    /// Replace the credential with `next(current)`. Answers what the provider has afterwards.
    fn modify(&self, provider_id: &str, next: NextCredential) -> Result<Option<Value>, String>;
}

/// `LegacyApiKeyMigrationDependencies`.
pub struct LegacyApiKeyMigrationDependencies<'a> {
    /// The legacy record; one that is there and cannot be read is an error, not absent (`hasLegacy`).
    pub read_legacy: &'a dyn Fn(&str) -> Result<Option<String>, String>,
    /// Deletes a legacy record.
    pub delete_legacy: &'a dyn Fn(&str) -> Result<(), String>,
    /// A built-in signed out while its legacy record was kept; an unreadable marker is an error.
    pub signed_out: &'a dyn Fn(&str) -> Result<bool, String>,
    /// Pi's credential store.
    pub credentials: &'a dyn PiCredentialStore,
}

/// `LegacyApiKeyMigrationOutcome`, with what the caller needs to show and to try again.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LegacyApiKeyMigrationOutcome {
    /// No legacy key is left to move. False when a record could not be read or moved.
    pub complete: bool,
    /// How many keys Pi's store holds that it did not hold before.
    pub moved: usize,
    /// The first store failure.
    pub failure: Option<String>,
}

fn api_key_credential(key: &str) -> Value {
    let mut o = Object::new();
    o.insert("type", Value::from("api_key"));
    o.insert("key", Value::from(key));
    Value::Object(o)
}

/// Moves one legacy record and counts it. Answers false when the record or its sign-out marker is
/// there and could not be read.
fn migrate_one(
    deps: &LegacyApiKeyMigrationDependencies<'_>,
    legacy_id: &str,
    pi_id: &str,
    moved: &mut usize,
) -> Result<bool, String> {
    // A marker that cannot be read fails closed: skip this run rather than undo a logout.
    match (deps.signed_out)(legacy_id) {
        Err(_) => return Ok(false),
        Ok(true) => return Ok(true),
        Ok(false) => {}
    }
    let Ok(legacy) = (deps.read_legacy)(legacy_id) else { return Ok(false) };
    let key = aiden_shared::js::trim(legacy.as_deref().unwrap_or_default()).to_owned();
    if key.is_empty() {
        return Ok(true);
    }
    let next: NextCredential = Box::new(move |current| current.or_else(|| Some(api_key_credential(&key))));
    // The legacy record may be the only copy: it goes only when Pi's store holds a credential.
    if deps.credentials.modify(pi_id, next)?.is_some() {
        *moved += 1;
        (deps.delete_legacy)(legacy_id)?;
    }
    Ok(true)
}

/// `migrateLegacyApiKeysToPi`: a current Pi credential always wins, and is not decrypted to find
/// that out; the legacy record is deleted once Pi holds one. Every provider is tried.
pub fn migrate_legacy_api_keys_to_pi(deps: &LegacyApiKeyMigrationDependencies<'_>) -> LegacyApiKeyMigrationOutcome {
    let listed = match deps.credentials.list() {
        Ok(listed) => listed,
        Err(error) => return LegacyApiKeyMigrationOutcome { failure: Some(error), ..Default::default() },
    };
    let mut outcome = LegacyApiKeyMigrationOutcome { complete: true, ..Default::default() };
    for (legacy_id, pi_id) in LEGACY_API_KEY_PROVIDER_IDS {
        if listed.iter().any(|id| id == pi_id) {
            continue;
        }
        match migrate_one(deps, legacy_id, pi_id, &mut outcome.moved) {
            Ok(settled) => outcome.complete &= settled,
            Err(error) => {
                outcome.complete = false;
                outcome.failure.get_or_insert(error);
            }
        }
    }
    outcome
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

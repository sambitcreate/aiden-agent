//! Port of `main/services/provider-credential-rotation-core.ts` and the journaled save/remove of
//! `main/services/provider-credential-rotation.ts`.
//!
//! A provider save changes two files (the portable config and the encrypted key map). The
//! encrypted journal written first lets an interrupted save converge: the configuration on disk
//! decides which staged key, if any, belongs to the committed endpoint.

use std::sync::Mutex;

use aiden_json::{Object, Value};
use zeroize::Zeroizing;

use crate::provider_key_policy::{provider_transition_needs_credential_access, same_provider_connection};
pub use crate::provider_keys::assert_provider_credential_length;
use crate::provider_keys::{ProviderConnection, ProviderKeyStore};
use crate::{MAX_PROVIDER_KEY_LENGTH, SecretsError};

/// `MAX_CONFIG_ID_LENGTH` (`main/services/types.ts`).
pub const MAX_CONFIG_ID_LENGTH: usize = 256;
/// `MAX_PROVIDER_BASE_URL_LENGTH` (`main/services/types.ts`).
pub const MAX_PROVIDER_BASE_URL_LENGTH: usize = 4_096;
/// `MAX_PROVIDER_CREDENTIAL_ROTATION_JOURNAL_LENGTH`.
pub const MAX_PROVIDER_CREDENTIAL_ROTATION_JOURNAL_LENGTH: usize =
    MAX_PROVIDER_KEY_LENGTH * 2 + MAX_PROVIDER_BASE_URL_LENGTH * 2 + MAX_CONFIG_ID_LENGTH * 3 + 64 * 2 + 1_024;

/// The encrypted journal's slot in `provider-keys.json`.
pub const JOURNAL_KEY: &str = "__aiden_internal_provider_credential_rotation_v1__";

const INVALID: &str = "Invalid pending provider credential rotation.";

/// `PendingProviderCredentialRotationV1`.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingProviderCredentialRotation {
    /// The provider being saved or removed.
    pub provider_id: String,
    /// Its connection before the change.
    pub previous: Option<ProviderConnection>,
    /// Its connection after the change (`None` for a removal).
    pub target: Option<ProviderConnection>,
    /// The key bound to `previous`.
    pub previous_key: Option<String>,
    /// The key to bind to `target`.
    pub target_key: Option<String>,
}

impl std::fmt::Debug for PendingProviderCredentialRotation {
    /// Never prints a key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingProviderCredentialRotation")
            .field("provider_id", &self.provider_id)
            .field("previous", &self.previous)
            .field("target", &self.target)
            .field("has_previous_key", &self.previous_key.is_some())
            .field("has_target_key", &self.target_key.is_some())
            .finish()
    }
}

fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty() && js_len(value) <= max
}

fn valid_connection(connection: &ProviderConnection, provider_id: &str) -> bool {
    connection.id == provider_id
        && bounded(&connection.id, MAX_CONFIG_ID_LENGTH)
        && bounded(&connection.kind, 64)
        && bounded(&connection.base_url, MAX_PROVIDER_BASE_URL_LENGTH)
}

fn validate(pending: &PendingProviderCredentialRotation) -> Result<(), SecretsError> {
    let connection_ok = |connection: &Option<ProviderConnection>| {
        connection.as_ref().is_none_or(|connection| valid_connection(connection, &pending.provider_id))
    };
    let key_ok = |key: &Option<String>| key.as_deref().is_none_or(|key| js_len(key) <= MAX_PROVIDER_KEY_LENGTH);
    if bounded(&pending.provider_id, MAX_CONFIG_ID_LENGTH)
        && connection_ok(&pending.target)
        && connection_ok(&pending.previous)
        && key_ok(&pending.previous_key)
        && key_ok(&pending.target_key)
    {
        Ok(())
    } else {
        Err(SecretsError::msg(INVALID))
    }
}

/// A `ProviderConnection | null` field; anything else is invalid.
fn parse_connection(value: Option<&Value>) -> Result<Option<ProviderConnection>, SecretsError> {
    match value {
        Some(Value::Null) => Ok(None),
        Some(Value::Object(record)) => {
            let text = |name: &str| record.get(name).and_then(Value::as_str).map(str::to_owned);
            match (text("id"), text("kind"), text("baseUrl"), record.get("needsKey").and_then(Value::as_bool)) {
                (Some(id), Some(kind), Some(base_url), Some(needs_key)) => {
                    Ok(Some(ProviderConnection { id, kind, base_url, needs_key }))
                }
                _ => Err(SecretsError::msg(INVALID)),
            }
        }
        _ => Err(SecretsError::msg(INVALID)),
    }
}

/// A `string | null` field; anything else is invalid.
fn parse_key(value: Option<&Value>) -> Result<Option<String>, SecretsError> {
    match value {
        Some(Value::Null) => Ok(None),
        Some(value) => value.as_str().map(|key| Some(key.to_owned())).ok_or_else(|| SecretsError::msg(INVALID)),
        None => Err(SecretsError::msg(INVALID)),
    }
}

/// `parsePendingProviderCredentialRotation`.
pub fn parse_pending_provider_credential_rotation(
    value: &Value,
) -> Result<PendingProviderCredentialRotation, SecretsError> {
    let record = value.as_object().ok_or_else(|| SecretsError::msg(INVALID))?;
    if record.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(SecretsError::msg(INVALID));
    }
    let pending = PendingProviderCredentialRotation {
        provider_id: record
            .get("providerId")
            .and_then(Value::as_str)
            .ok_or_else(|| SecretsError::msg(INVALID))?
            .to_owned(),
        previous: parse_connection(record.get("previous"))?,
        target: parse_connection(record.get("target"))?,
        previous_key: parse_key(record.get("previousKey"))?,
        target_key: parse_key(record.get("targetKey"))?,
    };
    validate(&pending)?;
    Ok(pending)
}

fn connection_value(connection: Option<&ProviderConnection>) -> Value {
    let Some(connection) = connection else { return Value::Null };
    let mut object = Object::new();
    object.insert("id", Value::from(connection.id.as_str()));
    object.insert("kind", Value::from(connection.kind.as_str()));
    object.insert("baseUrl", Value::from(connection.base_url.as_str()));
    object.insert("needsKey", Value::from(connection.needs_key));
    Value::Object(object)
}

/// `serializePendingProviderCredentialRotation`.
pub fn serialize_pending_provider_credential_rotation(
    pending: &PendingProviderCredentialRotation,
) -> Result<String, SecretsError> {
    validate(pending)?;
    let key = |key: &Option<String>| key.as_deref().map_or(Value::Null, Value::from);
    let mut object = Object::new();
    object.insert("version", Value::from(1));
    object.insert("providerId", Value::from(pending.provider_id.as_str()));
    object.insert("previous", connection_value(pending.previous.as_ref()));
    object.insert("target", connection_value(pending.target.as_ref()));
    object.insert("previousKey", key(&pending.previous_key));
    object.insert("targetKey", key(&pending.target_key));
    let encoded = aiden_json::to_string(&Value::Object(object));
    if js_len(&encoded) > MAX_PROVIDER_CREDENTIAL_ROTATION_JOURNAL_LENGTH {
        return Err(SecretsError::msg("Pending provider credential rotation exceeds its durable journal bound."));
    }
    Ok(encoded)
}

/// `providerCredentialState(...)`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCredentialState {
    /// The key bound to the current connection.
    pub previous_key: Option<String>,
    /// A key is stored, but for another connection.
    pub mismatched: bool,
}

/// `providerCredentialState`.
pub fn provider_credential_state(
    has_stored_key: bool,
    key_bound_to_current_connection: Option<String>,
) -> ProviderCredentialState {
    ProviderCredentialState {
        mismatched: has_stored_key && key_bound_to_current_connection.is_none(),
        previous_key: key_bound_to_current_connection,
    }
}

/// `normalizeProviderCredentialInput`: a typed key trimmed, `None` when blank.
pub fn normalize_provider_credential_input(value: &str) -> Result<Option<String>, SecretsError> {
    // `String.prototype.trim` also drops the byte-order mark, which Rust's `trim` keeps.
    let trim = |text: &str| text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_owned();
    let key = trim(value);
    if key.is_empty() {
        return Ok(None);
    }
    if value.chars().any(|character| character <= '\u{1f}' || character == '\u{7f}') {
        return Err(SecretsError::msg("Provider credentials cannot contain control characters."));
    }
    assert_provider_credential_length(&key)?;
    Ok(Some(key))
}

/// `credentialAfterProviderRotation`: the key that belongs to the committed connection. A
/// configuration past both journal snapshots (or removed) gets none: no staged key can be proven
/// to belong to that endpoint.
pub fn credential_after_provider_rotation<'a>(
    pending: &'a PendingProviderCredentialRotation,
    current: Option<&ProviderConnection>,
) -> Option<&'a str> {
    let current = current?;
    if same_provider_connection(pending.target.as_ref(), current) {
        return pending.target_key.as_deref();
    }
    if same_provider_connection(pending.previous.as_ref(), current) {
        return pending.previous_key.as_deref();
    }
    None
}

/// The authoritative provider configuration a rotation converges to (`configStore`).
pub trait ProviderConnections {
    /// `portableConfigSafeForCredentialReconciliation()` + `getProvider(id)`: the connection on
    /// disk, or an error when the configuration cannot be trusted.
    fn connection(&self, provider_id: &str) -> Result<Option<ProviderConnection>, String>;
}

impl<F> ProviderConnections for F
where
    F: Fn(&str) -> Result<Option<ProviderConnection>, String>,
{
    fn connection(&self, provider_id: &str) -> Result<Option<ProviderConnection>, String> {
        self(provider_id)
    }
}

/// `provider-credential-rotation.ts`'s serial queue over one key store.
#[derive(Debug, Default)]
pub struct ProviderCredentialRotation {
    queue: Mutex<()>,
}

impl ProviderCredentialRotation {
    /// An idle queue.
    pub fn new() -> Self {
        Self::default()
    }

    fn reconcile_now(keys: &ProviderKeyStore, config: &dyn ProviderConnections) -> Result<(), String> {
        let text = |error: SecretsError| error.to_string();
        let Some(encoded) = keys.get_key_strict(JOURNAL_KEY).map_err(text)? else { return Ok(()) };
        let value = aiden_json::parse(&encoded).map_err(|_| INVALID.to_owned())?;
        let pending = parse_pending_provider_credential_rotation(&value).map_err(text)?;
        let current = config.connection(&pending.provider_id)?;
        match (credential_after_provider_rotation(&pending, current.as_ref()), current.as_ref()) {
            (Some(key), Some(connection)) if !key.is_empty() => keys.save(connection, key).map_err(text)?,
            // A committed explicit removal: its recovery quarantines go too, so re-adding the same
            // id cannot silently reattach the old key.
            (_, None) if pending.target.is_none() => keys.remove(&pending.provider_id).map_err(text)?,
            _ => keys.delete_key(&pending.provider_id).map_err(text)?,
        }
        keys.delete_key(JOURNAL_KEY).map_err(text)
    }

    /// `reconcilePendingProviderCredentialRotation`: finish a save or removal that a crash or a
    /// failed config write interrupted. Without a journal nothing is decrypted or written.
    pub fn reconcile(&self, keys: &ProviderKeyStore, config: &dyn ProviderConnections) -> Result<(), String> {
        let _serial = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::reconcile_now(keys, config)
    }

    /// `saveProviderWithCredentialRotation`: `publish` writes the provider's configuration.
    pub fn save(
        &self,
        keys: &ProviderKeyStore,
        config: &dyn ProviderConnections,
        target: &ProviderConnection,
        replacement: Option<&str>,
        publish: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let _serial = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = |error: SecretsError| error.to_string();
        let previous = config.connection(&target.id)?;
        if !provider_transition_needs_credential_access(previous.as_ref(), Some(target)) {
            // A fresh Linux desktop may intentionally have no keyring session.
            return publish();
        }
        Self::reconcile_now(keys, config)?;
        let connection_changed = previous.is_some() && !same_provider_connection(previous.as_ref(), target);
        let bound = previous.as_ref().and_then(|connection| keys.load(connection)).map(|key| key.to_string());
        let ProviderCredentialState { previous_key, mismatched } =
            provider_credential_state(keys.has_key(&target.id), bound);
        let needs_journal =
            connection_changed || !target.needs_key || replacement.is_some() || previous_key.is_some() || mismatched;
        if !needs_journal {
            return publish();
        }
        let target_key = if target.needs_key {
            replacement
                .map(str::to_owned)
                .or_else(|| if previous.is_some() && !connection_changed { previous_key.clone() } else { None })
        } else {
            None
        };
        let is_new = previous.is_none();
        let pending = PendingProviderCredentialRotation {
            provider_id: target.id.clone(),
            previous,
            target: Some(target.clone()),
            previous_key,
            target_key,
        };
        Self::write_journal(keys, &pending)?;
        if connection_changed || !target.needs_key || is_new || mismatched {
            keys.delete_key(&target.id).map_err(text)?;
        }
        // A failed publication can have an indeterminate commit point: the journal stays, and the
        // next operation or launch reads the configuration from disk before choosing a key.
        publish()?;
        Self::reconcile_now(keys, config)
    }

    /// `removeProviderWithCredentialCleanup`: `publish` removes the provider's configuration.
    pub fn remove(
        &self,
        keys: &ProviderKeyStore,
        config: &dyn ProviderConnections,
        provider_id: &str,
        publish: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let _serial = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = config.connection(provider_id)?;
        if !provider_transition_needs_credential_access(previous.as_ref(), None) {
            return publish();
        }
        Self::reconcile_now(keys, config)?;
        let previous_key = previous.as_ref().and_then(|connection| keys.load(connection)).map(|key| key.to_string());
        Self::write_journal(
            keys,
            &PendingProviderCredentialRotation {
                provider_id: provider_id.to_owned(),
                previous,
                target: None,
                previous_key,
                target_key: None,
            },
        )?;
        publish()?;
        Self::reconcile_now(keys, config)
    }

    fn write_journal(keys: &ProviderKeyStore, pending: &PendingProviderCredentialRotation) -> Result<(), String> {
        let encoded =
            Zeroizing::new(serialize_pending_provider_credential_rotation(pending).map_err(|error| error.to_string())?);
        keys.set_internal_key(JOURNAL_KEY, &encoded, MAX_PROVIDER_CREDENTIAL_ROTATION_JOURNAL_LENGTH)
            .map_err(|error| error.to_string())
    }
}

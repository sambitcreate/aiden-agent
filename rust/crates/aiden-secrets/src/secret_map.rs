//! Port of `main/services/secret-map-core.ts`: the encrypted key map as a JSON object in
//! JavaScript key order. Unknown (future-shaped) entries are kept on every rewrite.

use std::collections::BTreeSet;

use aiden_json::{Object, Value};

use crate::SecretsError;

/// `SecretKeyMap`: provider id -> base64 ciphertext (or a future-shaped value).
pub type SecretKeyMap = Object;

/// Recovery slot for a pre-binding provider key that must never be sent again.
pub const PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX: &str = "__aiden_internal_provider_legacy_quarantine_key_v1__:";
/// Binding slot paired with [`PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX`].
pub const PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX: &str = "__aiden_internal_provider_legacy_quarantine_binding_v1__:";

/// `parseSecretKeyMap`: strict; anything but an object is an error a write must never replace.
pub fn parse_secret_key_map(value: &Value) -> Result<SecretKeyMap, SecretsError> {
    match value {
        Value::Object(map) => Ok(map.clone()),
        _ => Err(SecretsError::msg("Invalid encrypted secret map.")),
    }
}

/// `normalizeSecretKeyMap`: lenient; anything but an object reads as empty.
pub fn normalize_secret_key_map(value: &Value) -> SecretKeyMap {
    value.as_object().cloned().unwrap_or_default()
}

/// `secretKeyEntry`: the entry only when it is an own string.
pub fn secret_key_entry<'a>(map: &'a SecretKeyMap, provider_id: &str) -> Option<&'a str> {
    map.get(provider_id).and_then(Value::as_str)
}

/// `setSecretKeyEntry`.
pub fn set_secret_key_entry(map: &mut SecretKeyMap, provider_id: &str, value: &str) {
    map.insert(provider_id, Value::from(value));
}

/// `deleteSecretKeyEntry`: whether an own entry was removed.
pub fn delete_secret_key_entry(map: &mut SecretKeyMap, provider_id: &str) -> bool {
    map.remove(provider_id).is_some()
}

/// `deleteSecretKeyFamily`: delete one id and its colon-delimited descendants, with bindings.
pub fn delete_secret_key_family(
    map: &mut SecretKeyMap,
    root_id: &str,
    binding_prefix: &str,
) -> Result<bool, SecretsError> {
    if root_id.is_empty() {
        return Err(SecretsError::msg("A secret family root is required."));
    }
    if binding_prefix.is_empty() {
        return Err(SecretsError::msg("A secret binding prefix is required."));
    }
    let child_prefix = format!("{root_id}:");
    let is_family = |id: &str| id == root_id || id.starts_with(&child_prefix);
    let mut ids: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    for key in map.keys() {
        if is_family(key) && seen.insert(key.clone()) {
            ids.push(key.clone());
        }
    }
    for key in map.keys() {
        if let Some(id) = key.strip_prefix(binding_prefix)
            && is_family(id)
            && seen.insert(id.to_owned())
        {
            ids.push(id.to_owned());
        }
    }
    let mut changed = false;
    for id in ids {
        changed = delete_secret_key_entry(map, &id) || changed;
        changed = delete_secret_key_entry(map, &format!("{binding_prefix}{id}")) || changed;
    }
    Ok(changed)
}

/// `SecretEntryPair`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretEntryPair {
    /// The value slot.
    pub value_id: String,
    /// The binding slot.
    pub binding_id: String,
}

impl SecretEntryPair {
    /// A pair of slot ids.
    pub fn new(value_id: impl Into<String>, binding_id: impl Into<String>) -> Self {
        Self { value_id: value_id.into(), binding_id: binding_id.into() }
    }
}

/// `moveSecretEntryWithBindingIfVacant`.
pub fn move_secret_entry_with_binding_if_vacant(
    map: &mut SecretKeyMap,
    value_id: &str,
    to: &SecretEntryPair,
    encrypted_binding: &str,
) -> bool {
    let Some(value) = secret_key_entry(map, value_id).map(str::to_owned) else { return false };
    if map.contains_key(&to.value_id) || map.contains_key(&to.binding_id) {
        return false;
    }
    set_secret_key_entry(map, &to.value_id, &value);
    set_secret_key_entry(map, &to.binding_id, encrypted_binding);
    delete_secret_key_entry(map, value_id);
    true
}

/// `bindSecretEntryIfUnbound`.
pub fn bind_secret_entry_if_unbound(
    map: &mut SecretKeyMap,
    value_id: &str,
    binding_id: &str,
    encrypted_binding: &str,
) -> bool {
    if secret_key_entry(map, value_id).is_none() || map.contains_key(binding_id) {
        return false;
    }
    set_secret_key_entry(map, binding_id, encrypted_binding);
    true
}

fn complete_secret_pair(map: &SecretKeyMap, pair: &SecretEntryPair) -> Option<(String, String)> {
    let value = secret_key_entry(map, &pair.value_id)?;
    let binding = secret_key_entry(map, &pair.binding_id)?;
    Some((value.to_owned(), binding.to_owned()))
}

/// `moveSecretEntryPairIfVacant`.
pub fn move_secret_entry_pair_if_vacant(map: &mut SecretKeyMap, from: &SecretEntryPair, to: &SecretEntryPair) -> bool {
    let Some((value, binding)) = complete_secret_pair(map, from) else { return false };
    if map.contains_key(&to.value_id) || map.contains_key(&to.binding_id) {
        return false;
    }
    set_secret_key_entry(map, &to.value_id, &value);
    set_secret_key_entry(map, &to.binding_id, &binding);
    delete_secret_key_entry(map, &from.value_id);
    delete_secret_key_entry(map, &from.binding_id);
    true
}

/// `swapSecretEntryPairs`.
pub fn swap_secret_entry_pairs(map: &mut SecretKeyMap, first: &SecretEntryPair, second: &SecretEntryPair) -> bool {
    let first_values = complete_secret_pair(map, first);
    let Some((second_value, second_binding)) = complete_secret_pair(map, second) else { return false };
    set_secret_key_entry(map, &first.value_id, &second_value);
    set_secret_key_entry(map, &first.binding_id, &second_binding);
    if let Some((value, binding)) = first_values {
        set_secret_key_entry(map, &second.value_id, &value);
        set_secret_key_entry(map, &second.binding_id, &binding);
    } else {
        delete_secret_key_entry(map, &second.value_id);
        delete_secret_key_entry(map, &second.binding_id);
    }
    true
}

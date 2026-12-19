//! Port of `main/shared/guards.ts`: structural guards for untrusted JSON-shaped values.
//!
//! JavaScript prototypes do not exist in [`Value`]: every object is a plain data record whose
//! keys (`"__proto__"` included) are own data keys, which is what the TS guards establish.

use crate::{Object, Value};

/// `isRecord`: a non-null, non-array object.
pub fn is_record(value: &Value) -> bool {
    value.is_object()
}

/// `isPlainObject`: a plain object record. Every [`Value::Object`] is one.
pub fn is_plain_object(value: &Value) -> bool {
    value.is_object()
}

/// `snapshotPlainDataRecord`: a copy of a plain object, `"__proto__"` kept as an own key.
pub fn snapshot_plain_data_record(value: &Value) -> Option<Object> {
    value.as_object().cloned()
}

/// `hasExactKeys`: `record` owns every `required` key and has no key outside `required` and
/// `optional`.
pub fn has_exact_keys<'a>(
    record: &Object,
    required: impl IntoIterator<Item = &'a str>,
    optional: impl IntoIterator<Item = &'a str>,
) -> bool {
    let required: Vec<&str> = required.into_iter().collect();
    let optional: Vec<&str> = optional.into_iter().collect();
    required.iter().all(|key| record.contains_key(key))
        && record.keys().all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
}

/// `snapshotExactPlainRecord` (`main/shared/plain-record.ts`): a copy of a plain record that owns
/// every `required` key and no key outside `required` and `optional`.
pub fn snapshot_exact_plain_record<'a>(
    value: &Value,
    required: impl IntoIterator<Item = &'a str>,
    optional: impl IntoIterator<Item = &'a str>,
) -> Option<Object> {
    let record = value.as_object()?;
    has_exact_keys(record, required, optional).then(|| record.clone())
}

/// `asString`'s error: `Expected non-empty string for "<name>".`
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Expected non-empty string for \"{0}\".")]
pub struct ExpectedNonEmptyString(pub String);

/// `asString`: the value itself when it is a non-empty string.
pub fn as_string<'v>(value: Option<&'v Value>, name: &str) -> Result<&'v str, ExpectedNonEmptyString> {
    match value {
        Some(Value::String(s)) if !s.is_empty() || s.has_lone_surrogates() => Ok(s.as_str()),
        _ => Err(ExpectedNonEmptyString(name.to_owned())),
    }
}

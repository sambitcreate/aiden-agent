//! Stored keys in the process's secret registry ([`aiden_shared::redaction`]), so that a key without
//! a known shape is masked in command output, errors and logs too.
//!
//! A credential file owns one group per entry. An entry is registered when it is read or saved,
//! replaced when it changes, and dropped as soon as the file no longer holds it, also when another
//! process signed out. Nothing here is logged or saved. The registry decides which values are long
//! and opaque enough, as for connector secrets. Only the values people type where a local server
//! needs no key (`lm-studio`, `not-needed`) are left out as well: masking them would garble text.

use std::collections::BTreeMap;
use std::hash::{BuildHasher as _, RandomState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_shared::redaction::{clear_secret_group, replace_secret_group};

/// Written in place of a key, with `-` for `_` and spaces. Anything else may be a real key.
const PLACEHOLDERS: [&str; 10] = [
    "dummy-key",
    "lm-studio",
    "no-api-key",
    "no-key-needed",
    "no-key-required",
    "not-applicable",
    "not-needed",
    "not-required",
    "not-used",
    "your-api-key",
];

type Entries = BTreeMap<String, u64>;

/// Per credential file: the entries that are registered, and a digest of the stored form each value
/// came from.
static REGISTERED: LazyLock<Mutex<BTreeMap<PathBuf, Entries>>> = LazyLock::new(Mutex::default);
static DIGEST: LazyLock<RandomState> = LazyLock::new(RandomState::new);

fn group(source: &Path, id: &str) -> String {
    format!("stored:{}:{id}", source.display())
}

fn is_placeholder(value: &str) -> bool {
    PLACEHOLDERS.contains(&value.to_ascii_lowercase().replace(['_', ' '], "-").as_str())
}

/// Register the secrets of entry `id` of the credential file `source`, in place of its last ones.
/// `stored` is the entry as the file holds it, usually ciphertext; only its digest is kept.
pub fn remember_stored_secrets<S: AsRef<str>>(
    source: &Path,
    id: &str,
    stored: &str,
    secrets: impl IntoIterator<Item = S>,
) {
    let digest = DIGEST.hash_one(stored);
    let mut registered = REGISTERED.lock().unwrap_or_else(PoisonError::into_inner);
    if registered.entry(source.to_owned()).or_default().insert(id.to_owned(), digest) != Some(digest) {
        let secrets = secrets.into_iter().filter(|secret| !is_placeholder(secret.as_ref().trim()));
        replace_secret_group(&group(source, id), secrets);
    }
}

/// Masks `secrets` until the answer is dropped, while the file that will hold them is written.
#[must_use]
pub(crate) fn mask_while_saving<'a>(secrets: impl IntoIterator<Item = &'a str>) -> SavingSecrets {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let group = format!("saving:{}", NEXT.fetch_add(1, Ordering::Relaxed));
    replace_secret_group(&group, secrets.into_iter().filter(|secret| !is_placeholder(secret.trim())));
    SavingSecrets(group)
}

pub(crate) struct SavingSecrets(String);

impl Drop for SavingSecrets {
    fn drop(&mut self) {
        clear_secret_group(&self.0);
    }
}

/// Drop every registered entry of `source` that `current` no longer returns in the same stored form.
pub fn retain_stored_secrets<S: AsRef<str>>(source: &Path, current: impl Fn(&str) -> Option<S>) {
    let mut registered = REGISTERED.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(entries) = registered.get_mut(source) else { return };
    entries.retain(|id, digest| {
        let kept = current(id).is_some_and(|stored| DIGEST.hash_one(stored.as_ref()) == *digest);
        if !kept {
            clear_secret_group(&group(source, id));
        }
        kept
    });
    if entries.is_empty() {
        registered.remove(source);
    }
}

/// The secret strings of a stored credential, at any depth: an API key, the tokens of a sign-in, a
/// client secret and secret-named environment values, but no other setting.
pub fn credential_secrets(credential: &Object) -> Vec<String> {
    let mut secrets = Vec::new();
    let mut open = vec![credential];
    while let Some(object) = open.pop() {
        for (name, value) in object {
            match value {
                Value::Object(inner) => open.push(inner),
                Value::String(text) if is_secret_field(name) => secrets.push(text.to_string()),
                _ => {}
            }
        }
    }
    secrets
}

fn is_secret_field(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["key", "token", "secret", "password"].iter().any(|ending| name.ends_with(ending))
        || matches!(name.as_str(), "access" | "refresh")
}

#[cfg(test)]
mod tests {
    use aiden_json::json;
    use aiden_shared::redaction::redact_registered_secrets;

    use super::*;

    fn masked(text: &str) -> String {
        redact_registered_secrets(text, "[x]")
    }

    #[test]
    fn an_entry_is_masked_until_the_file_no_longer_holds_it() {
        let file = Path::new("/nowhere/stored-secrets-a.json");
        remember_stored_secrets(file, "one", "sealed 1", ["maple-otter-forty-kites"]);
        remember_stored_secrets(file, "two", "sealed 2", ["copper-finch-ninety-boats"]);
        assert_eq!(masked("maple-otter-forty-kites copper-finch-ninety-boats"), "[x] [x]");

        // Another process replaced `one` and left `two` alone.
        retain_stored_secrets(file, |id| if id == "one" { Some("sealed 3") } else { Some("sealed 2") });
        assert_eq!(masked("maple-otter-forty-kites copper-finch-ninety-boats"), "maple-otter-forty-kites [x]");
        retain_stored_secrets(file, |_| None::<&str>);
        assert_eq!(masked("copper-finch-ninety-boats"), "copper-finch-ninety-boats");
    }

    #[test]
    fn placeholders_are_not_secrets() {
        let file = Path::new("/nowhere/stored-secrets-b.json");
        for (id, value) in ["lm-studio", "not-needed", "no_key_required"].into_iter().enumerate() {
            remember_stored_secrets(file, &id.to_string(), value, [value]);
            assert_eq!(masked(value), value);
        }
        // Words of a person's own are a key, however short it is.
        for (id, value) in ["kite-otter-home", "otter_kite", "two words here"].into_iter().enumerate() {
            remember_stored_secrets(file, &format!("own {id}"), value, [value]);
            assert_eq!(masked(value), "[x]");
        }
    }

    #[test]
    fn a_credential_gives_its_tokens_and_not_its_settings() {
        let credential = json!({
            "type": "oauth", "access": "a", "refresh": "r", "id_token": "i", "accountId": "x", "expires": 1,
            "env": { "AWS_SECRET_ACCESS_KEY": "s", "AWS_REGION": "us-east-1" },
        });
        assert_eq!(credential_secrets(credential.as_object().unwrap()), ["a", "r", "i", "s"]);
    }
}

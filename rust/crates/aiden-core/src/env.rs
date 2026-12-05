//! The environment values Aiden reads, captured once by an app and passed down as data.
//!
//! Library crates never read the process environment (clippy `disallowed-methods`); tests build
//! snapshots with [`EnvSnapshot::from_pairs`] instead of mutating the process environment.

use std::collections::BTreeMap;

/// An immutable snapshot of environment variables. Named `EnvSnapshot` so it never collides with
/// the kernel's `AppEnv` host trait (master plan D-table finding 14).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvSnapshot {
    vars: BTreeMap<String, String>,
}

impl EnvSnapshot {
    /// An empty snapshot.
    pub fn empty() -> Self {
        Self::default()
    }

    /// A snapshot holding exactly these pairs (tests, fixtures, child-process allowlists).
    pub fn from_pairs<K: Into<String>, V: Into<String>>(pairs: impl IntoIterator<Item = (K, V)>) -> Self {
        Self { vars: pairs.into_iter().map(|(k, v)| (k.into(), v.into())).collect() }
    }

    /// Capture the named variables from the process environment. Only apps call this, once at
    /// startup (master plan 2.1 rule 4); values that are not valid Unicode are skipped.
    #[allow(clippy::disallowed_methods, reason = "the one process-environment boundary (arch-check allowlist)")]
    pub fn capture<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut vars = BTreeMap::new();
        for name in names {
            if let Ok(value) = std::env::var(name) {
                vars.insert(name.to_owned(), value);
            }
        }
        Self { vars }
    }

    /// Capture the whole process environment (apps that spawn children with the user's
    /// environment, such as `run_command`). Values that are not valid Unicode are skipped.
    #[allow(clippy::disallowed_methods, reason = "the one process-environment boundary (arch-check allowlist)")]
    pub fn capture_all() -> Self {
        let vars =
            std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
        Self { vars }
    }

    /// The value of `name`, if set.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// The value of `name` when set and non-empty (the common TS `process.env.X?.trim()` check
    /// without the trim).
    pub fn non_empty(&self, name: &str) -> Option<&str> {
        self.get(name).filter(|v| !v.is_empty())
    }

    /// Whether `name` is set to `"1"` (the TS flag convention).
    pub fn flag(&self, name: &str) -> bool {
        self.get(name) == Some("1")
    }

    /// A copy with `name` set to `value`.
    #[must_use]
    pub fn with(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars.insert(name.into(), value.into());
        self
    }

    /// All pairs in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.vars.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_are_plain_data() {
        let env = EnvSnapshot::from_pairs([("AIDEN_CONFIG_DIR", "/tmp/x"), ("EMPTY", "")]).with("FLAG", "1");
        assert_eq!(env.get("AIDEN_CONFIG_DIR"), Some("/tmp/x"));
        assert_eq!(env.non_empty("EMPTY"), None);
        assert!(env.flag("FLAG"));
        assert!(!env.flag("MISSING"));
        assert_eq!(env.iter().count(), 3);
    }
}

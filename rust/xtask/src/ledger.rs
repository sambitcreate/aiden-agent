//! The ledger files: `rust/parity/tests.json` (index) and `rust/parity/entries/<shard>.json`.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths::Repo;

/// `tests.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    /// `./tests.schema.json`.
    #[serde(rename = "$schema")]
    pub schema: String,
    /// Always 1.
    pub version: u32,
    /// The TS commit the ledger was seeded against.
    #[serde(rename = "tsBaseline")]
    pub ts_baseline: String,
    /// Shard names; each is `entries/<name>.json`.
    pub shards: Vec<String>,
}

/// A TS case deliberately not ported (yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExcludedCase {
    /// The TS title (`<dynamic>` for a computed one).
    pub title: String,
    /// Why.
    pub reason: String,
    /// When it ports (`v0.1`...`v0.7`), or `n/a` with an `naCategory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    /// `electron-source-grep` for cases that only grep Electron or TS source; `js-runtime-only`
    /// for cases that observe JS runtime machinery with no Rust counterpart; `build-tooling` for
    /// cases that assert the TS npm/CI test plan; `removed-feature` for cases that guard a
    /// TS-removed entry point the Rust API never had; `replaced` for cases another case's Rust
    /// port already proves, named in `coveredBy` (see [`CASE_NA_CATEGORIES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub na_category: Option<String>,
    /// Rust tests (`crate::path::function`) that cover what the case guarded; the checker
    /// requires each to exist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered_by: Vec<String>,
}

/// The TS file a port matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortedAgainst {
    /// TS commit.
    pub commit: String,
    /// SHA-256 of the TS file at that commit.
    pub sha256: String,
}

/// One TS test file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    /// Repo-relative TS path.
    pub ts: String,
    /// Product area.
    pub area: String,
    /// The spec that decides it.
    pub spec: String,
    /// Test kind.
    pub kind: String,
    /// `v0.1`...`v0.7`, `later`, `n/a`.
    pub milestone: String,
    /// `pending`, `partial`, `ported`, `not-applicable`, `ts-ahead`, `ts-removed`.
    pub status: String,
    /// Rust files carrying the port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rust: Vec<String>,
    /// Where the TS test does its full work; absent means both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<Vec<String>>,
    /// Cases not ported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_cases: Vec<ExcludedCase>,
    /// Why it is not applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub na_category: Option<String>,
    /// Rust tests covering a `replaced` file (`crate::module::fn`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered_by: Vec<String>,
    /// Plain-sentence reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The TS digest the port matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ported_against: Option<PortedAgainst>,
}

/// Allowed `area` values.
pub const AREAS: [&str; 17] = [
    "shell",
    "design",
    "settings",
    "agent",
    "storage",
    "transcript",
    "providers",
    "remote",
    "integrations",
    "bots",
    "design-mode",
    "subagents",
    "computer-use",
    "devices",
    "live",
    "build-ci-release",
    "unassigned",
];
/// Allowed `kind` values.
pub const KINDS: [&str; 8] = ["unit", "integration", "contract", "view", "golden", "e2e", "source-contract", "policy"];
/// Allowed `milestone` values.
pub const MILESTONES: [&str; 9] = ["v0.1", "v0.2", "v0.3", "v0.4", "v0.5", "v0.6", "v0.7", "later", "n/a"];
/// Allowed `status` values.
pub const STATUSES: [&str; 6] = ["pending", "partial", "ported", "not-applicable", "ts-ahead", "ts-removed"];
/// Allowed `naCategory` values.
pub const NA_CATEGORIES: [&str; 5] = ["electron-only", "build-tooling", "replaced", "out-of-scope", "removed-feature"];
/// Allowed `naCategory` of an excluded case.
/// `js-runtime-only`: the case observes JS runtime machinery with no Rust counterpart (property
/// getters counting reads, a render throwing into a React error boundary).
/// `build-tooling` (the entry-level category, per case): the case asserts the TS npm script / CI
/// registry plan (build order, lanes), which stays TS.
/// `removed-feature` (the entry-level category, per case): the case guards that an entry point
/// TS removed (for example a native helper's argv operation) is still rejected, and the Rust API
/// never had a selector that could name it.
/// `replaced` (the entry-level category, per case): a Rust test that ports another TS case already
/// proves the same behaviour, so it cannot carry this title too; the case must name it in
/// `coveredBy`.
pub const CASE_NA_CATEGORIES: [&str; 5] =
    ["electron-source-grep", "js-runtime-only", "build-tooling", "removed-feature", "replaced"];
/// Allowed `platforms` values.
pub const PLATFORMS: [&str; 2] = ["macos", "linux"];

/// The whole ledger: index plus shards in index order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    /// `tests.json`.
    pub index: Index,
    /// Shard name to entries.
    pub shards: BTreeMap<String, Vec<Entry>>,
}

impl Ledger {
    /// Load `rust/parity/tests.json` and every shard it lists. Also reports shard files on disk
    /// that the index does not list.
    pub fn load(repo: &Repo) -> Result<(Self, Vec<String>), String> {
        let parity = repo.parity();
        let index: Index = read_json(&parity.join("tests.json"))?;
        let mut shards = BTreeMap::new();
        for name in &index.shards {
            let entries: Vec<Entry> = read_json(&parity.join("entries").join(format!("{name}.json")))?;
            shards.insert(name.clone(), entries);
        }
        let mut unlisted = Vec::new();
        if let Ok(dir) = std::fs::read_dir(parity.join("entries")) {
            for entry in dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(stem) = name.strip_suffix(".json")
                    && !index.shards.iter().any(|s| s == stem)
                {
                    unlisted.push(stem.to_owned());
                }
            }
        }
        unlisted.sort();
        Ok((Self { index, shards }, unlisted))
    }

    /// Write the index and every shard (entries sorted by `ts`), replacing the entries folder.
    pub fn save(&self, repo: &Repo) -> Result<(), String> {
        let parity = repo.parity();
        let entries_dir = parity.join("entries");
        std::fs::create_dir_all(&entries_dir).map_err(|e| format!("{}: {e}", entries_dir.display()))?;
        if let Ok(dir) = std::fs::read_dir(&entries_dir) {
            for entry in dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let stem = name.strip_suffix(".json").unwrap_or(&name);
                if !self.shards.contains_key(stem) {
                    std::fs::remove_file(entry.path()).map_err(|e| format!("{name}: {e}"))?;
                }
            }
        }
        let mut index = self.index.clone();
        index.shards = self.shards.keys().cloned().collect();
        sort_shards(&mut index.shards);
        write_json(&parity.join("tests.json"), &index)?;
        for (name, entries) in &self.shards {
            let mut entries = entries.clone();
            entries.sort_by(|a, b| a.ts.cmp(&b.ts));
            write_json(&entries_dir.join(format!("{name}.json")), &entries)?;
        }
        Ok(())
    }

    /// Every entry with its shard name.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &Entry)> {
        self.shards.iter().flat_map(|(shard, entries)| entries.iter().map(move |e| (shard.as_str(), e)))
    }
}

/// `foundation` first, then v0.1 package shards alphabetically, then `later-*`.
pub fn sort_shards(shards: &mut [String]) {
    shards.sort_by_key(|s| (s != "foundation", s.starts_with("later-"), s.clone()));
}

/// Read a JSON file.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Write pretty JSON with a final newline.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(value).map_err(|e| format!("{}: {e}", path.display()))?;
    text.push('\n');
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

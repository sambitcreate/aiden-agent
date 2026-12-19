//! Port of `main/services/retired-model-scoring-cleanup-core.ts`: delete-only cleanup of what the
//! retired model scoring left on disk. No network, nothing recreated, safe to repeat; one failed
//! deletion is reported and the rest still run.

use std::path::Path;

/// The retired files and credential ids one host stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredModelScoring {
    /// File names in the host's directory.
    pub files: &'static [&'static str],
    /// Credential ids in the host's store.
    pub credential_ids: &'static [&'static str],
}

/// `RETIRED_DESKTOP_MODEL_SCORING`: files in userData, keys in the Pi credential store.
pub const RETIRED_DESKTOP_MODEL_SCORING: RetiredModelScoring = RetiredModelScoring {
    files: &["openrouter-benchmark-cache.json", "artificial-analysis-model-cache.json", "model-pace.json"],
    credential_ids: &["aiden-internal:model-pad-openrouter-benchmarks-v1", "artificial-analysis"],
};

/// `RETIRED_SERVER_MODEL_SCORING`: files in the agent directory, keys in
/// `credentials/insights.json`.
pub const RETIRED_SERVER_MODEL_SCORING: RetiredModelScoring = RetiredModelScoring {
    files: &["aa-insights.json", "openrouter-insights.json"],
    credential_ids: &["aa", "openrouter"],
};

/// The credential store half of the cleanup.
pub trait RetiredCredentials {
    /// Whether the credential is stored, so a missing one costs no store write.
    fn has(&self, id: &str) -> Result<bool, String>;
    /// Delete it.
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// The default file removal: a missing file counts as removed.
pub fn remove_file_forcefully(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `removeRetiredModelScoringData`: the file names and credential ids that could not be removed
/// this time, each also given to `on_failure`.
pub fn remove_retired_model_scoring_data(
    directory: &Path,
    retired: &RetiredModelScoring,
    credentials: &dyn RetiredCredentials,
    remove_file: &dyn Fn(&Path) -> std::io::Result<()>,
    on_failure: &dyn Fn(&str, &str),
) -> Vec<String> {
    let files =
        retired.files.iter().map(|file| (*file, remove_file(&directory.join(file)).map_err(|error| error.to_string())));
    let keys = retired.credential_ids.iter().map(|id| {
        let removed = credentials.has(id).and_then(|stored| if stored { credentials.delete(id) } else { Ok(()) });
        (*id, removed)
    });
    files
        .chain(keys)
        .filter_map(|(item, removed)| {
            let error = removed.err()?;
            on_failure(item, &error);
            Some(item.to_owned())
        })
        .collect()
}

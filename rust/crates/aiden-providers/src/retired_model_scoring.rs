//! Port of `main/services/retired-model-scoring-cleanup-core.ts`: delete-only cleanup of what the
//! retired model scoring and Telegram bridge left on disk. No network, nothing recreated, safe to
//! repeat; one failed deletion is reported and the rest still run.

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

/// `RETIRED_TELEGRAM` (`packages/cli/src/credentials.ts`): what the retired Telegram bridge stored
/// in the server agent directory.
pub const RETIRED_SERVER_TELEGRAM: RetiredModelScoring = RetiredModelScoring {
    files: &[
        "telegram.json",
        "telegram.json.lease.lock",
        "telegram-runtime.json",
        "telegram-runtime.json.lease.lock",
        "telegram-owners",
    ],
    credential_ids: &["telegram"],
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

/// Remove a file, symlink, or directory tree forcefully, treating missing paths as already gone
/// (`fs.rm(path, { recursive: true, force: true })`).
pub fn remove_path_forcefully(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.file_type().is_dir() => match std::fs::remove_dir_all(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
        Ok(_) => remove_file_forcefully(path),
    }
}

/// Whether `name` matches `RETIRED_TELEGRAM_STATE` in userData:
/// `^(?:\.?telegram-(?:runtime|threads|bot-bindings)(?:-[a-z0-9]{1,32})?\.json(?:\..+)?|telegram-(?:owners|bot-outbox|inbox))$`.
pub fn is_retired_telegram_state_name(name: &str) -> bool {
    if matches!(name, "telegram-owners" | "telegram-bot-outbox" | "telegram-inbox") {
        return true;
    }
    let rest = name.strip_prefix('.').unwrap_or(name);
    let Some(rest) = rest
        .strip_prefix("telegram-runtime")
        .or_else(|| rest.strip_prefix("telegram-threads"))
        .or_else(|| rest.strip_prefix("telegram-bot-bindings"))
    else {
        return false;
    };
    let Some((before_json, after_json)) = rest.split_once(".json") else {
        return false;
    };
    let profile_ok = before_json.is_empty()
        || before_json.strip_prefix('-').is_some_and(|profile| {
            (1..=32).contains(&profile.len()) && profile.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    let suffix_ok = after_json.is_empty()
        || (after_json.starts_with('.')
            && after_json.len() >= 2
            && !after_json.contains('\n')
            && !after_json.contains('\r'));
    profile_ok && suffix_ok
}

/// `removeRetiredTelegramData`: remove the Telegram bridge's saved tokens and state files/folders
/// in `directory`; resolves with the file names and `"telegram"` if token deletion failed, never
/// panicking. Chats live elsewhere and stay.
pub fn remove_retired_telegram_data(
    directory: &Path,
    delete_tokens: &dyn Fn() -> Result<(), String>,
    on_failure: &dyn Fn(&str, &str),
) -> Vec<String> {
    struct TelegramTokens<'a>(&'a dyn Fn() -> Result<(), String>);
    impl RetiredCredentials for TelegramTokens<'_> {
        fn has(&self, _id: &str) -> Result<bool, String> {
            Ok(true)
        }
        fn delete(&self, _id: &str) -> Result<(), String> {
            (self.0)()
        }
    }

    let names: Vec<String> = std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| is_retired_telegram_state_name(name))
                .collect()
        })
        .unwrap_or_default();

    let mut failed = Vec::new();
    for file in &names {
        let base = Path::new(file).file_name().map_or_else(|| file.as_str().into(), std::ffi::OsStr::to_os_string);
        if let Err(error) = remove_path_forcefully(&directory.join(base)) {
            let msg = error.to_string();
            on_failure(file, &msg);
            failed.push(file.clone());
        }
    }
    let tokens = TelegramTokens(delete_tokens);
    let token_failed = remove_retired_model_scoring_data(
        directory,
        &RetiredModelScoring { files: &[], credential_ids: &["telegram"] },
        &tokens,
        &remove_path_forcefully,
        on_failure,
    );
    failed.extend(token_failed);
    failed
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

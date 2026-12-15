//! Structural Config inspection evidence beside a Bot's private session
//! (`main/services/bot-routine-events/composio-inspection-file.ts`).

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;
use std::sync::Mutex;

use aiden_bots::issues::store::bot_directory_name;
use aiden_json::{Object, Value};

use crate::connector_watch_composio_probe::{ComposioWatchProbeResult, public_composio_watch_probe_result};
use crate::runtime_scope::{CheckFn, run_blocking_scoped, run_check, spawn_scoped};
use crate::util::{parse_json, write_bytes_atomic_fenced};

/// `COMPOSIO_INSPECTION_FILE`.
pub const COMPOSIO_INSPECTION_FILE: &str = "connector-watch-composio-inspection.json";
const MAX_RECORD_BYTES: usize = 32 * 1024;

/// A filesystem failure with its Node-style code (`ENOENT`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageDiagnosticError {
    pub code: Option<String>,
    pub message: String,
}

impl StorageDiagnosticError {
    pub fn message(message: impl Into<String>) -> Self {
        Self { code: None, message: message.into() }
    }

    pub fn io(error: std::io::Error) -> Self {
        let code = match error.kind() {
            std::io::ErrorKind::NotFound => Some("ENOENT".to_owned()),
            std::io::ErrorKind::PermissionDenied => Some("EACCES".to_owned()),
            _ => None,
        };
        Self { code, message: error.to_string() }
    }
}

impl std::fmt::Display for StorageDiagnosticError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StorageDiagnosticError {}

impl From<std::io::Error> for StorageDiagnosticError {
    fn from(error: std::io::Error) -> Self {
        Self::io(error)
    }
}

/// How one kind of private record is kept, and what its refusals say.
pub(crate) struct RecordRules {
    /// The folder must still resolve to itself, through no symlinked parent.
    pub canonical: bool,
    pub folder_unavailable: &'static str,
    pub folder_changed: &'static str,
    /// The target is a symlink, has other links or isn't a file.
    pub target_unsafe: &'static str,
    pub target_too_large: &'static str,
    pub saved_invalid: &'static str,
    /// The `checkedAt` of a saved record this build can read.
    pub saved_at: fn(&Object) -> Option<i64>,
}

/// One private record about to be published over an older one.
pub(crate) struct PrivateRecord {
    pub directory: PathBuf,
    pub name: &'static str,
    pub text: String,
    pub checked_at: i64,
    pub rules: &'static RecordRules,
}

impl PrivateRecord {
    /// Publishes the record unless a newer one is saved. `current` is asked before and after every
    /// look at the folder, and once more when the staged bytes are durable. Nothing creates the
    /// folder: a removed Bot is never recreated by an inspection that finishes late.
    ///
    /// The work runs to its end on its own task, so a caller that stops waiting neither abandons a
    /// staged file nor blocks an async thread.
    pub(crate) async fn publish(self, current: CheckFn) -> Result<(), StorageDiagnosticError> {
        let write = run_blocking_scoped(move |runtime| {
            self.publish_now(&|| runtime.block_on(run_check(&current)).map_err(StorageDiagnosticError::message))
        });
        let done = spawn_scoped(write).await.map_err(|error| error.to_string()).flatten();
        done.map_err(StorageDiagnosticError::message)?
    }

    fn publish_now(
        &self,
        current: &dyn Fn() -> Result<(), StorageDiagnosticError>,
    ) -> Result<(), StorageDiagnosticError> {
        let Self { directory, rules, .. } = self;
        let file = directory.join(self.name);
        let canonical = || -> Result<bool, StorageDiagnosticError> {
            Ok(!rules.canonical || fs::canonicalize(directory)? == *directory)
        };
        current()?;
        // `symlink_metadata` describes the link itself, so a symlinked folder is not a directory.
        let original = fs::symlink_metadata(directory)?;
        if !original.is_dir() || !canonical()? {
            return Err(StorageDiagnosticError::message(rules.folder_unavailable));
        }
        let check = || -> Result<bool, StorageDiagnosticError> {
            current()?;
            let now = fs::symlink_metadata(directory)?;
            if !now.is_dir() || now.dev() != original.dev() || now.ino() != original.ino() || !canonical()? {
                return Err(StorageDiagnosticError::message(rules.folder_changed));
            }
            let saved = match fs::symlink_metadata(&file) {
                Ok(target) if !target.is_file() || target.nlink() != 1 => {
                    return Err(StorageDiagnosticError::message(rules.target_unsafe));
                }
                Ok(target) if target.len() > MAX_RECORD_BYTES as u64 => {
                    return Err(StorageDiagnosticError::message(rules.target_too_large));
                }
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            current()?;
            Ok(saved)
        };
        if check()? {
            match fs::read(&file) {
                Ok(bytes) => {
                    let saved = parse_json(&String::from_utf8_lossy(&bytes)).ok();
                    let saved_at = saved.as_ref().and_then(Value::as_object).and_then(rules.saved_at);
                    let saved_at = saved_at.ok_or_else(|| StorageDiagnosticError::message(rules.saved_invalid))?;
                    // A slower old check must not replace evidence from one that began more recently.
                    if saved_at >= self.checked_at {
                        return check().map(|_| ());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let refused: Mutex<Option<StorageDiagnosticError>> = Mutex::new(None);
        let fence = || {
            check().map(|_| ()).map_err(|error| {
                let message = error.message.clone();
                *refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error);
                message
            })
        };
        let written = write_bytes_atomic_fenced(&file, self.text.as_bytes(), 0o600, None, Some(&fence));
        let refused = refused.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        written.map_err(|error| refused.unwrap_or_else(|| StorageDiagnosticError::message(error)))
    }
}

/// The record's text: compact JSON, private proof last, and a newline.
pub(crate) fn record_text(
    checked_at: i64,
    status: &str,
    code: &str,
    proof: Option<Value>,
    too_large: &'static str,
) -> Result<String, StorageDiagnosticError> {
    let mut data = Object::new();
    data.insert("version", Value::from(1));
    data.insert("checkedAt", Value::from(checked_at));
    data.insert("status", Value::from(status));
    data.insert("code", Value::from(code));
    if let Some(proof) = proof {
        data.insert("privateProof", proof);
    }
    let text = format!("{}\n", aiden_json::to_string(&Value::Object(data)));
    if text.len() > MAX_RECORD_BYTES {
        return Err(StorageDiagnosticError::message(too_large));
    }
    Ok(text)
}

/// The host-private structural proof as JSON.
pub(crate) fn proof_json<T: serde::Serialize>(proof: &T) -> Result<Value, StorageDiagnosticError> {
    aiden_json::to_value(proof).map_err(|error| StorageDiagnosticError::message(error.to_string()))
}

/// A saved version 1 probe record's `checkedAt`, when its public fields are ones this build knows.
pub(crate) fn saved_probe_at(record: &Object) -> Option<i64> {
    if record.get("version")?.as_i64()? != 1 {
        return None;
    }
    let saved = ComposioWatchProbeResult {
        available: false,
        checked_at: record.get("checkedAt")?.as_i64()?,
        status: record.get("status")?.as_str()?.to_owned(),
        code: record.get("code")?.as_str()?.to_owned(),
        private_proof: None,
    };
    valid_diagnostic(&saved).then_some(saved.checked_at)
}

fn saved_bot_record_at(record: &Object) -> Option<i64> {
    const KEYS: [&str; 5] = ["version", "checkedAt", "status", "code", "privateProof"];
    if record.keys().any(|key| !KEYS.contains(&key.as_str()))
        || record.get("privateProof").is_some_and(|proof| !proof.is_object())
    {
        return None;
    }
    saved_probe_at(record)
}

const BOT_RECORD: RecordRules = RecordRules {
    canonical: true,
    folder_unavailable: "The Bot's private directory is unavailable.",
    folder_changed: "The Bot's private directory changed.",
    target_unsafe: "The inspection record is unsafe.",
    target_too_large: "The saved inspection diagnostic is invalid.",
    saved_invalid: "The saved inspection diagnostic is invalid or from a newer version.",
    saved_at: saved_bot_record_at,
};

fn valid_diagnostic(record: &ComposioWatchProbeResult) -> bool {
    let view = public_composio_watch_probe_result(record);
    record.checked_at == view.checked_at && record.status == view.status && record.code == view.code
}

/// `saveComposioWatchInspection`: structural evidence produced by the probe, kept beside the Bot's
/// private session. The caller holds the Bot's mutation lock.
pub async fn save_composio_watch_inspection(
    profile_dir: &str,
    bot_id: &str,
    result: &ComposioWatchProbeResult,
    assert_current: &CheckFn,
) -> Result<(), StorageDiagnosticError> {
    run_check(assert_current).await.map_err(StorageDiagnosticError::message)?;
    if !valid_diagnostic(result) {
        return Err(StorageDiagnosticError::message("The inspection diagnostic is invalid."));
    }
    let profile = tokio::fs::canonicalize(profile_dir).await?;
    let folder = bot_directory_name(bot_id).map_err(StorageDiagnosticError::message)?;
    let proof = result.private_proof.as_ref().map(proof_json).transpose()?;
    let text =
        record_text(result.checked_at, &result.status, &result.code, proof, "The inspection record is too large.")?;
    let record = PrivateRecord {
        directory: profile.join("bots").join(folder),
        name: COMPOSIO_INSPECTION_FILE,
        text,
        checked_at: result.checked_at,
        rules: &BOT_RECORD,
    };
    record.publish(assert_current.clone()).await
}

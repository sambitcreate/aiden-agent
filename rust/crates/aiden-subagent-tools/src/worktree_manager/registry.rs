//! The registry file of the helpers' worktrees: read strictly, written in one piece.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::Path;

use aiden_subagents::management_v2::parse_subagent_worktree_summary;
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use serde_json::Value;

use super::{SubagentWorktreeRecord, is_git_sha};

/// `validatePersistedRecord`.
fn validate_persisted_record(item: &Value) -> Result<SubagentWorktreeRecord, String> {
    const MALFORMED: &str = "Subagent worktree registry contains a malformed record.";
    let Some(object) = item.as_object() else {
        return Err("Subagent worktree registry contains a non-object record.".to_owned());
    };
    let str_of = |key: &str| object.get(key).and_then(Value::as_str);
    let managed = object.get("managedWorktree").and_then(Value::as_object);
    let ok = object.get("version").and_then(Value::as_u64) == Some(1)
        && str_of("runId").is_some_and(is_safe_subagent_identifier)
        && str_of("chatId").is_some_and(is_safe_subagent_identifier)
        && str_of("workspaceId").is_some_and(is_safe_subagent_identifier)
        && str_of("baseCommitSha").is_some_and(is_git_sha)
        && object.get("createdAt").and_then(Value::as_f64).is_some_and(|n| n.is_finite() && n >= 0.0)
        && str_of("disposition")
            .is_some_and(|d| matches!(d, "active" | "cleaned" | "retained_dirty" | "retained_commits" | "discarded"))
        && object.get("deletionTombstone").is_none_or(Value::is_boolean)
        && object.get("provisionedIgnored").is_none_or(|v| {
            v.as_array().is_some_and(|entries| entries.iter().all(|e| e.as_str().is_some_and(|s| !s.is_empty())))
        })
        && object.get("summary").is_none_or(|s| parse_subagent_worktree_summary(s).is_some())
        && managed.is_some_and(|m| {
            let mstr = |key: &str| m.get(key).and_then(Value::as_str);
            let abs = |key: &str| mstr(key).is_some_and(|p| Path::new(p).is_absolute());
            let uint = |key: &str| m.get(key).and_then(Value::as_u64).is_some_and(|n| n < (1u64 << 53));
            abs("repositoryPath")
                && abs("worktreePath")
                && mstr("branch").is_some_and(|b| !b.is_empty() && !b.starts_with('-'))
                && mstr("createdFromHead").is_some_and(is_git_sha)
                && abs("worktreeGitDir")
                && mstr("ownershipToken").is_some_and(|t| !t.is_empty())
                && uint("worktreeDevice")
                && uint("worktreeInode")
        });
    if !ok {
        return Err(MALFORMED.to_owned());
    }
    serde_json::from_value(item.clone()).map_err(|_| MALFORMED.to_owned())
}

/// `readRegistry`.
pub(super) fn read_registry(file: &Path) -> Result<Vec<SubagentWorktreeRecord>, String> {
    let raw = match std::fs::read_to_string(file) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let Some(records) = parsed
        .as_object()
        .filter(|object| object.get("version").and_then(Value::as_u64) == Some(1))
        .and_then(|object| object.get("records"))
        .and_then(Value::as_array)
    else {
        return Err("Subagent worktree registry is malformed.".to_owned());
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in records {
        let record = validate_persisted_record(item)?;
        if !seen.insert(record.run_id.clone()) {
            return Err("Subagent worktree registry contains duplicate run records.".to_owned());
        }
        out.push(record);
    }
    Ok(out)
}

/// `atomicWriteRegistry`.
pub(super) fn atomic_write_registry(file: &Path, records: &[SubagentWorktreeRecord]) -> Result<(), String> {
    let directory = file.parent().ok_or("Invalid subagent worktree registry path.")?;
    create_private_dir(directory)?;
    let temp = file.with_file_name(format!(
        "{}.{}.tmp",
        file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        uuid::Uuid::new_v4()
    ));
    let payload = serde_json::json!({ "version": 1, "records": records });
    let mut text = serde_json::to_string_pretty(&payload).map_err(|error| error.to_string())?;
    text.push('\n');
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options.open(&temp)?;
        handle.write_all(text.as_bytes())?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&temp, file)
    })();
    if let Err(error) = result {
        drop(std::fs::remove_file(&temp));
        return Err(error.to_string());
    }
    Ok(())
}

pub(super) fn create_private_dir(directory: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory).map_err(|error| error.to_string())
}

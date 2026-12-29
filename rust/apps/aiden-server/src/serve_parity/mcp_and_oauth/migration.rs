//! Moves the MCP servers an old Aiden kept in `mcp.json` to `aiden-mcp.json`
//! (`packages/cli/src/mcp-config-migration.ts`). There is one such migration, at start-up and in
//! `aiden mcp`: it checks every server first and never replaces a file it did not write.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server};
use aiden_mcp::server::{McpServer, parse_mcp_server};
use regex::Regex;
use serde_json::Value;

use super::super::state::{acquire_lease, atomic_json, is_loopback_url, read_json_value};
use super::super::{now_ms, sj_to_aj};

/// The folders whose `mcp.json` this process has dealt with (`migratedMcpDirectories`).
static MIGRATED: LazyLock<Mutex<BTreeSet<PathBuf>>> = LazyLock::new(Mutex::default);

const REPEAT_AFTER_MS: u64 = 60_000;

static SERVER_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$").ok());

/// Whether `server` uses the SSE transport Aiden no longer has (`isRetiredMcpServerEntry`).
pub(super) fn is_retired(server: &Value) -> bool {
    server.get("transport").and_then(Value::as_str) == Some("sse")
}

fn without_retired(servers: &[Value]) -> Vec<&Value> {
    servers.iter().filter(|server| !is_retired(server)).collect()
}

/// Checks one server of `aiden-mcp.json` (`validateMcpServer`).
///
/// # Errors
/// Returns what is wrong with the server.
pub fn validate_mcp_server(server: &Value) -> Result<McpServer, String> {
    let fail = |message: &str| Err(message.to_owned());
    let Some(object) = server.as_object() else { return fail("Invalid MCP server.") };
    if object.contains_key("authProvider") {
        return fail("MCP provider approvals from Aiden Agent do not apply to the CLI.");
    }
    let text = |key: &str| object.get(key).and_then(Value::as_str);
    let id = text("id").unwrap_or_default();
    if id.is_empty() {
        return fail("MCP server needs a string id.");
    }
    if id.starts_with(['+', '-']) {
        return fail("MCP server id cannot begin with '+' or '-'.");
    }
    if !SERVER_ID.as_ref().is_some_and(|pattern| pattern.is_match(id)) {
        return fail("MCP server id must start with a letter or digit and use at most 64 letters, digits, '_' or '-'.");
    }
    let name = text("name").unwrap_or_default().trim();
    if name.is_empty() {
        return fail("MCP server needs a non-empty name.");
    }
    if name.starts_with(['+', '-']) {
        return fail("MCP server name cannot begin with '+' or '-'.");
    }
    if !object.get("enabled").is_some_and(Value::is_boolean) {
        return fail("MCP server needs a boolean enabled flag.");
    }
    match text("transport") {
        Some("stdio") => {
            let args = object
                .get("args")
                .is_none_or(|args| args.as_array().is_some_and(|args| args.iter().all(Value::is_string)));
            if text("command").is_none_or(|command| command.trim().is_empty()) || !args {
                return fail("Invalid MCP stdio command or arguments.");
            }
        }
        Some("http") => {
            let Some(raw) = text("url").filter(|raw| !raw.trim().is_empty()) else {
                return fail("Remote MCP needs a url.");
            };
            let Ok(url) = url::Url::parse(raw) else { return fail("Remote MCP url is not a valid URL.") };
            let secure = url.scheme() == "https" || (url.scheme() == "http" && is_loopback_url(&url));
            let extra = !url.username().is_empty()
                || url.password().is_some_and(|password| !password.is_empty())
                || url.fragment().is_some_and(|fragment| !fragment.is_empty());
            if extra || !secure {
                return fail("Remote MCP needs HTTPS (HTTP is permitted on loopback only).");
            }
        }
        _ => return fail("Unknown MCP transport."),
    }
    let string_map = |value: &Value| value.as_object().is_some_and(|fields| fields.values().all(Value::is_string));
    if ["env", "headers"].iter().any(|key| object.get(*key).is_some_and(|value| !string_map(value))) {
        return fail("MCP env and headers must be string maps.");
    }
    let parsed = parse_mcp_server(&sj_to_aj(server))?;
    assert_mcp_preset_server(&parsed, &McpPresetHost::current())?;
    Ok(parsed)
}

/// The bytes and servers of an old `mcp.json` (`readLegacyMcpSource`). Any other file there belongs
/// to pi and never blocks Aiden: an unusable one gives a warning.
fn read_legacy(legacy: &Path, warnings: &mut Vec<String>) -> Option<(Vec<u8>, Vec<Value>)> {
    let bytes = match fs::read(legacy) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(error) => {
            let code = rustix::io::Errno::from_io_error(&error);
            let code = match code {
                Some(rustix::io::Errno::ACCESS) => "EACCES".to_owned(),
                Some(rustix::io::Errno::ISDIR) => "EISDIR".to_owned(),
                _ => "error".to_owned(),
            };
            warnings.push(format!("aiden: skipped MCP migration; {} is unreadable ({code}).", legacy.display()));
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(Value::Array(servers)) => Some((bytes, servers)),
        Ok(_) => None,
        Err(_) => {
            warnings.push(format!("aiden: skipped MCP migration; {} is not valid JSON.", legacy.display()));
            None
        }
    }
}

fn sync_directory(path: &Path) -> Result<(), String> {
    File::open(path).and_then(|directory| directory.sync_all()).map_err(|error| error.to_string())
}

/// Keeps the exact old bytes, for this person only. A copy an interrupted migration left is fine.
fn back_up(backup: &Path, bytes: &[u8]) -> Result<(), String> {
    match OpenOptions::new().write(true).create_new(true).mode(0o600).open(backup) {
        Ok(mut file) => file.write_all(bytes).and_then(|()| file.sync_all()).map_err(|error| error.to_string()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => match fs::read(backup) {
            Ok(kept) if kept == bytes => Ok(()),
            _ => Err(error.to_string()),
        },
        Err(error) => Err(error.to_string()),
    }
}

/// [`migrate_aiden_mcp_config`], once per folder in this process (`migrateAidenMcpConfigOnce`).
///
/// # Errors
/// As [`migrate_aiden_mcp_config`]. A failed migration is tried again by the next call.
pub fn migrate_aiden_mcp_config_once(agent_dir: &Path) -> Result<Vec<String>, String> {
    let migrated = || MIGRATED.lock().unwrap_or_else(PoisonError::into_inner);
    if migrated().contains(agent_dir) {
        return Ok(Vec::new());
    }
    let warnings = migrate_aiden_mcp_config(agent_dir)?;
    migrated().insert(agent_dir.to_path_buf());
    Ok(warnings)
}

/// Whether the servers of `agent_dir` can be used (`storeFor`), for a caller that only reads
/// `aiden-mcp.json`: with half of the servers missing none is offered, and the reason is printed.
pub(crate) fn mcp_files_ready(agent_dir: &Path) -> bool {
    match migrate_aiden_mcp_config_once(agent_dir) {
        Ok(warnings) => {
            warnings
                .iter()
                .for_each(|warning| eprintln!("{}", aiden_shared::redaction::redact_diagnostic_text(warning)));
            true
        }
        Err(error) => {
            report_mcp_unavailable(&error);
            false
        }
    }
}

/// Says why a chat, a Bot or a scheduled run has no MCP servers. One turn reads them several times,
/// so the same reason is printed at most once a minute.
pub(crate) fn report_mcp_unavailable(error: &str) {
    static LAST: Mutex<Option<(String, i64)>> = Mutex::new(None);
    let now = now_ms();
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if last.as_ref().is_none_or(|(said, at)| said != error || now.abs_diff(*at) >= REPEAT_AFTER_MS) {
        eprintln!("aiden: MCP servers unavailable ({}).", aiden_shared::redaction::redact_diagnostic_text(error));
        *last = Some((error.to_owned(), now));
    }
}

/// Moves the servers of an old `mcp.json` to `aiden-mcp.json`. The old bytes stay in
/// `mcp.pre-pi-1.json`, and a native pi `mcp.json` is left alone. Returns warnings.
///
/// # Errors
/// Returns an error, with both files as they were, when a server is invalid, the two files hold
/// different servers, or another process owns the file.
pub fn migrate_aiden_mcp_config(agent_dir: &Path) -> Result<Vec<String>, String> {
    migrate_aiden_mcp_config_with_hooks(
        agent_dir,
        |server| validate_mcp_server(server).map(|_| ()),
        |source, claimed| fs::rename(source, claimed).map_err(|error| error.to_string()),
    )
}

/// [`migrate_aiden_mcp_config`] with the check of a server and the final rename as parameters.
///
/// # Errors
/// As [`migrate_aiden_mcp_config`].
pub fn migrate_aiden_mcp_config_with_hooks(
    agent_dir: &Path,
    mut validate: impl FnMut(&Value) -> Result<(), String>,
    claim: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let legacy = agent_dir.join("mcp.json");
    let destination = agent_dir.join("aiden-mcp.json");
    let mut warnings = Vec::new();
    // Without anything to migrate no lease is taken: a read never waits for another process.
    if read_legacy(&legacy, &mut warnings).is_none() {
        return Ok(warnings);
    }
    let _lease = acquire_lease(&destination, None)?;
    // Everything below uses this one read.
    let Some((bytes, servers)) = read_legacy(&legacy, &mut warnings) else { return Ok(warnings) };
    without_retired(&servers).into_iter().try_for_each(&mut validate)?;
    let existing = read_json_value(&destination, Value::Null)?;
    if !existing.is_null() {
        let same = existing.as_array().is_some_and(|kept| without_retired(kept) == without_retired(&servers));
        if !same {
            return Err(
                "Both mcp.json and aiden-mcp.json contain Aiden servers. Reconcile them before continuing; neither file was changed."
                    .to_owned(),
            );
        }
    }
    back_up(&agent_dir.join("mcp.pre-pi-1.json"), &bytes)?;
    // The new file first: a stop in between must not lose the servers.
    if existing.is_null() {
        atomic_json(&destination, &Value::Array(servers))?;
    }
    let recovery = agent_dir.join(format!(".mcp-migration-{}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&recovery).map_err(|error| error.to_string())?;
    let claimed = recovery.join("mcp.json");
    if let Err(error) = claim(&legacy, &claimed) {
        fs::remove_dir(&recovery).map_err(|error| error.to_string())?;
        return Err(error);
    }
    let checked = sync_directory(&recovery).and_then(|()| sync_directory(agent_dir)).and_then(|()| {
        // The claimed file stays: a writer that opened it before the rename can still change it.
        match fs::read(&claimed) {
            Ok(kept) if kept == bytes => Ok(()),
            Ok(_) => Err("MCP configuration changed during migration.".to_owned()),
            Err(error) => Err(error.to_string()),
        }
    });
    let Err(error) = checked else { return Ok(warnings) };
    // Puts a file someone else wrote back, unless there is a newer one already.
    match fs::hard_link(&claimed, &legacy) {
        Ok(()) => sync_directory(agent_dir)?,
        Err(restore) if restore.kind() == ErrorKind::AlreadyExists => {}
        Err(restore) => {
            return Err(format!(
                "MCP migration needs reconciliation; the source is preserved at {}. {restore}",
                claimed.display()
            ));
        }
    }
    Err(format!(
        "MCP configuration changed during migration. Reconcile {} and the preserved source at {} before continuing. {error}",
        legacy.display(),
        claimed.display()
    ))
}

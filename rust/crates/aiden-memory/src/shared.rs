//! Shared memory identity between the desktop app and the Aiden CLI (`main/services/memory-shared.ts`).
//!
//! Both surfaces open the same database at `~/.aiden/memory/memory-v1.sqlite` and scope
//! workspace memories by a hash of the canonical folder path rather than a surface-local
//! workspace id.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest as _, Sha256};

/// Redirects the portable config root (`AIDEN_CONFIG_DIR`).
pub const AIDEN_CONFIG_DIR_ENV: &str = "AIDEN_CONFIG_DIR";
/// Basename of the portable root inside a home directory.
pub const AIDEN_DIR_NAME: &str = ".aiden";

/// `canonicalWorkspacePath`: the resolved real path, or the lexically resolved path when the
/// folder no longer exists (a deleted folder must not throw).
pub fn canonical_workspace_path(folder_path: &Path) -> PathBuf {
    std::fs::canonicalize(folder_path).unwrap_or_else(|_| lexical_absolute(folder_path))
}

/// The shared workspace scope id: `ws-<sha256(canonical folder).slice(0,24)>`.
pub fn shared_workspace_scope_id(folder_path: &Path) -> String {
    let canonical = canonical_workspace_path(folder_path);
    format!("ws-{}", hash24(canonical.to_string_lossy().as_bytes()))
}

/// The legacy CLI scope id for a workspace folder (`cli-<sha256(raw path)>`).
pub fn legacy_cli_workspace_scope_id(workspace_root: &Path) -> String {
    format!("cli-{}", hash24(workspace_root.to_string_lossy().as_bytes()))
}

/// Where the shared memory database lives.
///
/// - `AIDEN_CONFIG_DIR` set: `<config dir>/memory`.
/// - The default agent dir (`~/.aiden/agent`, compared after realpath): `~/.aiden/memory`.
/// - Any other agent dir: `<agent dir>/shared-memory`.
pub fn shared_memory_root(
    agent_dir: Option<&Path>,
    home: &Path,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let override_dir = env.get(AIDEN_CONFIG_DIR_ENV).map(|v| v.trim()).filter(|v| !v.is_empty());
    if let Some(override_dir) = override_dir {
        return Ok(aiden_config_dir(override_dir, home)?.join("memory"));
    }
    let home = home.join(AIDEN_DIR_NAME);
    let Some(agent_dir) = agent_dir else { return Ok(home.join("memory")) };
    let canonical = realpath(&lexical_absolute(agent_dir));
    let default_agent = realpath(&home.join("agent"));
    if canonical == default_agent || lexical_absolute(agent_dir) == home.join("agent") {
        return Ok(home.join("memory"));
    }
    Ok(canonical.join("shared-memory"))
}

/// `aidenConfigDir(env)`: an absolute override, else `~/.aiden`.
pub fn aiden_config_dir(override_dir: &str, home: &Path) -> Result<PathBuf, String> {
    let trimmed = override_dir.trim();
    if trimmed.is_empty() {
        return Ok(home.join(AIDEN_DIR_NAME));
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(format!("{AIDEN_CONFIG_DIR_ENV} must be an absolute path; received {override_dir:?}."));
    }
    Ok(lexical_absolute(path))
}

fn hash24(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

fn realpath(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| lexical_absolute(path))
}

/// `path.resolve()`: absolute and lexically normalized (`.`/`..` removed, no symlink reads).
fn lexical_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

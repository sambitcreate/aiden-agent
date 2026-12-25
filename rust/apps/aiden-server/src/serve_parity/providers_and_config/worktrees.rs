//! `aiden worktree list | create | remove` (`worktreeCommand` in `packages/cli/src/git-commands.ts`).
//!
//! `<agentDir>/managed-worktrees.json` says which checkouts this command made, with the identity Git
//! and the file system gave them. Only those can be removed, and only while they are still the same
//! checkout with nothing in it that would be lost.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::managed::GitCreatedWorktree;
use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::serve_parity::state::{acquire_lease, atomic_json, read_json_value};

/// The registry file, shared with the TypeScript CLI.
const REGISTRY_FILE: &str = "managed-worktrees.json";
const USAGE: &str = "Usage: worktree list | create <branch> | remove <managed-path>";

/// `GitCreatedWorktree` as the registry stores it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredWorktree {
    path: PathBuf,
    head: String,
    branch: String,
    #[serde(default)]
    bare: bool,
    #[serde(default)]
    detached: bool,
    current: bool,
    workspace_path: PathBuf,
    repository_path: PathBuf,
    worktree_git_dir: PathBuf,
    ownership_token: String,
    worktree_device: u64,
    worktree_inode: u64,
    created_from_head: String,
}

impl From<&GitCreatedWorktree> for StoredWorktree {
    fn from(created: &GitCreatedWorktree) -> Self {
        Self {
            path: created.path.clone(),
            head: created.head.clone(),
            branch: created.branch.clone(),
            bare: false,
            detached: false,
            current: created.current,
            workspace_path: created.workspace_path.clone(),
            repository_path: created.repository_path.clone(),
            worktree_git_dir: created.worktree_git_dir.clone(),
            ownership_token: created.ownership_token.clone(),
            worktree_device: created.worktree_device,
            worktree_inode: created.worktree_inode,
            created_from_head: created.created_from_head.clone(),
        }
    }
}

/// The CLI's Git service over the caller's environment.
pub(crate) fn cli_git_service(env: &EnvSnapshot) -> GitService {
    let clock = Arc::new(SystemClock::new());
    GitService::new(GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env: env.clone(),
        platform: if cfg!(target_os = "macos") { ExecPlatform::Darwin } else { ExecPlatform::Linux },
        clock: clock.clone(),
        resolver: Arc::new(GitExecutableResolver::system(clock)),
    })
}

/// The registry's entries. Anything but a list is refused, so a damaged file is never replaced.
fn load_entries(registry: &Path) -> Result<Vec<Value>, String> {
    match read_json_value(registry, json!([]))? {
        Value::Array(entries) => Ok(entries),
        _ => Err(format!("Cannot read {}: expected a list of worktrees.", registry.display())),
    }
}

/// Lists, creates and removes the worktrees this command manages under `<agentDir>/worktrees`.
///
/// # Errors
/// Returns an error for wrong arguments, when Git refuses, or when the checkout to remove is not in
/// the registry, was replaced, or still holds work that would be lost.
pub fn worktree_command(agent_dir: &Path, cwd: &Path, args: &[String], env: &EnvSnapshot) -> Result<Value, String> {
    let registry = agent_dir.join(REGISTRY_FILE);
    let target = args.get(1).map(String::as_str).filter(|value| !value.is_empty());
    match (args.first().map_or("list", String::as_str), target) {
        ("list", _) => load_entries(&registry).map(Value::Array),
        ("create", Some(branch)) => create(agent_dir, &registry, cwd, branch, env),
        ("remove", Some(path)) => remove(&registry, path, env),
        _ => Err(USAGE.to_owned()),
    }
}

fn create(agent_dir: &Path, registry: &Path, cwd: &Path, branch: &str, env: &EnvSnapshot) -> Result<Value, String> {
    let _lease = acquire_lease(registry, None)?;
    let mut entries = load_entries(registry)?;
    let git = cli_git_service(env);
    let created = git
        .create_managed_worktree(cwd, &agent_dir.join("worktrees"), branch, None)
        .map_err(|error| error.to_string())?;
    let stored = serde_json::to_value(StoredWorktree::from(&created)).map_err(|error| error.to_string())?;
    entries.push(json!({ "repository": cwd, "created": stored }));
    if let Err(error) = atomic_json(registry, &entries) {
        // A checkout the registry does not know could never be removed with this command.
        return Err(match git.rollback_managed_worktree(cwd, &created, None) {
            Ok(()) => error,
            Err(rollback) => format!("{error} The new worktree is still at {}: {rollback}", created.path.display()),
        });
    }
    Ok(stored)
}

fn remove(registry: &Path, path: &str, env: &EnvSnapshot) -> Result<Value, String> {
    let _lease = acquire_lease(registry, None)?;
    let mut entries = load_entries(registry)?;
    let index = entries
        .iter()
        .position(|entry| entry.pointer("/created/path").and_then(Value::as_str) == Some(path))
        .ok_or_else(|| "Only CLI-managed worktrees can be removed.".to_owned())?;
    let entry = &entries[index];
    let repository = entry
        .get("repository")
        .and_then(Value::as_str)
        .ok_or_else(|| "The registry entry of this worktree has no repository.".to_owned())?;
    let created: StoredWorktree = entry
        .get("created")
        .cloned()
        .ok_or_else(|| "The registry entry of this worktree is incomplete.".to_owned())
        .and_then(|value| {
            serde_json::from_value(value)
                .map_err(|error| format!("The registry entry of this worktree is incomplete: {error}"))
        })?;
    cli_git_service(env)
        .delete_managed_worktree(
            Path::new(repository),
            &created.path,
            &created.branch,
            &created.created_from_head,
            Some(&created.worktree_git_dir),
            Some(&created.ownership_token),
            Some(created.worktree_device),
            Some(created.worktree_inode),
            false,
            None,
        )
        .map_err(|error| error.to_string())?;
    let _removed = entries.remove(index);
    atomic_json(registry, &entries)?;
    Ok(json!({ "removed": created.path }))
}

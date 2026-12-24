//! Port of `main/services/approval-rules/source-workspace.ts` and `resolve-core.ts`: the project
//! workspace a managed worktree came from, whose Block and Ask rules also answer in the worktree.
//!
//! A saved `managedWorktree.sourceWorkspaceId` is a hint, not an authority: it counts only when it
//! names an existing root workspace. Anything else falls back to matching the worktree's folder to
//! one root workspace, and a worktree whose root can't be found asks in every mode, because that
//! root may hold a Block nobody can see.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use aiden_json::Value;

use crate::approval_rules::{ApprovalRule, ApprovalRuleDecision, ApprovalRuleSubject, resolve_approval_rule};
use crate::gate::PageRule;

/// `WorktreeSourceWorkspaceResolution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeSource {
    /// An ordinary workspace, with no source to inherit from.
    NotWorktree,
    /// A managed worktree and its validated root workspace id.
    Resolved(String),
    /// A managed worktree whose root couldn't be validated.
    Unresolved,
}

struct CanonicalPath {
    value: PathBuf,
    /// Whether the path exists, so `value` is its on-disk spelling.
    real: bool,
}

/// `path.resolve` for the absolute paths a workspace record holds.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn canonical_path(target: &Path) -> CanonicalPath {
    let resolved = lexical(target);
    match std::fs::canonicalize(&resolved) {
        Ok(value) => CanonicalPath { value, real: true },
        Err(_) => CanonicalPath { value: resolved, real: false },
    }
}

/// Existing paths already have their on-disk spelling, so only a missing path's fallback is
/// compared without case, and only where file systems usually ignore it.
fn same_canonical_path(left: &CanonicalPath, right: &CanonicalPath) -> bool {
    if left.value == right.value {
        return true;
    }
    let folds_case = cfg!(any(target_os = "macos", windows));
    let folded = |path: &Path| path.to_string_lossy().to_lowercase();
    folds_case && !(left.real && right.real) && folded(&left.value) == folded(&right.value)
}

/// `repositoryRelativePath`, as path components: `None` when `folder` is outside `top`.
fn subfolder_of<'a>(top: &Path, folder: &'a Path) -> Option<Vec<&'a OsStr>> {
    let relative = folder.strip_prefix(top).ok()?;
    relative
        .components()
        .map(|component| match component {
            Component::Normal(segment) => Some(segment),
            _ => None,
        })
        .collect()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn managed(workspace: &Value) -> Option<&Value> {
    workspace.get("managedWorktree").filter(|managed| managed.as_object().is_some())
}

fn is_root_workspace(workspace: &Value) -> bool {
    let set = |key: &str| workspace.get(key) == Some(&Value::Bool(true));
    managed(workspace).is_none() && !set("scratch") && !set("noWorkspace")
}

fn find<'a>(workspaces: &'a [Value], id: &str) -> Option<&'a Value> {
    workspaces.iter().find(|workspace| text(workspace, "id") == Some(id))
}

fn same_repository(left: &Value, right: &Value) -> bool {
    match (text(left, "repositoryPath"), text(right, "repositoryPath")) {
        (Some(left), Some(right)) => {
            same_canonical_path(&canonical_path(Path::new(left)), &canonical_path(Path::new(right)))
        }
        _ => false,
    }
}

/// The one root workspace at the worktree's repository and subfolder. No match, or two workspaces
/// claiming the same folder, is never a guess.
fn find_root_by_path(workspace: &Value, managed: &Value, workspaces: &[Value]) -> Option<String> {
    let worktree = Path::new(text(managed, "worktreePath")?);
    let folder = Path::new(text(workspace, "folderPath")?);
    let repository = canonical_path(Path::new(text(managed, "repositoryPath")?)).value;
    let (real_worktree, real_folder) = (canonical_path(worktree).value, canonical_path(folder).value);
    let (plain_worktree, plain_folder) = (lexical(worktree), lexical(folder));
    let segments =
        subfolder_of(&real_worktree, &real_folder).or_else(|| subfolder_of(&plain_worktree, &plain_folder))?;
    let expected = canonical_path(&segments.iter().fold(repository, |path, segment| path.join(segment)));
    let own_id = text(workspace, "id");
    let mut matches = workspaces.iter().filter(|candidate| {
        text(candidate, "id") != own_id
            && is_root_workspace(candidate)
            && text(candidate, "folderPath")
                .filter(|folder| !folder.is_empty())
                .is_some_and(|folder| same_canonical_path(&expected, &canonical_path(Path::new(folder))))
    });
    let root = text(matches.next()?, "id")?.to_owned();
    matches.next().is_none().then_some(root)
}

fn resolve_root(workspace: &Value, workspaces: &[Value], visited: &mut HashSet<String>) -> Option<String> {
    let managed_record = managed(workspace)?;
    let saved = text(managed_record, "sourceWorkspaceId").map(str::trim).filter(|id| !id.is_empty());
    if let Some(saved) = saved.filter(|id| !visited.contains(*id))
        && let Some(candidate) = find(workspaces, saved)
    {
        if is_root_workspace(candidate) {
            return Some(saved.to_owned());
        }
        if managed(candidate).is_some_and(|parent| same_repository(managed_record, parent)) {
            visited.insert(saved.to_owned());
            if let Some(root) = resolve_root(candidate, workspaces, visited) {
                return Some(root);
            }
        }
    }
    find_root_by_path(workspace, managed_record, workspaces)
}

/// `resolveWorktreeSourceWorkspace`: the root project workspace of `workspace_id`, over every saved
/// workspace record. Nested worktrees walk to the root, with cycles refused.
#[must_use]
pub fn resolve_worktree_source(workspace_id: &str, workspaces: &[Value]) -> WorktreeSource {
    let Some(workspace) = find(workspaces, workspace_id).filter(|workspace| managed(workspace).is_some()) else {
        return WorktreeSource::NotWorktree;
    };
    let mut visited = HashSet::from([workspace_id.to_owned()]);
    match resolve_root(workspace, workspaces, &mut visited) {
        Some(root) => WorktreeSource::Resolved(root),
        None => WorktreeSource::Unresolved,
    }
}

/// The workspace id a new worktree of `source_workspace_id` records as its source: the root project,
/// never an intermediate worktree. `None` when the root can't be found; the record then stays
/// without one and is resolved again by path each time.
#[must_use]
pub fn worktree_source_to_record(source_workspace_id: &str, workspaces: &[Value]) -> Option<String> {
    match resolve_worktree_source(source_workspace_id, workspaces) {
        WorktreeSource::NotWorktree => Some(source_workspace_id.to_owned()),
        WorktreeSource::Resolved(root) => Some(root),
        WorktreeSource::Unresolved => None,
    }
}

/// `resolvePageRuleWithSource`: the rules page's answer for one call. `resolve_source` runs only for
/// a call in a workspace whose source isn't known yet.
pub fn resolve_page_rule_with_source(
    rules: &[ApprovalRule],
    mut subject: ApprovalRuleSubject,
    resolve_source: impl FnOnce(&str) -> WorktreeSource,
) -> Option<PageRule> {
    if let (Some(workspace_id), None) = (&subject.workspace_id, &subject.source_workspace_id) {
        match resolve_source(workspace_id) {
            WorktreeSource::Unresolved => return Some(PageRule::Unreadable),
            WorktreeSource::Resolved(root) => subject.source_workspace_id = Some(root),
            WorktreeSource::NotWorktree => {}
        }
    }
    resolve_approval_rule(rules, &subject).map(|found| match found.decision {
        ApprovalRuleDecision::Allow => PageRule::Allow,
        ApprovalRuleDecision::Ask => PageRule::Ask,
        ApprovalRuleDecision::Block => PageRule::Block,
    })
}

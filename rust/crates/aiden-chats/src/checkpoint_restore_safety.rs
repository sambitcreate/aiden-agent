//! `main/services/checkpoint-restore-safety.ts`: whether a turn's files may be put back.
//!
//! A rollback overwrites the files of a whole checkout, so it is only allowed in a managed worktree
//! that nothing else uses, and whatever cannot be verified refuses.

use std::path::{Path, PathBuf};

use aiden_fs::path_containment::is_path_inside;
use aiden_json::{Object, Value};
use aiden_shared::turn_checkpoints::has_recorded_edits;

/// `CheckpointRestoreSafetyResult["reason"]`, and why nothing was rolled back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollbackRefusal {
    /// `active_generation`.
    ActiveGeneration,
    /// `not_managed_worktree`.
    NotManagedWorktree,
    /// `unverifiable_isolation`: the worktree's own folder.
    UnverifiablePath,
    /// `running_subagent`.
    RunningSubagent,
    /// `child_chat_with_edits`.
    ChildChatWithEdits,
    /// `shared_active_chat`.
    SharedActiveChat,
    /// `unverifiable_isolation`: who else uses the worktree.
    UnverifiableUsers,
    /// `unverifiable_isolation`: the chat moved to another workspace.
    ChatMoved,
    /// `worktree_diverged`.
    WorktreeDiverged,
}

impl RollbackRefusal {
    /// What the person reads.
    pub const fn message(self) -> &'static str {
        match self {
            Self::ActiveGeneration => {
                "Cannot roll back while this chat is actively generating. Stop or wait for the current turn to finish \
                 first."
            }
            Self::NotManagedWorktree => {
                "Rollback is only allowed in an isolated managed worktree so shared repository checkouts are never \
                 overwritten. View the turn diff or copy a reverse patch instead."
            }
            Self::UnverifiablePath => {
                "Aiden could not verify workspace path isolation for this checkout. Rollback was blocked to protect \
                 your files; view the turn diff or copy a reverse patch instead."
            }
            Self::RunningSubagent => {
                "Rollback is blocked because a running subagent shares this worktree. Wait for the subagent to finish, \
                 or view the turn diff / copy a reverse patch instead."
            }
            Self::ChildChatWithEdits => {
                "Rollback is blocked because a child chat with recorded edits shares this worktree. View the turn diff \
                 or copy a reverse patch instead."
            }
            Self::SharedActiveChat => {
                "Rollback is blocked because another active chat shares this worktree checkout. View the turn diff or \
                 copy a reverse patch instead."
            }
            Self::UnverifiableUsers => {
                "Aiden could not verify whether other chats or subagents share this worktree. Rollback was blocked to \
                 protect your files."
            }
            Self::ChatMoved => {
                "Rollback is blocked because this chat is no longer bound to the selected workspace. View the turn \
                 diff or copy a reverse patch instead."
            }
            Self::WorktreeDiverged => {
                "Rollback is blocked because files or HEAD changed after this turn finished. View the turn diff or \
                 copy a reverse patch instead."
            }
        }
    }
}

/// `CheckpointRestoreSafetyChatCandidate`.
#[derive(Debug, Clone, Default)]
pub struct OtherChat {
    /// The chat.
    pub id: String,
    /// The real folder it works in; none when that is not known.
    pub resolved_path: Option<PathBuf>,
    /// It may work there any time.
    pub is_active: bool,
    /// Another chat started it.
    pub is_child: bool,
    /// One of its turns changed files.
    pub has_edits: bool,
}

/// `CheckpointRestoreSafetySubagentCandidate`: a helper that has not ended.
#[derive(Debug, Clone, Default)]
pub struct RunningHelper {
    /// The real folder it works in; none when that is not known.
    pub resolved_path: Option<PathBuf>,
}

/// `CheckpointRestoreSafetyInput`.
#[derive(Debug, Clone, Default)]
pub struct RestoreSafetyInput {
    /// The chat whose turn is rolled back.
    pub target_chat_id: String,
    /// It generates, or is about to.
    pub target_chat_busy: bool,
    /// Its workspace is a worktree Aiden made.
    pub is_managed_worktree: bool,
    /// That worktree's real folder.
    pub target_resolved_path: Option<PathBuf>,
    /// Everyone else.
    pub other_chats: Vec<OtherChat>,
    /// Helpers that have not ended.
    pub helpers: Vec<RunningHelper>,
}

/// `normalizeComparablePath`.
fn comparable(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) if cfg!(any(target_os = "macos", target_os = "windows")) => PathBuf::from(text.to_lowercase()),
        _ => path.to_path_buf(),
    }
}

/// `pathsShareCheckout`: the same folder, or one inside the other.
fn share_checkout(a: &Path, b: &Path) -> bool {
    let (a, b) = (comparable(a), comparable(b));
    is_path_inside(&a, &b) || is_path_inside(&b, &a)
}

/// `evaluateCheckpointRestoreSafety`.
pub fn evaluate_checkpoint_restore_safety(input: &RestoreSafetyInput) -> Result<(), RollbackRefusal> {
    if input.target_chat_busy {
        return Err(RollbackRefusal::ActiveGeneration);
    }
    if !input.is_managed_worktree {
        return Err(RollbackRefusal::NotManagedWorktree);
    }
    let Some(target) = input.target_resolved_path.as_deref().filter(|path| path.is_absolute()) else {
        return Err(RollbackRefusal::UnverifiablePath);
    };
    let shares = |path: Option<&PathBuf>| path.is_none_or(|path| share_checkout(target, path));
    if input.helpers.iter().any(|helper| shares(helper.resolved_path.as_ref())) {
        return Err(RollbackRefusal::RunningSubagent);
    }
    let shared_by = |uses: fn(&OtherChat) -> bool| {
        input
            .other_chats
            .iter()
            .any(|chat| chat.id != input.target_chat_id && uses(chat) && shares(chat.resolved_path.as_ref()))
    };
    if shared_by(|chat| chat.is_child && chat.has_edits) {
        return Err(RollbackRefusal::ChildChatWithEdits);
    }
    if shared_by(|chat| chat.is_active) {
        return Err(RollbackRefusal::SharedActiveChat);
    }
    Ok(())
}

/// `RuntimeCheckpointRestoreSafetyDeps`: what the app knows about its chats and helpers now.
pub trait RollbackSafetySource {
    /// `isChatBusy`.
    fn is_chat_busy(&self, chat_id: &str) -> bool;
    /// Every saved workspace.
    fn workspaces(&self) -> Result<Vec<Object>, String>;
    /// Every saved chat's index row.
    fn chats(&self) -> Result<Vec<Object>, String>;
    /// A saved chat with its messages.
    fn chat(&self, chat_id: &str) -> Result<Option<Object>, String>;
    /// The workspace of every helper that has not ended.
    fn running_helper_workspaces(&self) -> Result<Vec<String>, String>;
}

/// Where a workspace's chats work.
enum Checkout {
    At(PathBuf),
    /// There is no such folder.
    Nowhere,
    /// There may be one.
    Unknown,
}

fn text<'a>(record: &'a Object, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// `managedWorktree.worktreePath ?? folderPath`.
fn checkout_folder(workspace: &Object) -> Option<&Path> {
    let managed = workspace.get("managedWorktree").and_then(Value::as_object);
    managed.and_then(|managed| text(managed, "worktreePath")).or_else(|| text(workspace, "folderPath")).map(Path::new)
}

/// `path` through its links. A folder that is gone is where it would be made again.
fn resolved_checkout(path: Option<&Path>) -> Checkout {
    let Some(path) = path else { return Checkout::Nowhere };
    if !path.is_absolute() {
        return Checkout::Unknown;
    }
    for existing in path.ancestors() {
        match std::fs::symlink_metadata(existing) {
            Ok(_) => {
                let (Ok(real), Ok(rest)) = (std::fs::canonicalize(existing), path.strip_prefix(existing)) else {
                    return Checkout::Unknown;
                };
                return Checkout::At(if rest.as_os_str().is_empty() { real } else { real.join(rest) });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Checkout::Unknown,
        }
    }
    Checkout::Unknown
}

/// The worktree of a managed workspace. The files are written where the workspace's own folder is,
/// so that has to be in the worktree.
fn target_checkout(workspace: &Object) -> Option<PathBuf> {
    let real = |path: &Path| path.is_absolute().then(|| std::fs::canonicalize(path).ok()).flatten();
    let checkout = real(checkout_folder(workspace)?)?;
    let folder = real(Path::new(text(workspace, "folderPath")?))?;
    is_path_inside(&checkout, &folder).then_some(checkout)
}

/// `checkTurnRollbackSafety`: every check of the turn's chat and of whoever else could use its
/// worktree, in main's order.
///
/// main also refuses for every idle chat whose workspace was removed from Aiden, wherever it was,
/// and for every chat of a workspace whose folder is gone. Neither can work in this worktree.
pub fn check_turn_rollback_safety(
    source: &dyn RollbackSafetySource,
    chat_id: &str,
    workspace: &Object,
) -> Result<(), RollbackRefusal> {
    let managed = workspace.get("managedWorktree").is_some_and(Value::is_object);
    let mut input = RestoreSafetyInput {
        target_chat_id: chat_id.to_owned(),
        target_chat_busy: source.is_chat_busy(chat_id),
        is_managed_worktree: managed,
        target_resolved_path: managed.then_some(workspace).and_then(target_checkout),
        ..RestoreSafetyInput::default()
    };
    // Without these there is nothing to compare the others with.
    evaluate_checkpoint_restore_safety(&input)?;
    others(source, &mut input).map_err(|_unreadable| RollbackRefusal::UnverifiableUsers)?;
    evaluate_checkpoint_restore_safety(&input)
}

fn others(source: &dyn RollbackSafetySource, input: &mut RestoreSafetyInput) -> Result<(), String> {
    let checkouts: std::collections::HashMap<String, Checkout> = source
        .workspaces()?
        .iter()
        .filter_map(|workspace| {
            Some((text(workspace, "id")?.to_owned(), resolved_checkout(checkout_folder(workspace))))
        })
        .collect();
    for meta in source.chats()? {
        let Some(id) = text(&meta, "id").filter(|id| *id != input.target_chat_id) else { continue };
        let busy = source.is_chat_busy(id);
        let owned = meta.get("owner").is_some_and(|owner| !matches!(owner, Value::Null));
        let Some(workspace_id) = text(&meta, "workspaceId").filter(|_| busy || !owned) else { continue };
        let resolved_path = match checkouts.get(workspace_id) {
            Some(Checkout::At(path)) => Some(path.clone()),
            Some(Checkout::Unknown) => None,
            // It has no folder to work in; a reply that runs anyway began in one.
            Some(Checkout::Nowhere) | None if busy => None,
            Some(Checkout::Nowhere) | None => continue,
        };
        let is_child = meta.get("startedBy").is_some_and(Value::is_object);
        let has_edits = busy || (is_child && has_recorded_edits(source.chat(id)?.as_ref()));
        let ephemeral = meta.get("ephemeral") == Some(&Value::Bool(true));
        input.other_chats.push(OtherChat {
            id: id.to_owned(),
            resolved_path,
            is_active: busy || !ephemeral,
            is_child,
            has_edits,
        });
    }
    input.helpers = source
        .running_helper_workspaces()?
        .iter()
        .map(|workspace_id| RunningHelper {
            resolved_path: match checkouts.get(workspace_id) {
                Some(Checkout::At(path)) => Some(path.clone()),
                _ => None,
            },
        })
        .collect();
    Ok(())
}

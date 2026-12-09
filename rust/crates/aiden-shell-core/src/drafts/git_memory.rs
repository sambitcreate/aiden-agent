//! Per-workspace memory of how the last draft there chose to run
//! (TS `renderer/lib/chat-draft-git-memory.ts`, plus `resolveWorktreeDefaults` from
//! `renderer/shared/worktree-on-send.ts`). A UI preference: it fails soft.

use aiden_json::{Value, json};

use crate::storage::KeyValueStorage;

/// TS `ChatDraftGitMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatDraftGitMode {
    /// `checkout`: run in this checkout.
    #[default]
    Checkout,
    /// `worktree`: a new worktree created on first send.
    Worktree,
}

impl ChatDraftGitMode {
    /// TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Checkout => "checkout",
            Self::Worktree => "worktree",
        }
    }
}

/// TS `ChatDraftGitMemory`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatDraftGitMemory {
    /// Mode.
    pub git_mode: ChatDraftGitMode,
    /// Remembered base.
    pub base_ref: Option<String>,
    /// Remembered from-origin choice.
    pub from_origin: Option<bool>,
}

/// TS `CHAT_DRAFT_GIT_MEMORY_KEY`.
pub const CHAT_DRAFT_GIT_MEMORY_KEY: &str = "aiden-agent.draftGitMemory.v1";
/// TS `CHAT_DRAFT_GIT_MEMORY_LIMIT`.
pub const CHAT_DRAFT_GIT_MEMORY_LIMIT: usize = 100;
const MAX_REF_LENGTH: usize = 200;

fn parse_entry(value: &Value) -> Option<ChatDraftGitMemory> {
    let record = value.as_object()?;
    let git_mode = match record.get("gitMode").and_then(Value::as_str) {
        Some("checkout") => ChatDraftGitMode::Checkout,
        Some("worktree") => ChatDraftGitMode::Worktree,
        _ => return None,
    };
    let base_ref = record
        .get("baseRef")
        .and_then(Value::as_js_string)
        .filter(|r| !r.is_empty() && r.utf16_len() <= MAX_REF_LENGTH)
        .map(|r| r.as_str().to_owned());
    Some(ChatDraftGitMemory { git_mode, base_ref, from_origin: record.get("fromOrigin").and_then(Value::as_bool) })
}

fn entry_value(memory: &ChatDraftGitMemory) -> Value {
    let mut object = aiden_json::Object::new();
    object.insert("gitMode", Value::from(memory.git_mode.as_str()));
    if let Some(base_ref) = &memory.base_ref {
        object.insert("baseRef", Value::from(base_ref.as_str()));
    }
    if let Some(from_origin) = memory.from_origin {
        object.insert("fromOrigin", Value::Bool(from_origin));
    }
    Value::Object(object)
}

fn read_all(storage: Option<&dyn KeyValueStorage>) -> Vec<(String, ChatDraftGitMemory)> {
    let Some(storage) = storage else { return Vec::new() };
    let Ok(raw) = storage.get_item(CHAT_DRAFT_GIT_MEMORY_KEY) else { return Vec::new() };
    let Ok(parsed) = aiden_json::parse(raw.as_deref().unwrap_or("null")) else { return Vec::new() };
    let Some(items) = parsed.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let pair = item.as_array()?;
            let id = pair.first()?.as_str().filter(|id| !id.is_empty())?;
            Some((id.to_owned(), parse_entry(pair.get(1)?)?))
        })
        .collect()
}

/// TS `readChatDraftGitMemory`: This checkout when nothing is remembered.
#[must_use]
pub fn read_chat_draft_git_memory(workspace_id: &str, storage: Option<&dyn KeyValueStorage>) -> ChatDraftGitMemory {
    read_all(storage).into_iter().find(|(id, _)| id == workspace_id).map(|(_, m)| m).unwrap_or_default()
}

/// TS `rememberChatDraftGitMemory`: most recent first, at most 100 workspaces.
pub fn remember_chat_draft_git_memory(
    workspace_id: &str,
    memory: &ChatDraftGitMemory,
    storage: Option<&dyn KeyValueStorage>,
) {
    let Some(store) = storage.filter(|_| !workspace_id.is_empty()) else { return };
    let Some(entry) = parse_entry(&entry_value(memory)) else { return };
    let mut entries: Vec<(String, ChatDraftGitMemory)> =
        read_all(storage).into_iter().filter(|(id, _)| id != workspace_id).collect();
    entries.insert(0, (workspace_id.to_owned(), entry));
    entries.truncate(CHAT_DRAFT_GIT_MEMORY_LIMIT);
    let value = Value::Array(entries.iter().map(|(id, m)| json!([id, entry_value(m)])).collect());
    // Sending still works when storage is unavailable.
    let _ignored = store.set_item(CHAT_DRAFT_GIT_MEMORY_KEY, &aiden_json::to_string(&value));
}

/// TS `DraftWorktreeRepositoryState`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftWorktreeRepositoryState {
    /// Local branches.
    pub branches: Vec<String>,
    /// Remote-tracking branches.
    pub remote_branches: Option<Vec<String>>,
    /// Current branch.
    pub current: Option<String>,
    /// Default branch.
    pub default_branch: Option<String>,
    /// Has a remote.
    pub has_remote: Option<bool>,
    /// No commits yet.
    pub unborn: bool,
}

/// A worktree base and from-origin choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeDefaults {
    /// Base ref.
    pub base_ref: String,
    /// Fetch from the upstream remote first.
    pub from_origin: bool,
}

/// TS `resolveWorktreeDefaults` / `resolveDraftWorktreeDefaults`: the remembered base while it
/// exists, else the default, current or first branch; from origin when a remote exists.
#[must_use]
pub fn resolve_draft_worktree_defaults(
    memory: &ChatDraftGitMemory,
    repository: &DraftWorktreeRepositoryState,
) -> Option<WorktreeDefaults> {
    if repository.unborn {
        return None;
    }
    let remotes = repository.remote_branches.as_deref().unwrap_or(&[]);
    let exists = |r: &&String| repository.branches.contains(r) || remotes.contains(r);
    let base_ref =
        [&memory.base_ref, &repository.default_branch, &repository.current, &repository.branches.first().cloned()]
            .into_iter()
            .flatten()
            .find(exists)?
            .clone();
    let has_remote = repository.has_remote.unwrap_or(!remotes.is_empty());
    Some(WorktreeDefaults { base_ref, from_origin: has_remote && memory.from_origin.unwrap_or(true) })
}

/// The cached `GitInfo` fields [`seed_draft_worktree_from_git_info`] reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DraftWorktreeGitInfoSeed<'a> {
    /// The folder is a repository.
    pub is_repo: bool,
    /// Its current branch.
    pub branch: Option<&'a str>,
    /// A detached HEAD.
    pub detached: bool,
    /// No commits yet.
    pub unborn: bool,
    /// The repository's default branch.
    pub default_branch: Option<&'a str>,
    /// A remote exists.
    pub has_remote: bool,
}

/// TS `seedDraftWorktreeFromGitInfo`: a New worktree draft's base from cached Git info, so the
/// composer can send before the branch list arrives. `git:branches` still verifies or repairs the
/// base later ([`resolve_draft_worktree_defaults`]).
#[must_use]
pub fn seed_draft_worktree_from_git_info(
    memory: &ChatDraftGitMemory,
    git: Option<&DraftWorktreeGitInfoSeed<'_>>,
) -> Option<WorktreeDefaults> {
    let git = git.filter(|git| git.is_repo && !git.unborn)?;
    let base_ref = memory
        .base_ref
        .clone()
        .or_else(|| git.default_branch.map(str::to_owned))
        .or_else(|| (!git.detached).then(|| git.branch.map(str::to_owned)).flatten())?;
    Some(WorktreeDefaults { base_ref, from_origin: git.has_remote && memory.from_origin.unwrap_or(true) })
}

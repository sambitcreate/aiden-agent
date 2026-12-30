//! Evidence-backed refinement overlays: the profile-side store (`agent-refinement-store.ts`) and
//! the user-initiated proposal service (`agent-refinement-service.ts`).
//!
//! The store keeps the active overlay and up to 10 revision snapshots under
//! `<profileRoot>/subagent-refinements/<scopeKey>/<agentName>/{current.md,meta.json,revisions/<rev>.md}`
//! with `0o600` files, `0o700` directories, atomic writes and no-follow reads, and validates every
//! overlay it reads or writes. Base `.aiden/agents/*.md` and `~/.aiden/agents/*.md` files are never
//! modified.
//!
//! The service projects only closed, sanitized metadata from recent terminal runs, asks one
//! tool-free model call for a proposal (never automatically: only when the person clicks
//! "Suggest refinement from recent runs…"), and accepts strict JSON only.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_pi_ai::{AssistantMessage, Content, Context, Message, MessageContent, StopReason, UserMessage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::custom_agents::{
    MAX_SUBAGENT_REFINEMENT_BYTES, MAX_SUBAGENT_REFINEMENT_CHARS, escape_refinement_prompt_text,
    is_valid_custom_agent_name, validate_subagent_refinement_text,
};
use crate::model_selection::{SubagentResponseModelVerification, verify_subagent_response_model};
use crate::safe_text::sanitize_subagent_text;
use crate::wire::{SubagentRunSnapshotV2, SubagentRunStateV2};

pub const SUBAGENT_REFINEMENTS_DIRNAME: &str = "subagent-refinements";
pub const MAX_SUBAGENT_REFINEMENT_REVISIONS: usize = 10;
pub const MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS: usize = 160;
pub const MAX_REFINEMENT_EVIDENCE_RUNS: usize = 10;
pub const REFINEMENT_PROPOSAL_MAX_TOKENS: u32 = 700;
pub const REFINEMENT_PROPOSAL_TIMEOUT_MS: u64 = 30_000;

const CURRENT_FILENAME: &str = "current.md";
const META_FILENAME: &str = "meta.json";
const REVISIONS_DIRNAME: &str = "revisions";
const MAX_META_BYTES: usize = 32 * 1024;
const DEFAULT_SUMMARY: &str = "Applied refinement overlay";

// ---------------------------------------------------------------------------------------------
// Views

/// `SubagentRefinementRevisionView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRefinementRevisionView {
    pub revision_id: String,
    pub created_at: i64,
    pub summary: String,
    pub char_count: usize,
}

/// `LoadedSubagentRefinement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSubagentRefinement {
    pub agent_name: String,
    pub scope_key: String,
    pub readable: bool,
    pub unreadable_reason: Option<String>,
    pub active_text: Option<String>,
    pub active_revision_id: Option<String>,
    pub updated_at: Option<i64>,
    pub revisions: Vec<SubagentRefinementRevisionView>,
}

/// `RefinementMutationOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefinementMutationOutcome {
    pub loaded: LoadedSubagentRefinement,
    pub previous_text: Option<String>,
    pub previous_revision_id: Option<String>,
}

/// `SubagentRefinementView` (`subagentRefinementView(loaded, { enabled, recentRunCount })`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRefinementView {
    pub enabled: bool,
    pub agent_name: String,
    pub scope_key: String,
    pub readable: bool,
    pub unreadable_reason: Option<String>,
    pub active_text: Option<String>,
    pub active_revision_id: Option<String>,
    pub updated_at: Option<i64>,
    pub revisions: Vec<SubagentRefinementRevisionView>,
    pub recent_run_count: usize,
    pub max_chars: usize,
}

/// `subagentRefinementView`.
pub fn subagent_refinement_view(
    loaded: &LoadedSubagentRefinement,
    enabled: bool,
    recent_run_count: usize,
) -> SubagentRefinementView {
    SubagentRefinementView {
        enabled,
        agent_name: loaded.agent_name.clone(),
        scope_key: loaded.scope_key.clone(),
        readable: loaded.readable,
        unreadable_reason: loaded.unreadable_reason.clone(),
        active_text: if loaded.readable { loaded.active_text.clone() } else { None },
        active_revision_id: if loaded.readable { loaded.active_revision_id.clone() } else { None },
        updated_at: loaded.updated_at,
        revisions: loaded.revisions.clone(),
        recent_run_count,
        max_chars: MAX_SUBAGENT_REFINEMENT_CHARS,
    }
}

// ---------------------------------------------------------------------------------------------
// Validation helpers

/// `REVISION_ID_PATTERN = /^[a-z0-9][a-z0-9_-]{3,63}$/u`.
pub fn is_valid_refinement_revision_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (4..=64).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// `DISALLOWED_CONTROL_CHAR` of `agent-refinement-validator.ts`.
fn is_disallowed_summary_char(c: char) -> bool {
    let u = c as u32;
    matches!(u, 0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f..=0x9f | 0x061c | 0x200e | 0x200f | 0x2028..=0x202e | 0x2066..=0x2069)
}

/// `sanitizeRefinementSummary`.
pub fn sanitize_refinement_summary(raw: Option<&str>) -> String {
    let Some(raw) = raw else { return DEFAULT_SUMMARY.to_owned() };
    let no_newlines = raw.replace("\r\n", " ").replace('\r', " ");
    let stripped: String = no_newlines.chars().filter(|c| !is_disallowed_summary_char(*c)).collect();
    let cleaned = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return DEFAULT_SUMMARY.to_owned();
    }
    // `slice(0, N)` counts UTF-16 units.
    let mut out = String::new();
    let mut units = 0;
    for c in cleaned.chars() {
        units += c.len_utf16();
        if units > MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS {
            break;
        }
        out.push(c);
    }
    out
}

/// `assertValidSubagentMemoryKey(scopeKey, agentName)`.
fn assert_valid_key(scope_key: &str, agent_name: &str) -> Result<(), String> {
    let scope_ok = scope_key == "user"
        || (scope_key.len() == 64 && scope_key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    if !scope_ok || !is_valid_custom_agent_name(agent_name) {
        return Err("Invalid subagent memory key.".to_owned());
    }
    Ok(())
}

/// `assertNoSymlinkSegments(root, target)`: no existing segment between the root and the target
/// may be a symbolic link.
fn assert_no_symlink_segments(root: &Path, target: &Path) -> Result<(), String> {
    let rel = target.strip_prefix(root).map_err(|_| "Subagent storage path escaped its root.".to_owned())?;
    let mut current = root.to_path_buf();
    if std::fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("Symlinks are forbidden inside subagent profile storage.".to_owned());
    }
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return Err("Subagent storage path escaped its root.".to_owned());
        };
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err("Symlinks are forbidden inside subagent profile storage.".to_owned());
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

enum ReadOutcome {
    Missing,
    Ok { content: String, mtime_ms: i64 },
    Unreadable(String),
}

/// `readBoundedFileNoFollow`.
fn read_bounded_no_follow(root: &Path, file: &Path, max_bytes: usize) -> ReadOutcome {
    if let Err(reason) = assert_no_symlink_segments(root, file) {
        return ReadOutcome::Unreadable(reason);
    }
    let meta = match std::fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return ReadOutcome::Missing,
        Err(err) => return ReadOutcome::Unreadable(err.to_string()),
    };
    if meta.file_type().is_symlink() {
        return ReadOutcome::Unreadable("Symlinks are forbidden inside subagent profile storage.".to_owned());
    }
    if !meta.file_type().is_file() {
        return ReadOutcome::Unreadable("Refinement file is not a regular file.".to_owned());
    }
    if meta.len() as usize > max_bytes {
        return ReadOutcome::Unreadable(format!("Refinement file exceeds {max_bytes} bytes."));
    }
    let open = rustix::fs::open(
        file,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    );
    let fd = match open {
        Ok(fd) => fd,
        Err(err) if err == rustix::io::Errno::NOENT => return ReadOutcome::Missing,
        Err(err) => return ReadOutcome::Unreadable(err.to_string()),
    };
    let mut handle = std::fs::File::from(fd);
    let mut bytes = Vec::new();
    if let Err(err) = (&mut handle).take(max_bytes as u64 + 1).read_to_end(&mut bytes) {
        return ReadOutcome::Unreadable(err.to_string());
    }
    if bytes.len() > max_bytes {
        return ReadOutcome::Unreadable(format!("Refinement file exceeds {max_bytes} bytes."));
    }
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64);
    match String::from_utf8(bytes) {
        Ok(content) => ReadOutcome::Ok { content, mtime_ms },
        Err(_) => ReadOutcome::Unreadable("Refinement file is not valid UTF-8.".to_owned()),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredMeta {
    version: u8,
    active_revision_id: Option<String>,
    updated_at: Option<i64>,
    revisions: Vec<SubagentRefinementRevisionView>,
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    obj.len() == keys.len() && keys.iter().all(|k| obj.contains_key(*k))
}

/// `parseMetaJson`.
fn parse_meta_json(raw: &str) -> Option<StoredMeta> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let obj = parsed.as_object()?;
    if !has_exact_keys(obj, &["version", "activeRevisionId", "updatedAt", "revisions"]) {
        return None;
    }
    if obj.get("version")?.as_f64()? != 1.0 {
        return None;
    }
    let active = match obj.get("activeRevisionId")? {
        Value::Null => None,
        Value::String(s) if is_valid_refinement_revision_id(s) => Some(s.clone()),
        _ => return None,
    };
    let updated_at = match obj.get("updatedAt")? {
        Value::Null => None,
        Value::Number(n) => Some(n.as_f64().filter(|f| f.is_finite())?.floor() as i64),
        _ => return None,
    };
    let list = obj.get("revisions")?.as_array()?;
    if list.len() > MAX_SUBAGENT_REFINEMENT_REVISIONS {
        return None;
    }
    let mut revisions = Vec::new();
    for item in list {
        let item = item.as_object()?;
        if !has_exact_keys(item, &["revisionId", "createdAt", "summary", "charCount"]) {
            return None;
        }
        let revision_id = item.get("revisionId")?.as_str().filter(|s| is_valid_refinement_revision_id(s))?;
        let created_at = item.get("createdAt")?.as_f64().filter(|f| f.is_finite())?;
        let summary = item.get("summary")?.as_str()?;
        let char_count = item.get("charCount")?.as_f64().filter(|f| f.is_finite())?;
        revisions.push(SubagentRefinementRevisionView {
            revision_id: revision_id.to_owned(),
            created_at: created_at.floor() as i64,
            summary: sanitize_refinement_summary(Some(summary)),
            char_count: char_count.floor().max(0.0) as usize,
        });
    }
    Some(StoredMeta { version: 1, active_revision_id: active, updated_at, revisions })
}

fn to_base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn write_private(path: &Path, data: &str) -> Result<(), String> {
    write_file_atomic(
        path,
        data.as_bytes(),
        WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() },
    )
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// Store

type Flag = Arc<dyn Fn() -> bool + Send + Sync>;
type Now = Arc<dyn Fn() -> i64 + Send + Sync>;
type RandomHex = Arc<dyn Fn() -> String + Send + Sync>;

/// `createSubagentRefinementStore`.
pub struct SubagentRefinementStore {
    profile_root: PathBuf,
    is_enabled: Flag,
    now: Now,
    random_hex: RandomHex,
    /// `createKeyedLock`: mutations run one at a time.
    lock: Mutex<()>,
}

impl std::fmt::Debug for SubagentRefinementStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentRefinementStore").field("profile_root", &self.profile_root).finish_non_exhaustive()
    }
}

/// `subagentRefinementsRootDir(profileRoot)`.
pub fn subagent_refinements_root_dir(profile_root: &Path) -> PathBuf {
    profile_root.join(SUBAGENT_REFINEMENTS_DIRNAME)
}

impl SubagentRefinementStore {
    /// `random_hex` gives the 8 hex characters of `randomBytes(4)`.
    pub fn new(profile_root: impl Into<PathBuf>, is_enabled: Flag, now: Now, random_hex: RandomHex) -> Self {
        let profile_root = profile_root.into();
        // `registerProtectedRoot`: coding tools refuse to write the overlays directly.
        if profile_root.is_absolute() {
            aiden_tools::coding::add_protected_agent_config_roots(&[subagent_refinements_root_dir(&profile_root)]);
        }
        Self { profile_root, is_enabled, now, random_hex, lock: Mutex::new(()) }
    }

    fn dirs(&self, scope_key: &str, agent_name: &str) -> Result<(PathBuf, PathBuf), String> {
        assert_valid_key(scope_key, agent_name)?;
        let root = subagent_refinements_root_dir(&self.profile_root);
        let agent = root.join(scope_key).join(agent_name);
        if !agent.starts_with(&root) {
            return Err("Subagent refinement path escaped profile refinements root.".to_owned());
        }
        Ok((root, agent))
    }

    fn revision_path(agent_dir: &Path, revision_id: &str) -> Result<PathBuf, String> {
        if !is_valid_refinement_revision_id(revision_id) {
            return Err("Invalid refinement revision ID.".to_owned());
        }
        Ok(agent_dir.join(REVISIONS_DIRNAME).join(format!("{revision_id}.md")))
    }

    fn unreadable(scope_key: &str, agent_name: &str, reason: String) -> LoadedSubagentRefinement {
        LoadedSubagentRefinement {
            agent_name: agent_name.to_owned(),
            scope_key: scope_key.to_owned(),
            readable: false,
            unreadable_reason: Some(reason),
            active_text: None,
            active_revision_id: None,
            updated_at: None,
            revisions: Vec::new(),
        }
    }

    /// `load(scopeKey, agentName)`.
    pub fn load(&self, scope_key: &str, agent_name: &str) -> Result<LoadedSubagentRefinement, String> {
        let (root, agent_dir) = self.dirs(scope_key, agent_name)?;
        let current = read_bounded_no_follow(&root, &agent_dir.join(CURRENT_FILENAME), MAX_SUBAGENT_REFINEMENT_BYTES);
        let meta_raw = read_bounded_no_follow(&root, &agent_dir.join(META_FILENAME), MAX_META_BYTES);
        if let ReadOutcome::Unreadable(reason) = current {
            return Ok(Self::unreadable(scope_key, agent_name, reason));
        }
        let meta = match meta_raw {
            ReadOutcome::Unreadable(reason) => return Ok(Self::unreadable(scope_key, agent_name, reason)),
            ReadOutcome::Missing => {
                StoredMeta { version: 1, active_revision_id: None, updated_at: None, revisions: Vec::new() }
            }
            ReadOutcome::Ok { content, .. } => match parse_meta_json(&content) {
                Some(meta) => meta,
                None => {
                    return Ok(Self::unreadable(
                        scope_key,
                        agent_name,
                        "Refinement metadata file is corrupted.".to_owned(),
                    ));
                }
            },
        };
        let (content, mtime_ms) = match current {
            ReadOutcome::Missing => {
                return Ok(LoadedSubagentRefinement {
                    agent_name: agent_name.to_owned(),
                    scope_key: scope_key.to_owned(),
                    readable: true,
                    unreadable_reason: None,
                    active_text: None,
                    active_revision_id: None,
                    updated_at: meta.updated_at,
                    revisions: meta.revisions,
                });
            }
            ReadOutcome::Ok { content, mtime_ms } => (content, mtime_ms),
            ReadOutcome::Unreadable(_) => unreachable!("handled above"),
        };
        match validate_subagent_refinement_text(&content) {
            Err(error) => Ok(LoadedSubagentRefinement {
                agent_name: agent_name.to_owned(),
                scope_key: scope_key.to_owned(),
                readable: false,
                unreadable_reason: Some(format!("Stored refinement failed validation: {error}")),
                active_text: None,
                active_revision_id: None,
                updated_at: Some(meta.updated_at.unwrap_or(mtime_ms)),
                revisions: meta.revisions,
            }),
            Ok(text) => Ok(LoadedSubagentRefinement {
                agent_name: agent_name.to_owned(),
                scope_key: scope_key.to_owned(),
                readable: true,
                unreadable_reason: None,
                active_text: Some(text),
                active_revision_id: meta.active_revision_id,
                updated_at: Some(meta.updated_at.unwrap_or(mtime_ms)),
                revisions: meta.revisions,
            }),
        }
    }

    fn outcome(
        &self,
        scope_key: &str,
        agent_name: &str,
        prior: &LoadedSubagentRefinement,
    ) -> Result<RefinementMutationOutcome, String> {
        Ok(RefinementMutationOutcome {
            loaded: self.load(scope_key, agent_name)?,
            previous_text: if prior.readable { prior.active_text.clone() } else { None },
            previous_revision_id: if prior.readable { prior.active_revision_id.clone() } else { None },
        })
    }

    fn write_meta(path: &Path, meta: &StoredMeta) -> Result<(), String> {
        let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
        write_private(path, &text)
    }

    /// `apply(scopeKey, agentName, text, summary?)`.
    pub fn apply(
        &self,
        scope_key: &str,
        agent_name: &str,
        raw_text: &str,
        raw_summary: Option<&str>,
    ) -> Result<RefinementMutationOutcome, String> {
        if !(self.is_enabled)() {
            return Err("Subagent refinements are disabled.".to_owned());
        }
        let text = validate_subagent_refinement_text(raw_text)?;
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, agent_dir) = self.dirs(scope_key, agent_name)?;
        let prior = self.load(scope_key, agent_name)?;
        let created_at = (self.now)();
        let revision_id = format!("rev-{}-{}", to_base36(created_at.max(0) as u64), (self.random_hex)());
        let summary = sanitize_refinement_summary(raw_summary);
        let revision_path = Self::revision_path(&agent_dir, &revision_id)?;
        let current_path = agent_dir.join(CURRENT_FILENAME);
        let meta_path = agent_dir.join(META_FILENAME);
        assert_no_symlink_segments(&root, &revision_path)?;
        assert_no_symlink_segments(&root, &current_path)?;
        assert_no_symlink_segments(&root, &meta_path)?;
        write_private(&revision_path, &text)?;
        write_private(&current_path, &text)?;
        let mut next = vec![SubagentRefinementRevisionView {
            revision_id: revision_id.clone(),
            created_at,
            summary,
            // `text.length`: UTF-16 units.
            char_count: text.encode_utf16().count(),
        }];
        if prior.readable {
            next.extend(prior.revisions.iter().cloned());
        }
        let pruned: Vec<SubagentRefinementRevisionView> =
            next.iter().skip(MAX_SUBAGENT_REFINEMENT_REVISIONS).cloned().collect();
        next.truncate(MAX_SUBAGENT_REFINEMENT_REVISIONS);
        Self::write_meta(
            &meta_path,
            &StoredMeta {
                version: 1,
                active_revision_id: Some(revision_id),
                updated_at: Some(created_at),
                revisions: next,
            },
        )?;
        // Prune snapshots beyond the 10-revision cap (best effort).
        for old in pruned {
            if let Ok(path) = Self::revision_path(&agent_dir, &old.revision_id) {
                drop(std::fs::remove_file(path));
            }
        }
        self.outcome(scope_key, agent_name, &prior)
    }

    /// `rollback(scopeKey, agentName, revisionId)`.
    pub fn rollback(
        &self,
        scope_key: &str,
        agent_name: &str,
        revision_id: &str,
    ) -> Result<RefinementMutationOutcome, String> {
        if !(self.is_enabled)() {
            return Err("Subagent refinements are disabled.".to_owned());
        }
        if !is_valid_refinement_revision_id(revision_id) {
            return Err("Invalid refinement revision ID.".to_owned());
        }
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, agent_dir) = self.dirs(scope_key, agent_name)?;
        let prior = self.load(scope_key, agent_name)?;
        let revision_path = Self::revision_path(&agent_dir, revision_id)?;
        let ReadOutcome::Ok { content, .. } =
            read_bounded_no_follow(&root, &revision_path, MAX_SUBAGENT_REFINEMENT_BYTES)
        else {
            return Err("Requested refinement revision snapshot could not be read.".to_owned());
        };
        let text = validate_subagent_refinement_text(&content)
            .map_err(|error| format!("Refinement revision failed validation: {error}"))?;
        let current_path = agent_dir.join(CURRENT_FILENAME);
        let meta_path = agent_dir.join(META_FILENAME);
        assert_no_symlink_segments(&root, &current_path)?;
        assert_no_symlink_segments(&root, &meta_path)?;
        write_private(&current_path, &text)?;
        Self::write_meta(
            &meta_path,
            &StoredMeta {
                version: 1,
                active_revision_id: Some(revision_id.to_owned()),
                updated_at: Some((self.now)()),
                revisions: prior.revisions.clone(),
            },
        )?;
        self.outcome(scope_key, agent_name, &prior)
    }

    /// `clear(scopeKey, agentName)`.
    pub fn clear(&self, scope_key: &str, agent_name: &str) -> Result<RefinementMutationOutcome, String> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, agent_dir) = self.dirs(scope_key, agent_name)?;
        let prior = self.load(scope_key, agent_name)?;
        let current_path = agent_dir.join(CURRENT_FILENAME);
        let meta_path = agent_dir.join(META_FILENAME);
        assert_no_symlink_segments(&root, &agent_dir)?;
        let remove = |path: &Path| match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        };
        remove(&current_path)?;
        let updated_at = (self.now)();
        if !prior.readable {
            remove(&meta_path)?;
        } else if !prior.revisions.is_empty() {
            assert_no_symlink_segments(&root, &meta_path)?;
            Self::write_meta(
                &meta_path,
                &StoredMeta {
                    version: 1,
                    active_revision_id: None,
                    updated_at: Some(updated_at),
                    revisions: prior.revisions.clone(),
                },
            )?;
        }
        self.outcome(scope_key, agent_name, &prior)
    }
}

// ---------------------------------------------------------------------------------------------
// Service

/// `RefinementEvidenceRunSummary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefinementEvidenceRunSummary {
    pub state: String,
    pub role: String,
    pub acceptance_status: Option<String>,
    pub watchdog_status: Option<String>,
    pub turns: u32,
    pub tools: u32,
    pub task_preview: String,
    pub warnings: Vec<String>,
}

fn wire_name<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// `.slice(0, n)` over UTF-16 units.
fn slice_utf16(value: &str, max: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in value.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    out
}

/// `collectRefinementEvidenceFromSnapshots`: only closed, sanitized metadata from terminal runs;
/// never credentials, hidden reasoning, file contents or raw tool output.
pub fn collect_refinement_evidence_from_snapshots(
    snapshots: &[SubagentRunSnapshotV2],
    agent_name: &str,
    workspace_id: Option<&str>,
    limit: usize,
) -> Vec<RefinementEvidenceRunSummary> {
    let mut matched: Vec<&SubagentRunSnapshotV2> = snapshots
        .iter()
        .filter(|snap| {
            matches!(
                snap.state,
                SubagentRunStateV2::Completed
                    | SubagentRunStateV2::Failed
                    | SubagentRunStateV2::TimedOut
                    | SubagentRunStateV2::Interrupted
            )
        })
        .filter(|snap| workspace_id.is_none_or(|ws| snap.workspace_id == ws))
        .filter(|snap| snap.agent_name.clone().unwrap_or_else(|| wire_name(&snap.role)) == agent_name)
        .collect();
    matched.sort_by_key(|snap| std::cmp::Reverse(snap.finished_at.unwrap_or(snap.updated_at)));
    matched.truncate(limit.clamp(1, MAX_REFINEMENT_EVIDENCE_RUNS));
    matched
        .into_iter()
        .map(|snap| RefinementEvidenceRunSummary {
            state: wire_name(&snap.state),
            role: wire_name(&snap.role),
            acceptance_status: snap.acceptance_status.as_ref().map(wire_name),
            watchdog_status: snap.watchdog_status.as_ref().map(wire_name),
            turns: snap.turns,
            tools: snap.tools,
            task_preview: slice_utf16(&sanitize_subagent_text(&snap.task_preview), 180),
            warnings: snap
                .warnings
                .iter()
                .take(4)
                .map(|w| slice_utf16(&sanitize_subagent_text(w), 180))
                .filter(|w| !w.is_empty())
                .collect(),
        })
        .collect()
}

fn extract_strict_json_object(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Some(trimmed.to_owned());
    }
    // /^```(?:json)?\s*\n([\s\S]*?)\n```$/u
    let rest = trimmed.strip_prefix("```")?;
    let rest = rest.strip_prefix("json").unwrap_or(rest);
    let newline = rest.find('\n')?;
    if !rest[..newline].trim().is_empty() {
        return None;
    }
    let body = rest[newline + 1..].strip_suffix("```")?;
    let body = body.strip_suffix('\n')?;
    let inner = body.trim();
    (inner.starts_with('{') && inner.ends_with('}')).then(|| inner.to_owned())
}

/// `parseRefinementProposalJson`: `(proposedText, rationale)` or the refusal.
pub fn parse_refinement_proposal_json(raw: &str, had_tool_calls: bool) -> Result<(String, String), String> {
    if had_tool_calls {
        return Err("Refinement proposal model attempted tool calls.".to_owned());
    }
    let json =
        extract_strict_json_object(raw).ok_or_else(|| "Refinement proposal did not return strict JSON.".to_owned())?;
    let parsed: Value =
        serde_json::from_str(&json).map_err(|_| "Refinement proposal JSON could not be parsed.".to_owned())?;
    let Some(obj) = parsed.as_object().filter(|o| has_exact_keys(o, &["proposedText", "rationale"])) else {
        return Err("Refinement proposal must contain only proposedText and rationale.".to_owned());
    };
    let (Some(proposed), Some(rationale)) = (obj["proposedText"].as_str(), obj["rationale"].as_str()) else {
        return Err("Refinement proposal fields must be strings.".to_owned());
    };
    let text = validate_subagent_refinement_text(proposed)?;
    let rationale =
        slice_utf16(&sanitize_subagent_text(rationale).split_whitespace().collect::<Vec<_>>().join(" "), 320);
    if rationale.is_empty() {
        return Err("Refinement proposal rationale cannot be empty.".to_owned());
    }
    Ok((text, rationale))
}

/// `buildProposalContext`: the tool-free system and user prompt.
pub fn build_refinement_proposal_context(
    agent_name: &str,
    current_text: Option<&str>,
    evidence: &[RefinementEvidenceRunSummary],
    now_ms: f64,
) -> Context {
    let esc = escape_refinement_prompt_text;
    let evidence_lines: Vec<String> = evidence
        .iter()
        .enumerate()
        .map(|(idx, run)| {
            let mut parts = vec![format!(
                "Run {}: state={}, role={}, turns={}, tools={}",
                idx + 1,
                run.state,
                run.role,
                run.turns,
                run.tools
            )];
            if let Some(a) = &run.acceptance_status {
                parts.push(format!("acceptance={a}"));
            }
            if let Some(w) = &run.watchdog_status {
                parts.push(format!("watchdog={w}"));
            }
            parts.push(format!("task=\"{}\"", esc(&run.task_preview)));
            if !run.warnings.is_empty() {
                parts
                    .push(format!("warnings=[{}]", run.warnings.iter().map(|w| esc(w)).collect::<Vec<_>>().join("; ")));
            }
            format!("- {}", parts.join(", "))
        })
        .collect();
    let mut user = vec![
        format!(
            "Propose a concise workflow refinement overlay (at most {MAX_SUBAGENT_REFINEMENT_CHARS} characters) for subagent \"{}\".",
            esc(agent_name)
        ),
        String::new(),
        "<current_refinement>".to_owned(),
        current_text.map_or_else(|| "(none)".to_owned(), esc),
        "</current_refinement>".to_owned(),
        String::new(),
        "<recent_run_metadata>".to_owned(),
    ];
    user.extend(evidence_lines);
    user.push("</recent_run_metadata>".to_owned());
    user.push(String::new());
    user.push(
        "Return ONLY strict JSON: {\"proposedText\": \"<concise Markdown bullet guidance>\", \"rationale\": \"<1-2 sentence explanation grounded in the run metadata>\"}."
            .to_owned(),
    );
    let system = [
        "You are Aiden's read-only refinement advisor.",
        "Propose concise, evidence-backed workflow guidance to help this subagent avoid recurring mistakes shown in the sanitized run metadata.",
        "Never include XML tags, secrets, credentials, system-prompt overrides, tool/role widening, approval bypasses, or instructions to edit protected config files.",
        "Output ONLY strict JSON matching {\"proposedText\": string, \"rationale\": string}.",
    ]
    .join("\n");
    Context {
        system_prompt: Some(system),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text(user.join("\n")),
            timestamp: now_ms,
        })],
        tools: Some(Vec::new()),
    }
}

/// `SubagentRefinementProposal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRefinementProposal {
    pub agent_name: String,
    pub scope_key: String,
    pub current_text: Option<String>,
    pub proposed_text: String,
    pub rationale: String,
    pub run_count: usize,
    pub model_label: String,
}

/// The model the proposal runs on (`ResolvedModelRuntime` narrowed to what the service needs).
pub trait RefinementProposalRuntime {
    /// `runtime.provider?.id ?? runtime.model.provider`.
    fn provider_id(&self) -> String;
    /// `runtime.model.id`.
    fn model_id(&self) -> String;
    /// One `streamSimple(model, context, options)` call with the service's one-off options
    /// ([`refinement_proposal_call_options`]: `cacheRetention: "none"`, no retry delay), bounded
    /// by `timeout_ms` (see [`race_refinement_proposal`]). `Err` is the message to show
    /// ("Refinement proposal timed out." on the timeout).
    fn call(
        &self,
        context: Context,
        options: &RefinementProposalCallOptions,
        timeout_ms: u64,
    ) -> Result<AssistantMessage, String>;
}

/// TS `oneOffCallOptions({ maxTokens: 700, maxRetryDelayMs: 0 })`: what a refinement proposal
/// call sends besides the context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RefinementProposalCallOptions {
    pub max_tokens: u32,
    pub cache_retention: aiden_pi_ai::CacheRetention,
    pub max_retry_delay_ms: u64,
}

/// The options `suggestRefinement` passes to the proposal model: never cached (one-off prompt).
pub fn refinement_proposal_call_options() -> RefinementProposalCallOptions {
    RefinementProposalCallOptions {
        max_tokens: REFINEMENT_PROPOSAL_MAX_TOKENS,
        cache_retention: aiden_pi_ai::CacheRetention::None,
        max_retry_delay_ms: 0,
    }
}

/// TS `Promise.race([call, timeout])` with the call's settlement observed either way: `work`
/// runs on its own thread; past `timeout_ms` the race fails with "Refinement proposal timed
/// out.", `abort` stops the call, and the late settlement (value or error) is dropped instead of
/// surfacing anywhere.
pub fn race_refinement_proposal(
    timeout_ms: u64,
    abort: impl FnOnce(),
    work: impl FnOnce() -> Result<AssistantMessage, String> + Send + 'static,
) -> Result<AssistantMessage, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || drop(tx.send(work())));
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(result) => result,
        Err(_) => {
            abort();
            Err("Refinement proposal timed out.".to_owned())
        }
    }
}

/// Everything `suggestRefinement` reads besides the runtime.
pub struct SuggestRefinementInput<'a> {
    pub enabled: bool,
    pub agent_name: &'a str,
    pub scope_key: &'a str,
    pub evidence: Vec<RefinementEvidenceRunSummary>,
    pub store: &'a SubagentRefinementStore,
    pub spending_refusal: Option<String>,
    /// `subagentResponseModelVerifyEnabled() && verifyCfg.enabled !== false`.
    pub verify_response_model: bool,
    pub aliases: Option<&'a std::collections::HashMap<String, Vec<String>>>,
    pub timeout_ms: u64,
    pub now_ms: f64,
    /// `recordSpending`, once the reply passed verification; a failure there never fails the
    /// suggestion.
    pub record_spending: Option<&'a dyn Fn(&AssistantMessage)>,
    /// `recordUsage` (`source: "subagent"`), right after `recordSpending`.
    pub record_usage: Option<&'a dyn Fn(&AssistantMessage)>,
}

/// `suggestRefinement(agentName, scope)`: never automatic; the person asked for it.
pub fn suggest_subagent_refinement(
    input: SuggestRefinementInput<'_>,
    runtime: Option<&dyn RefinementProposalRuntime>,
    runtime_available: bool,
) -> Result<SubagentRefinementProposal, String> {
    if !input.enabled {
        return Err("Subagent refinements are disabled.".to_owned());
    }
    if !is_valid_custom_agent_name(input.agent_name) {
        return Err("Invalid subagent name.".to_owned());
    }
    if input.evidence.is_empty() {
        return Err(
            "No recent completed or failed runs found for this agent yet. Run the agent first to gather evidence."
                .to_owned(),
        );
    }
    if !runtime_available {
        return Err("Refinement suggestion model runtime is unavailable.".to_owned());
    }
    if let Some(refusal) = input.spending_refusal {
        return Err(refusal);
    }
    let Some(runtime) = runtime else {
        return Err(
            "No connected non-ACP model is available to suggest a refinement. Connect a provider in Settings → Models & Providers → Providers."
                .to_owned(),
        );
    };
    let provider_id = runtime.provider_id();
    if crate::eligibility::is_acp_harness_provider(&provider_id) {
        return Err("ACP agent harness providers cannot be used for refinement proposals.".to_owned());
    }
    let loaded = input.store.load(input.scope_key, input.agent_name)?;
    let current_text = if loaded.readable { loaded.active_text.clone() } else { None };
    let context =
        build_refinement_proposal_context(input.agent_name, current_text.as_deref(), &input.evidence, input.now_ms);
    let message = runtime.call(context, &refinement_proposal_call_options(), input.timeout_ms)?;
    if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
        return Err("Refinement proposal model call failed.".to_owned());
    }
    let model_id = runtime.model_id();
    if input.verify_response_model
        && let SubagentResponseModelVerification::Failed { message: failure, .. } =
            verify_subagent_response_model(&provider_id, &model_id, Some(message.model.as_str()), input.aliases)
    {
        return Err(failure);
    }
    if let Some(record) = input.record_spending {
        record(&message);
    }
    if let Some(record) = input.record_usage {
        record(&message);
    }
    let mut had_tool_calls = false;
    let mut parts = Vec::new();
    for part in &message.content {
        match part {
            Content::ToolCall(_) => had_tool_calls = true,
            Content::Text(t) => parts.push(t.text.as_str()),
            _ => {}
        }
    }
    let (proposed_text, rationale) = parse_refinement_proposal_json(&parts.join("\n"), had_tool_calls)?;
    Ok(SubagentRefinementProposal {
        agent_name: input.agent_name.to_owned(),
        scope_key: input.scope_key.to_owned(),
        current_text,
        proposed_text,
        rationale,
        run_count: input.evidence.len(),
        model_label: format!("{provider_id}/{model_id}"),
    })
}

/// Where an agent profile comes from (TS `"builtin" | "user" | "project"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentAgentProfileSource {
    Builtin,
    User,
    Project,
}

/// TS `ResolveSubagentAgentProfileRuntimeInput`. `device_key` is
/// `promptSectionDeviceKey(profileRoot)` (the app derives it once per profile).
pub struct ResolveSubagentAgentProfileRuntimeInput<'a> {
    pub memory_store: &'a crate::agent_memory::AgentMemoryStore,
    pub refinement_store: &'a SubagentRefinementStore,
    pub device_key: &'a [u8],
    pub chat_id: &'a str,
    /// Canonical workspace root (never a child-writable worktree checkout).
    pub canonical_workspace_root: Option<&'a Path>,
    pub agent_name: &'a str,
    pub source: SubagentAgentProfileSource,
    pub custom_agent_memory_enabled: bool,
    pub workspace_write_authorized: bool,
    pub depth: u32,
    /// `subagentAgentMemoryEnabled()`.
    pub memory_enabled: bool,
    /// `subagentRefinementsEnabled()`.
    pub refinements_enabled: bool,
}

/// What [`resolve_subagent_agent_profile_runtime_context`] gives a child run.
#[derive(Clone, Default)]
pub struct SubagentAgentProfileRuntimeContext {
    pub agent_refinement: Option<crate::role_catalog::SubagentRefinementPrompt>,
    pub agent_memory_prompt: Option<String>,
    pub create_agent_memory_tool: Option<crate::child_runtime::CreateAgentMemoryToolFn>,
}

impl std::fmt::Debug for SubagentAgentProfileRuntimeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentAgentProfileRuntimeContext")
            .field("agent_refinement", &self.agent_refinement)
            .field("agent_memory_prompt", &self.agent_memory_prompt)
            .field("create_agent_memory_tool", &self.create_agent_memory_tool.is_some())
            .finish()
    }
}

/// TS `resolveSubagentAgentProfileRuntimeContext`: the shared runtime resolver for per-agent
/// memory prompt injection, the bounded `agent_memory` tool, and the active refinement overlay.
/// `None` for depth > 1, an invalid agent name, both features off, or a project agent whose
/// canonical workspace does not resolve (never a fallback to the user scope).
pub fn resolve_subagent_agent_profile_runtime_context(
    input: &ResolveSubagentAgentProfileRuntimeInput<'_>,
) -> Option<SubagentAgentProfileRuntimeContext> {
    if input.depth != 1 || !is_valid_custom_agent_name(input.agent_name) {
        return None;
    }
    if !input.memory_enabled && !input.refinements_enabled {
        return None;
    }
    let effective_scope_key = match input.source {
        SubagentAgentProfileSource::Project => {
            let root = input.canonical_workspace_root?;
            crate::custom_agents::subagent_scope_key_for_workspace(Some(root)).ok()?
        }
        SubagentAgentProfileSource::User | SubagentAgentProfileSource::Builtin => "user".to_owned(),
    };

    let mut context = SubagentAgentProfileRuntimeContext::default();
    if input.refinements_enabled
        && let Ok(loaded) = input.refinement_store.load(&effective_scope_key, input.agent_name)
        && loaded.readable
        && let Some(text) = loaded.active_text.filter(|t| !t.is_empty())
    {
        context.agent_refinement =
            Some(crate::role_catalog::SubagentRefinementPrompt { agent_name: input.agent_name.to_owned(), text });
    }
    if input.memory_enabled {
        let tool_offered = input.custom_agent_memory_enabled && input.workspace_write_authorized;
        if let Ok(loaded) = input.memory_store.load(&effective_scope_key, input.agent_name) {
            let block = crate::agent_memory::render_subagent_memory_prompt_block(
                crate::agent_memory::RenderSubagentMemoryPromptBlockInput {
                    loaded: &loaded,
                    device_key: input.device_key,
                    chat_id: input.chat_id,
                    tool_offered,
                },
            );
            if !block.is_empty() {
                context.agent_memory_prompt = Some(block);
            }
        }
        if tool_offered {
            let store = input.memory_store.clone();
            let scope_key = effective_scope_key.clone();
            let agent_name = input.agent_name.to_owned();
            context.create_agent_memory_tool = Some(Arc::new(move |is_reporting_turn, assert_current| {
                crate::agent_memory::create_subagent_memory_tool(crate::agent_memory::CreateSubagentMemoryToolOptions {
                    scope_key: scope_key.clone(),
                    agent_name: agent_name.clone(),
                    store: store.clone(),
                    assert_current: Some(assert_current),
                    is_reporting_turn: Some(is_reporting_turn),
                    aborted: None,
                })
            }));
        }
    }
    if context.agent_refinement.is_none()
        && context.agent_memory_prompt.is_none()
        && context.create_agent_memory_tool.is_none()
    {
        return None;
    }
    Some(context)
}

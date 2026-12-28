//! Device-local storage for workspace artifacts, snapshots, and revision history
//! (`main/services/workspace-artifacts/store.ts`).

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;

use crate::file_policy::{artifact_file_allowed, assert_artifact_file_path};
use crate::markup_edits::utf16_len;
use crate::types::{
    WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactActionV1, WorkspaceArtifactRefreshV1, WorkspaceArtifactRevisionSummary,
    WorkspaceArtifactSnapshotV1, WorkspaceArtifactSourceResultV1, WorkspaceArtifactSourceStatus,
    WorkspaceArtifactSourceV1, WorkspaceArtifactV1, WorkspaceArtifactView, is_workspace_artifact_id,
    is_workspace_artifact_title, is_workspace_artifact_workspace_id, parse_workspace_artifact_snapshot_v1,
    parse_workspace_artifact_v1, workspace_artifact_action_problem, workspace_artifact_commands_need_approval,
};

const ARTIFACTS_MAX_BYTES: usize = 12 * 1024 * 1024;
const UNREADABLE_LIMIT: usize = WORKSPACE_ARTIFACT_LIMITS.per_workspace * 2;
const SNAPSHOTS_MAX_BYTES: usize = 16 * 1024 * 1024;
const HISTORY_MAX_BYTES: usize = 24 * 1024 * 1024;

fn title_rule() -> String {
    format!("The artifact title must be 1–{} characters on one line.", WORKSPACE_ARTIFACT_LIMITS.title_chars)
}

/// `WorkspaceArtifactsDocument`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceArtifactsDocument {
    pub version: u32,
    pub artifacts: Vec<WorkspaceArtifactV1>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<Vec<Value>>,
}

impl Default for WorkspaceArtifactsDocument {
    fn default() -> Self {
        Self { version: 1, artifacts: Vec::new(), unreadable: None }
    }
}

/// `WorkspaceArtifactSnapshotsDocument`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceArtifactSnapshotsDocument {
    pub version: u32,
    pub snapshots: IndexMap<String, WorkspaceArtifactSnapshotV1>,
}

impl Default for WorkspaceArtifactSnapshotsDocument {
    fn default() -> Self {
        Self { version: 1, snapshots: IndexMap::new() }
    }
}

/// `WorkspaceArtifactRevisionV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactRevisionV1 {
    pub revision: u64,
    pub saved_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub visual: ChatUiVisualV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markup_dropped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_state: Option<IndexMap<String, Value>>,
    pub sources: Vec<WorkspaceArtifactSourceV1>,
    pub actions: Vec<WorkspaceArtifactActionV1>,
    pub refresh: WorkspaceArtifactRefreshV1,
}

/// `WorkspaceArtifactHistoryDocument`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceArtifactHistoryDocument {
    pub version: u32,
    pub revisions: IndexMap<String, Vec<WorkspaceArtifactRevisionV1>>,
}

impl Default for WorkspaceArtifactHistoryDocument {
    fn default() -> Self {
        Self { version: 1, revisions: IndexMap::new() }
    }
}

fn history_entry_of(artifact: &WorkspaceArtifactV1, saved_at: u64) -> WorkspaceArtifactRevisionV1 {
    WorkspaceArtifactRevisionV1 {
        revision: artifact.revision,
        saved_at,
        description: artifact.description.clone(),
        visual: artifact.visual.clone(),
        markup: artifact.markup.clone(),
        markup_dropped: artifact.markup_dropped,
        initial_state: artifact.initial_state.clone(),
        sources: artifact.sources.clone(),
        actions: artifact.actions.clone(),
        refresh: artifact.refresh.clone(),
    }
}

fn parse_revision(workspace_id: &str, artifact_id: &str, value: &Value) -> Option<WorkspaceArtifactRevisionV1> {
    let obj = value.as_object()?;
    let saved_at = obj.get("savedAt")?.as_u64()?;
    if saved_at > (1u64 << 53) - 1 {
        return None;
    }
    let mut candidate = Map::new();
    candidate.insert("version".to_owned(), Value::from(1));
    candidate.insert("id".to_owned(), Value::from(artifact_id));
    candidate.insert("workspaceId".to_owned(), Value::from(workspace_id));
    if let Some(d) = obj.get("description") {
        candidate.insert("description".to_owned(), d.clone());
    }
    if let Some(v) = obj.get("visual") {
        candidate.insert("visual".to_owned(), v.clone());
    }
    if let Some(m) = obj.get("markup") {
        candidate.insert("markup".to_owned(), m.clone());
    }
    if let Some(md) = obj.get("markupDropped") {
        candidate.insert("markupDropped".to_owned(), md.clone());
    }
    if let Some(st) = obj.get("initialState") {
        candidate.insert("initialState".to_owned(), st.clone());
    }
    if let Some(s) = obj.get("sources") {
        candidate.insert("sources".to_owned(), s.clone());
    }
    if let Some(a) = obj.get("actions") {
        candidate.insert("actions".to_owned(), a.clone());
    }
    if let Some(r) = obj.get("refresh") {
        candidate.insert("refresh".to_owned(), r.clone());
    }
    if let Some(rev) = obj.get("revision") {
        candidate.insert("revision".to_owned(), rev.clone());
    }
    candidate.insert("createdAt".to_owned(), Value::from(saved_at));
    candidate.insert("updatedAt".to_owned(), Value::from(saved_at));
    let artifact = parse_workspace_artifact_v1(&Value::Object(candidate))?;
    Some(history_entry_of(&artifact, saved_at))
}

fn json_bytes<T: Serialize>(value: &T) -> usize {
    serde_json::to_string(value).map_or(0, |s| s.len())
}

fn fit_pages_to_budget(draft: &mut WorkspaceArtifactsDocument, keep_id: &str, max_bytes: usize) {
    let mut size = json_bytes(draft) + 1;
    if size <= max_bytes {
        return;
    }
    let mut others: Vec<(usize, u64)> = draft
        .artifacts
        .iter()
        .enumerate()
        .filter(|(_, a)| a.markup.is_some() && a.id != keep_id)
        .map(|(idx, a)| (idx, a.updated_at))
        .collect();
    others.sort_by_key(|&(_, updated)| updated);
    let saved_idx = draft.artifacts.iter().position(|a| a.id == keep_id && a.markup.is_some());
    let others_markup: usize =
        others.iter().map(|&(idx, _)| draft.artifacts[idx].markup.as_ref().map_or(0, json_bytes)).sum();
    let mut order: Vec<usize> = Vec::with_capacity(others.len() + 1);
    if let Some(s_idx) = saved_idx {
        if size.saturating_sub(others_markup) > max_bytes {
            order.push(s_idx);
            order.extend(others.into_iter().map(|(i, _)| i));
        } else {
            order.extend(others.into_iter().map(|(i, _)| i));
            order.push(s_idx);
        }
    } else {
        order.extend(others.into_iter().map(|(i, _)| i));
    }
    for idx in order {
        if size <= max_bytes {
            break;
        }
        if draft.artifacts[idx].markup.is_none() {
            continue;
        }
        let before = json_bytes(&draft.artifacts[idx]);
        draft.artifacts[idx].markup = None;
        draft.artifacts[idx].markup_dropped = Some(true);
        let after = json_bytes(&draft.artifacts[idx]);
        size = size.saturating_sub(before.saturating_sub(after));
    }
}

fn fit_page_to_budget(draft: &mut WorkspaceArtifactsDocument, id: &str, max_bytes: usize) {
    let size = json_bytes(draft) + 1;
    if size <= max_bytes {
        return;
    }
    if let Some(a) = draft.artifacts.iter_mut().find(|a| a.id == id && a.markup.is_some()) {
        a.markup = None;
        a.markup_dropped = Some(true);
    }
}

fn trim_history_to_fit(draft: &mut WorkspaceArtifactHistoryDocument, max_bytes: usize) {
    let mut size = json_bytes(draft) + 1;
    if size <= max_bytes {
        return;
    }
    // Drop markup oldest first across all pages.
    let mut by_age: Vec<(String, usize, u64)> = Vec::new();
    for (id, entries) in &draft.revisions {
        for (idx, entry) in entries.iter().enumerate() {
            if entry.markup.is_some() {
                by_age.push((id.clone(), idx, entry.saved_at));
            }
        }
    }
    by_age.sort_by_key(|&(_, _, saved_at)| saved_at);
    for (id, idx, _) in by_age {
        if size <= max_bytes {
            break;
        }
        if let Some(entries) = draft.revisions.get_mut(&id)
            && let Some(entry) = entries.get_mut(idx)
            && entry.markup.is_some()
        {
            let before = json_bytes(entry);
            entry.markup = None;
            entry.markup_dropped = Some(true);
            let after = json_bytes(entry);
            size = size.saturating_sub(before.saturating_sub(after));
        }
    }
    // Then drop oldest revisions across pages.
    while size > max_bytes {
        let mut oldest: Option<(String, u64)> = None;
        for (id, entries) in &draft.revisions {
            if let Some(first) = entries.first()
                && oldest.as_ref().is_none_or(|(_, t)| first.saved_at < *t)
            {
                oldest = Some((id.clone(), first.saved_at));
            }
        }
        let Some((oldest_id, _)) = oldest else { return };
        if let Some(entries) = draft.revisions.get_mut(&oldest_id) {
            let removed = entries.remove(0);
            let sep = usize::from(!entries.is_empty());
            size = size.saturating_sub(json_bytes(&removed) + sep);
            if entries.is_empty() {
                let keys = draft.revisions.len();
                let comma = usize::from(keys > 1);
                size = size.saturating_sub(json_bytes(&oldest_id) + 3 + comma);
                draft.revisions.shift_remove(&oldest_id);
            }
        }
    }
}

/// `normalizeWorkspaceArtifactsDocument(workspaceId)`.
pub fn normalize_workspace_artifacts_document(workspace_id: &str, value: &Value) -> WorkspaceArtifactsDocument {
    let Some(obj) = value.as_object() else {
        return WorkspaceArtifactsDocument::default();
    };
    let Some(raw_artifacts) = obj.get("artifacts").and_then(Value::as_array) else {
        return WorkspaceArtifactsDocument::default();
    };
    let earlier: &[Value] =
        obj.get("unreadable").and_then(Value::as_array).map(|a| &a[..a.len().min(UNREADABLE_LIMIT)]).unwrap_or(&[]);
    let mut seen: HashSet<String> = HashSet::new();
    let mut artifacts: Vec<WorkspaceArtifactV1> = Vec::new();
    let mut unreadable: Vec<Value> = Vec::new();
    let total_live = raw_artifacts.len();
    for (index, entry) in raw_artifacts.iter().chain(earlier.iter()).enumerate() {
        let set_aside = index >= total_live;
        let parsed = parse_workspace_artifact_v1(entry);
        if let Some(ref art) = parsed
            && seen.contains(&art.id)
            && !set_aside
        {
            continue;
        }
        match parsed {
            Some(art)
                if !seen.contains(&art.id)
                    && art.workspace_id == workspace_id
                    && artifacts.len() < WORKSPACE_ARTIFACT_LIMITS.per_workspace =>
            {
                seen.insert(art.id.clone());
                artifacts.push(art);
            }
            _ => {
                if unreadable.len() < UNREADABLE_LIMIT {
                    unreadable.push(entry.clone());
                }
            }
        }
    }
    WorkspaceArtifactsDocument { version: 1, artifacts, unreadable: (!unreadable.is_empty()).then_some(unreadable) }
}

/// `normalizeWorkspaceArtifactSnapshotsDocument`.
pub fn normalize_workspace_artifact_snapshots_document(value: &Value) -> WorkspaceArtifactSnapshotsDocument {
    let Some(obj) = value.as_object() else {
        return WorkspaceArtifactSnapshotsDocument::default();
    };
    let Some(raw) = obj.get("snapshots").and_then(Value::as_object) else {
        return WorkspaceArtifactSnapshotsDocument::default();
    };
    let mut snapshots = IndexMap::new();
    for (id, entry) in raw.iter().take(WORKSPACE_ARTIFACT_LIMITS.per_workspace * 2) {
        if !is_workspace_artifact_id(id) {
            continue;
        }
        if let Some(snap) = parse_workspace_artifact_snapshot_v1(entry) {
            snapshots.insert(id.clone(), snap);
        }
    }
    WorkspaceArtifactSnapshotsDocument { version: 1, snapshots }
}

/// `normalizeWorkspaceArtifactHistoryDocument(workspaceId)`.
pub fn normalize_workspace_artifact_history_document(
    workspace_id: &str,
    value: &Value,
) -> WorkspaceArtifactHistoryDocument {
    let Some(obj) = value.as_object() else {
        return WorkspaceArtifactHistoryDocument::default();
    };
    let Some(raw) = obj.get("revisions").and_then(Value::as_object) else {
        return WorkspaceArtifactHistoryDocument::default();
    };
    let mut revisions = IndexMap::new();
    for (id, entries_val) in raw.iter().take(WORKSPACE_ARTIFACT_LIMITS.per_workspace * 2) {
        if !is_workspace_artifact_id(id) {
            continue;
        }
        let Some(entries) = entries_val.as_array() else { continue };
        let start = entries.len().saturating_sub(WORKSPACE_ARTIFACT_LIMITS.history);
        let mut kept: Vec<WorkspaceArtifactRevisionV1> = Vec::new();
        for entry in &entries[start..] {
            if let Some(rev) = parse_revision(workspace_id, id, entry)
                && !kept.iter().any(|other| other.revision == rev.revision)
            {
                kept.push(rev);
            }
        }
        if !kept.is_empty() {
            revisions.insert(id.clone(), kept);
        }
    }
    WorkspaceArtifactHistoryDocument { version: 1, revisions }
}

/// `workspaceArtifactDigest(sources, actions, isTurnedOff)`.
pub fn workspace_artifact_digest_with(
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
    is_turned_off: &dyn Fn(&WorkspaceArtifactActionV1) -> bool,
) -> String {
    let covered: Vec<Value> = actions
        .iter()
        .map(|action| {
            let mut val = serde_json::to_value(action).unwrap_or(Value::Null);
            if is_turned_off(action)
                && let Some(obj) = val.as_object_mut()
            {
                obj.insert("turnedOff".to_owned(), Value::Bool(true));
            }
            val
        })
        .collect();
    let payload = serde_json::json!({ "sources": sources, "actions": covered });
    let json = serde_json::to_string(&payload).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(json.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `workspaceArtifactDigest(sources, actions)` with the current rules.
pub fn workspace_artifact_digest(
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
) -> String {
    workspace_artifact_digest_with(sources, actions, &|a| workspace_artifact_action_problem(a).is_some())
}

/// `WorkspaceArtifactContent`.
#[derive(Debug, Clone)]
pub struct WorkspaceArtifactContent {
    pub title: String,
    pub description: Option<String>,
    pub visual: ChatUiVisualV1,
    pub markup: Option<String>,
    pub markup_dropped: bool,
    pub initial_state: Option<IndexMap<String, Value>>,
    pub sources: Vec<WorkspaceArtifactSourceV1>,
    pub actions: Vec<WorkspaceArtifactActionV1>,
    pub refresh: WorkspaceArtifactRefreshV1,
}

/// `fold` option on [`WorkspaceArtifactWriteOptions`].
#[derive(Debug, Clone)]
pub struct WriteFold {
    pub revision: u64,
    pub title: String,
}

/// `base` option on [`WorkspaceArtifactWriteOptions`].
#[derive(Debug, Clone)]
pub struct WriteBase {
    pub title: String,
    pub description: Option<String>,
}

/// `WorkspaceArtifactWriteOptions`.
#[derive(Default)]
pub struct WorkspaceArtifactWriteOptions<'a> {
    pub approved_digest: Option<String>,
    pub chat_id: Option<String>,
    pub unique_title: bool,
    pub fold: Option<WriteFold>,
    pub base: Option<WriteBase>,
    pub on_found: Option<&'a mut (dyn FnMut(u64) + Send)>,
}

/// `freeWorkspaceArtifactTitle(title, taken)`.
pub fn free_workspace_artifact_title(title: &str, taken: &HashSet<String>) -> Result<String, String> {
    if !taken.contains(title) {
        return Ok(title.to_owned());
    }
    for index in 2..=(taken.len() + 1) {
        let suffix = format!(" ({index})");
        let mut base: Vec<char> = title.chars().collect();
        while utf16_len(&base.iter().collect::<String>()) + suffix.len() > WORKSPACE_ARTIFACT_LIMITS.title_chars {
            base.pop();
        }
        let base_str: String = base.into_iter().collect();
        let candidate = format!("{}{suffix}", base_str.trim_end());
        if !taken.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("An artifact named \"{title}\" already exists here."))
}

fn canonicalize_value(value: &Value) -> Value {
    match value {
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_value).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), canonicalize_value(&map[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn canonical_json(value: &Value) -> String {
    serde_json::to_string(&canonicalize_value(value)).unwrap_or_default()
}

fn visual_without_id_title_state(visual: &ChatUiVisualV1) -> Value {
    let mut val = serde_json::to_value(visual).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.remove("id");
        obj.remove("title");
        obj.remove("state");
    }
    val
}

fn same_artifact_content(previous: &WorkspaceArtifactV1, content: &WorkspaceArtifactContent) -> bool {
    let prev_shape = serde_json::json!({
        "title": previous.visual.title,
        "description": previous.description,
        "visual": visual_without_id_title_state(&previous.visual),
        "initialState": previous.initial_state,
        "sources": previous.sources,
        "actions": previous.actions,
        "refresh": previous.refresh,
    });
    let next_shape = serde_json::json!({
        "title": content.title,
        "description": content.description,
        "visual": visual_without_id_title_state(&content.visual),
        "initialState": content.initial_state,
        "sources": content.sources,
        "actions": content.actions,
        "refresh": content.refresh,
    });
    canonical_json(&prev_shape) == canonical_json(&next_shape)
}

fn assert_no_credential_files(sources: &[WorkspaceArtifactSourceV1]) -> Result<(), String> {
    for source in sources {
        if let WorkspaceArtifactSourceV1::File { file, .. } = source {
            assert_artifact_file_path(file).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn require_workspace_id(value: &str) -> Result<&str, String> {
    if !is_workspace_artifact_workspace_id(value) {
        return Err("The workspace identifier is invalid.".to_owned());
    }
    Ok(value)
}

fn require_artifact_id(value: &str) -> Result<&str, String> {
    if !is_workspace_artifact_id(value) {
        return Err("The artifact identifier is invalid.".to_owned());
    }
    Ok(value)
}

fn not_found() -> String {
    "That artifact no longer exists in this workspace.".to_owned()
}

fn write_atomic_json(path: &Path, json: &str, max_bytes: usize) -> Result<(), String> {
    let payload = format!("{json}\n");
    if payload.len() > max_bytes {
        return Err(format!("Refusing to write {}: exceeds {max_bytes} byte limit.", path.display()));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
    if let Err(err) = file.write_all(payload.as_bytes()).and_then(|()| file.sync_all()) {
        drop(std::fs::remove_file(&tmp));
        return Err(err.to_string());
    }
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| {
        drop(std::fs::remove_file(&tmp));
        e.to_string()
    })
}

fn read_json_file(path: &Path, preserve_corrupt: bool) -> Result<Option<Value>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(val) => Ok(Some(val)),
            Err(_) => {
                if preserve_corrupt {
                    let backup = path.with_extension("corrupt.json");
                    drop(std::fs::rename(path, backup));
                }
                Ok(None)
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Policy callback for `WorkspaceArtifactStore::list`.
pub type FileSourceAllowedFn = Arc<
    dyn Fn(&str, &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

/// Options for [`WorkspaceArtifactStore`].
/// Optional post-`get` async hook (for deterministic concurrency-window testing).
pub type AfterGetFn =
    Arc<dyn Fn(&str, &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone)]
pub struct WorkspaceArtifactStoreOptions {
    pub root: PathBuf,
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
    pub history_max_bytes: usize,
    pub artifacts_max_bytes: usize,
    pub on_history_error: Arc<dyn Fn(&str) + Send + Sync>,
    pub file_source_allowed: Option<FileSourceAllowedFn>,
    pub on_after_get: Option<AfterGetFn>,
}

/// The folder a workspace has now; `None` when the workspace is gone or has no folder, an error when
/// the settings cannot be read.
pub type WorkspaceFolderFn = Arc<dyn Fn(&str) -> Result<Option<PathBuf>, String> + Send + Sync>;

impl WorkspaceArtifactStoreOptions {
    /// `workspaceArtifactStore` (`workspace-artifacts/main.ts`): the pages of one profile, on this
    /// device only. A file source is shown only while its workspace has the folder and the file may
    /// be read.
    pub fn for_profile(user_data: &Path, folder_of: WorkspaceFolderFn) -> Self {
        let mut options = Self::new(user_data.join("workspace-artifacts"));
        options.file_source_allowed = Some(Arc::new(move |workspace_id, file| {
            let answer = folder_of(workspace_id).and_then(|folder| match folder {
                Some(folder) => artifact_file_allowed(&folder, file).map_err(|error| error.to_string()),
                None => Ok(false),
            });
            Box::pin(async move { answer })
        }));
        // History is a convenience: a failed write is logged and the update stands.
        options.on_history_error =
            Arc::new(|error| eprintln!("aiden: Could not keep an earlier version of an artifact. {error}"));
        options
    }

    /// Creates options rooted at `root` with default clocks, UUIDs, and byte limits.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            now: Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64),
            new_id: Arc::new(|| uuid::Uuid::new_v4().to_string()),
            history_max_bytes: HISTORY_MAX_BYTES,
            artifacts_max_bytes: ARTIFACTS_MAX_BYTES,
            on_history_error: Arc::new(|_| {}),
            file_source_allowed: None,
            on_after_get: None,
        }
    }
}

struct WorkspaceLocks {
    pages: Arc<Mutex<()>>,
    snapshots: Arc<Mutex<()>>,
    history: Arc<Mutex<Option<WorkspaceArtifactHistoryDocument>>>,
    detached: Arc<std::sync::atomic::AtomicBool>,
}

impl WorkspaceLocks {
    fn new() -> Self {
        Self {
            pages: Arc::new(Mutex::new(())),
            snapshots: Arc::new(Mutex::new(())),
            history: Arc::new(Mutex::new(None)),
            detached: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

/// `WorkspaceArtifactStore`.
#[derive(Clone)]
pub struct WorkspaceArtifactStore {
    options: WorkspaceArtifactStoreOptions,
    locks: Arc<StdMutex<HashMap<String, Arc<WorkspaceLocks>>>>,
}

impl WorkspaceArtifactStore {
    /// Creates a store with `options`.
    pub fn new(options: WorkspaceArtifactStoreOptions) -> Self {
        Self { options, locks: Arc::new(StdMutex::new(HashMap::new())) }
    }

    fn locks_for(&self, workspace_id: &str) -> Arc<WorkspaceLocks> {
        let mut guard = self.locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(workspace_id.to_owned()).or_insert_with(|| Arc::new(WorkspaceLocks::new())).clone()
    }

    fn pages_path(&self, workspace_id: &str) -> PathBuf {
        self.options.root.join(format!("{workspace_id}.json"))
    }

    fn snapshots_path(&self, workspace_id: &str) -> PathBuf {
        self.options.root.join(format!("{workspace_id}.snapshots.json"))
    }

    fn history_path(&self, workspace_id: &str) -> PathBuf {
        self.options.root.join(format!("{workspace_id}.history.json"))
    }

    fn load_pages_unlocked(&self, workspace_id: &str) -> Result<WorkspaceArtifactsDocument, String> {
        let raw = read_json_file(&self.pages_path(workspace_id), true)?;
        Ok(raw.as_ref().map(|v| normalize_workspace_artifacts_document(workspace_id, v)).unwrap_or_default())
    }

    fn save_pages_unlocked(&self, workspace_id: &str, doc: &WorkspaceArtifactsDocument) -> Result<(), String> {
        let json = serde_json::to_string(doc).map_err(|e| e.to_string())?;
        write_atomic_json(&self.pages_path(workspace_id), &json, self.options.artifacts_max_bytes)
    }

    fn load_snapshots_unlocked(&self, workspace_id: &str) -> Result<WorkspaceArtifactSnapshotsDocument, String> {
        let raw = read_json_file(&self.snapshots_path(workspace_id), false)?;
        Ok(raw.as_ref().map(normalize_workspace_artifact_snapshots_document).unwrap_or_default())
    }

    fn save_snapshots_unlocked(
        &self,
        workspace_id: &str,
        doc: &WorkspaceArtifactSnapshotsDocument,
    ) -> Result<(), String> {
        let json = serde_json::to_string(doc).map_err(|e| e.to_string())?;
        write_atomic_json(&self.snapshots_path(workspace_id), &json, SNAPSHOTS_MAX_BYTES)
    }

    fn load_history_unlocked(
        &self,
        workspace_id: &str,
        cache: &mut Option<WorkspaceArtifactHistoryDocument>,
    ) -> Result<WorkspaceArtifactHistoryDocument, String> {
        if let Some(cached) = cache.as_ref() {
            return Ok(cached.clone());
        }
        let raw = read_json_file(&self.history_path(workspace_id), false)?;
        let doc =
            raw.as_ref().map(|v| normalize_workspace_artifact_history_document(workspace_id, v)).unwrap_or_default();
        *cache = Some(doc.clone());
        Ok(doc)
    }

    fn save_history_unlocked(
        &self,
        workspace_id: &str,
        doc: &WorkspaceArtifactHistoryDocument,
        cache: &mut Option<WorkspaceArtifactHistoryDocument>,
    ) -> Result<(), String> {
        let json = serde_json::to_string(doc).map_err(|e| e.to_string())?;
        write_atomic_json(&self.history_path(workspace_id), &json, self.options.history_max_bytes)?;
        *cache = Some(doc.clone());
        Ok(())
    }

    async fn write_revision(
        &self,
        workspace_id: &str,
        locks: &Arc<WorkspaceLocks>,
        previous: &WorkspaceArtifactV1,
    ) -> Result<bool, String> {
        let mut h_cache = locks.history.lock().await;
        if locks.detached.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(false);
        }
        let live: HashSet<String> = {
            let _p_guard = locks.pages.lock().await;
            self.load_pages_unlocked(workspace_id)?.artifacts.into_iter().map(|a| a.id).collect()
        };
        let mut draft = self.load_history_unlocked(workspace_id, &mut h_cache)?;
        draft.revisions.retain(|id, _| live.contains(id));
        if !live.contains(&previous.id) {
            self.save_history_unlocked(workspace_id, &draft, &mut h_cache)?;
            return Ok(true);
        }
        let entries = draft.revisions.entry(previous.id.clone()).or_default();
        entries.retain(|e| e.revision != previous.revision);
        entries.push(history_entry_of(previous, (self.options.now)()));
        entries.sort_by_key(|e| e.revision);
        if entries.len() > WORKSPACE_ARTIFACT_LIMITS.history {
            let drain = entries.len() - WORKSPACE_ARTIFACT_LIMITS.history;
            entries.drain(0..drain);
        }
        trim_history_to_fit(&mut draft, self.options.history_max_bytes);
        self.save_history_unlocked(workspace_id, &draft, &mut h_cache)?;
        Ok(true)
    }

    async fn record_revision(&self, workspace_id: &str, locks: &Arc<WorkspaceLocks>, previous: &WorkspaceArtifactV1) {
        if let Err(err) = self.write_revision(workspace_id, locks, previous).await {
            (self.options.on_history_error)(&err);
        }
    }

    /// `history(workspaceId, artifactId)`: earlier versions newest first.
    pub async fn history(
        &self,
        workspace_id: &str,
        artifact_id: &str,
    ) -> Result<Vec<WorkspaceArtifactRevisionSummary>, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let view = self.get(ws, id).await?.ok_or_else(not_found)?;
        let locks = self.locks_for(ws);
        let hist = {
            let mut h_cache = locks.history.lock().await;
            self.load_history_unlocked(ws, &mut h_cache)?
        };
        let mut out: Vec<WorkspaceArtifactRevisionSummary> = hist
            .revisions
            .get(id)
            .map(|list| {
                list.iter()
                    .map(|entry| WorkspaceArtifactRevisionSummary {
                        revision: entry.revision,
                        saved_at: entry.saved_at,
                        title: entry.visual.title.clone(),
                        needs_approval: workspace_artifact_commands_need_approval(
                            &entry.sources,
                            &entry.actions,
                            &workspace_artifact_digest(&entry.sources, &entry.actions),
                            view.artifact.approved_digest.as_deref(),
                        ),
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.reverse();
        Ok(out)
    }

    /// `earlierRevisions(workspaceId)`.
    pub async fn earlier_revisions(&self, workspace_id: &str) -> Result<IndexMap<String, Vec<u64>>, String> {
        let ws = require_workspace_id(workspace_id)?;
        let locks = self.locks_for(ws);
        let hist = {
            let mut h_cache = locks.history.lock().await;
            self.load_history_unlocked(ws, &mut h_cache)?
        };
        let mut out = IndexMap::new();
        for (id, entries) in hist.revisions {
            if !entries.is_empty() {
                let mut revs: Vec<u64> = entries.into_iter().map(|e| e.revision).collect();
                revs.reverse();
                out.insert(id, revs);
            }
        }
        Ok(out)
    }

    /// `revision(workspaceId, artifactId, revision)`.
    pub async fn revision(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
    ) -> Result<Option<WorkspaceArtifactRevisionV1>, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let locks = self.locks_for(ws);
        let hist = {
            let mut h_cache = locks.history.lock().await;
            self.load_history_unlocked(ws, &mut h_cache)?
        };
        Ok(hist.revisions.get(id).and_then(|list| list.iter().find(|e| e.revision == revision).cloned()))
    }

    /// `restore(workspaceId, artifactId, revision, options)`.
    pub async fn restore(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
        options: WorkspaceArtifactWriteOptions<'_>,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let entry = self
            .revision(ws, id, revision)
            .await?
            .ok_or_else(|| format!("Revision {revision} of this artifact is no longer kept."))?;
        assert_no_credential_files(&entry.sources)?;
        let locks = self.locks_for(ws);
        let current = {
            let _g = locks.pages.lock().await;
            self.load_pages_unlocked(ws)?.artifacts.into_iter().find(|a| a.id == id).ok_or_else(not_found)?
        };
        match self.write_revision(ws, &locks, &current).await {
            Ok(true) => {}
            Ok(false) => return Err(not_found()),
            Err(err) => {
                (self.options.on_history_error)(&err);
                return Err("Aiden could not keep the current version, so the page was not restored.".to_owned());
            }
        }
        self.replace_with(
            ws,
            id,
            move |previous| {
                Ok(WorkspaceArtifactContent {
                    title: previous.visual.title.clone(),
                    description: entry.description.clone(),
                    visual: entry.visual.clone(),
                    markup: entry.markup.clone(),
                    markup_dropped: entry.markup_dropped == Some(true),
                    initial_state: entry.initial_state.clone(),
                    sources: entry.sources.clone(),
                    actions: entry.actions.clone(),
                    refresh: entry.refresh.clone(),
                })
            },
            options,
        )
        .await
    }

    /// `list(workspaceId)`.
    pub async fn list(&self, workspace_id: &str) -> Result<Vec<WorkspaceArtifactView>, String> {
        let ws = require_workspace_id(workspace_id)?;
        let locks = self.locks_for(ws);
        let artifacts = {
            let _g = locks.pages.lock().await;
            self.load_pages_unlocked(ws)?.artifacts
        };
        let loaded = {
            let _g = locks.snapshots.lock().await;
            self.load_snapshots_unlocked(ws)?
        };
        let mut policy_cache: HashMap<String, Option<bool>> = HashMap::new();
        let mut denied: HashMap<String, HashSet<String>> = HashMap::new();

        for artifact in &artifacts {
            let mut names: HashSet<String> = HashSet::new();
            let snap = loaded.snapshots.get(&artifact.id);
            for source in &artifact.sources {
                let WorkspaceArtifactSourceV1::File { name, file, .. } = source else { continue };
                let mut allowed = !is_protected_credential_path(file, ProtectedPathFinalKind::File);
                if allowed && let Some(ref check_fn) = self.options.file_source_allowed {
                    let cached = if let Some(&res) = policy_cache.get(file) {
                        res
                    } else {
                        let res = check_fn(ws, file).await.ok();
                        policy_cache.insert(file.clone(), res);
                        res
                    };
                    allowed = cached.unwrap_or(true);
                }
                if let Some(before) = snap.and_then(|s| s.sources.get(name))
                    && ((!allowed && (before.policy_denied != Some(true) || before.data_json.is_some()))
                        || snap.and_then(|s| s.file_policy_version) != Some(1))
                {
                    names.insert(name.clone());
                }
            }
            let declared: HashSet<&str> = artifact.sources.iter().map(WorkspaceArtifactSourceV1::name).collect();
            if let Some(snap) = snap {
                for name in snap.sources.keys() {
                    if !declared.contains(name.as_str()) {
                        names.insert(name.clone());
                    }
                }
            }
            if !names.is_empty() {
                denied.insert(artifact.id.clone(), names);
            }
        }

        let snapshots = if denied.is_empty() {
            loaded.snapshots
        } else {
            let _g = locks.snapshots.lock().await;
            let mut draft = self.load_snapshots_unlocked(ws)?;
            for (id, names) in denied {
                let Some(snapshot) = draft.snapshots.get_mut(&id) else { continue };
                let declared: HashSet<&str> = artifacts
                    .iter()
                    .find(|a| a.id == id)
                    .map(|a| a.sources.iter().map(WorkspaceArtifactSourceV1::name).collect())
                    .unwrap_or_default();
                for name in names {
                    if !declared.contains(name.as_str()) {
                        snapshot.sources.shift_remove(&name);
                        continue;
                    }
                    if let Some(before) = snapshot.sources.get(&name) {
                        let at = before.at;
                        snapshot.sources.insert(
                            name,
                            WorkspaceArtifactSourceResultV1 {
                                status: WorkspaceArtifactSourceStatus::Blocked,
                                at,
                                policy_denied: Some(true),
                                data_json: None,
                                error: Some(
                                    "Cached file data must be refreshed under the credential policy.".to_owned(),
                                ),
                                folder: None,
                            },
                        );
                    }
                }
                snapshot.file_policy_version = Some(1);
            }
            self.save_snapshots_unlocked(ws, &draft)?;
            draft.snapshots
        };

        Ok(artifacts
            .into_iter()
            .map(|artifact| {
                let snapshot = snapshots.get(&artifact.id).cloned();
                let digest = workspace_artifact_digest(&artifact.sources, &artifact.actions);
                WorkspaceArtifactView { artifact, snapshot, digest }
            })
            .collect())
    }

    /// `get(workspaceId, artifactId)`.
    pub async fn get(&self, workspace_id: &str, artifact_id: &str) -> Result<Option<WorkspaceArtifactView>, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let found = self.list(ws).await?.into_iter().find(|v| v.artifact.id == id);
        if let Some(ref hook) = self.options.on_after_get {
            hook(ws, id).await;
        }
        Ok(found)
    }

    /// `create(workspaceId, content, options)`.
    pub async fn create(
        &self,
        workspace_id: &str,
        content: WorkspaceArtifactContent,
        options: WorkspaceArtifactWriteOptions<'_>,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = require_workspace_id(workspace_id)?;
        if !is_workspace_artifact_title(&content.title) {
            return Err(title_rule());
        }
        assert_no_credential_files(&content.sources)?;
        let locks = self.locks_for(ws);
        let _g = locks.pages.lock().await;
        let mut draft = self.load_pages_unlocked(ws)?;
        if draft.artifacts.len() >= WORKSPACE_ARTIFACT_LIMITS.per_workspace {
            return Err(format!(
                "This workspace already has {} artifacts. Update or delete one first.",
                WORKSPACE_ARTIFACT_LIMITS.per_workspace
            ));
        }
        let title = if options.unique_title {
            let taken: HashSet<String> = draft.artifacts.iter().map(|a| a.visual.title.clone()).collect();
            free_workspace_artifact_title(&content.title, &taken)?
        } else {
            content.title.clone()
        };
        if let Some(named) = draft.artifacts.iter().find(|a| a.visual.title == title) {
            return Err(format!(
                "An artifact named \"{title}\" already exists here (id {}). Update it by that id instead.",
                named.id
            ));
        }
        let id = require_artifact_id(&(self.options.new_id)())?.to_owned();
        let now = (self.options.now)();
        let mut visual = content.visual;
        visual.id = id.clone();
        visual.title = title;
        let digest = workspace_artifact_digest(&content.sources, &content.actions);
        let approved_digest = options.approved_digest.filter(|d| d == &digest);
        let artifact = WorkspaceArtifactV1 {
            version: 1,
            id: id.clone(),
            workspace_id: ws.to_owned(),
            description: content.description,
            visual,
            markup: content.markup.clone(),
            markup_dropped: (content.markup.is_none() && content.markup_dropped).then_some(true),
            initial_state: content.initial_state,
            sources: content.sources,
            actions: content.actions,
            refresh: content.refresh,
            approved_digest,
            created_by_chat_id: options.chat_id,
            revision: 1,
            created_at: now,
            updated_at: now,
        };
        let val = serde_json::to_value(&artifact).map_err(|e| e.to_string())?;
        let checked = parse_workspace_artifact_v1(&val)
            .ok_or_else(|| "The artifact could not be saved because its page is too large or invalid.".to_owned())?;
        draft.artifacts.push(checked);
        fit_pages_to_budget(&mut draft, &id, self.options.artifacts_max_bytes);
        let saved = draft.artifacts.iter().find(|a| a.id == id).cloned().ok_or_else(not_found)?;
        self.save_pages_unlocked(ws, &draft)?;
        Ok(saved)
    }

    /// `replace(workspaceId, artifactId, content, options)`.
    pub async fn replace(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        content: WorkspaceArtifactContent,
        options: WorkspaceArtifactWriteOptions<'_>,
    ) -> Result<WorkspaceArtifactV1, String> {
        self.replace_with(workspace_id, artifact_id, move |_| Ok(content), options).await
    }

    /// `replace` taking a closure executed under the workspace's page lock.
    pub async fn replace_with<F>(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        content_for: F,
        mut options: WorkspaceArtifactWriteOptions<'_>,
    ) -> Result<WorkspaceArtifactV1, String>
    where
        F: FnOnce(&WorkspaceArtifactV1) -> Result<WorkspaceArtifactContent, String>,
    {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let locks = self.locks_for(ws);
        let (saved, replaced) = {
            let _g = locks.pages.lock().await;
            let mut draft = self.load_pages_unlocked(ws)?;
            let index = draft.artifacts.iter().position(|a| a.id == id).ok_or_else(not_found)?;
            let previous = draft.artifacts[index].clone();
            let built = content_for(&previous)?;
            if let Some(cb) = options.on_found.as_deref_mut() {
                cb(previous.revision);
            }
            let mut content = built;
            if let Some(ref base) = options.base {
                if previous.visual.title != base.title && content.title == base.title {
                    content.title = previous.visual.title.clone();
                }
                if previous.description != base.description && content.description == base.description {
                    content.description = previous.description.clone();
                }
            }
            if !is_workspace_artifact_title(&content.title) {
                return Err(title_rule());
            }
            assert_no_credential_files(&content.sources)?;
            if let Some(named) = draft.artifacts.iter().find(|a| a.id != id && a.visual.title == content.title) {
                return Err(format!(
                    "Another artifact here (id {}) is already named \"{}\"; pick another title.",
                    named.id, content.title
                ));
            }
            let digest = workspace_artifact_digest(&content.sources, &content.actions);
            let approved_digest = if options.approved_digest.as_deref() == Some(digest.as_str())
                || previous.approved_digest.as_deref() == Some(digest.as_str())
            {
                Some(digest)
            } else {
                None
            };
            if same_artifact_content(&previous, &content) {
                if let Some(ad) = approved_digest {
                    draft.artifacts[index].approved_digest = Some(ad);
                }
                if let Some(ref m) = content.markup
                    && utf16_len(m) <= WORKSPACE_ARTIFACT_LIMITS.markup_chars
                {
                    draft.artifacts[index].markup = Some(m.clone());
                    draft.artifacts[index].markup_dropped = None;
                }
                fit_pages_to_budget(&mut draft, id, self.options.artifacts_max_bytes);
                let out = draft.artifacts[index].clone();
                self.save_pages_unlocked(ws, &draft)?;
                (out, None)
            } else {
                let mut visual = content.visual;
                visual.id = id.to_owned();
                visual.title = content.title;
                let next = WorkspaceArtifactV1 {
                    version: 1,
                    id: id.to_owned(),
                    workspace_id: ws.to_owned(),
                    description: content.description,
                    visual,
                    markup: content.markup.clone(),
                    markup_dropped: (content.markup.is_none() && content.markup_dropped).then_some(true),
                    initial_state: content.initial_state,
                    sources: content.sources,
                    actions: content.actions,
                    refresh: content.refresh,
                    approved_digest,
                    created_by_chat_id: previous.created_by_chat_id.clone(),
                    revision: previous.revision + 1,
                    created_at: previous.created_at,
                    updated_at: (self.options.now)(),
                };
                let val = serde_json::to_value(&next).map_err(|e| e.to_string())?;
                let checked = parse_workspace_artifact_v1(&val).ok_or_else(|| {
                    "The artifact could not be saved because its page is too large or invalid.".to_owned()
                })?;
                draft.artifacts[index] = checked;
                fit_pages_to_budget(&mut draft, id, self.options.artifacts_max_bytes);
                let out = draft.artifacts[index].clone();
                self.save_pages_unlocked(ws, &draft)?;
                let folded = options
                    .fold
                    .as_ref()
                    .is_some_and(|f| f.revision == previous.revision && f.title == previous.visual.title);
                (out, (!folded).then_some(previous))
            }
        };
        if let Some(prev) = replaced {
            self.record_revision(ws, &locks, &prev).await;
        }
        Ok(saved)
    }

    /// `rename(workspaceId, artifactId, title)`.
    pub async fn rename(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        title: &str,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let trimmed = title.trim();
        if !is_workspace_artifact_title(trimmed) {
            return Err(title_rule());
        }
        let locks = self.locks_for(ws);
        let _g = locks.pages.lock().await;
        let mut draft = self.load_pages_unlocked(ws)?;
        if let Some(named) = draft.artifacts.iter().find(|a| a.id != id && a.visual.title == trimmed) {
            return Err(format!(
                "Another artifact here (id {}) is already named \"{trimmed}\"; pick another title.",
                named.id
            ));
        }
        let index = draft.artifacts.iter().position(|a| a.id == id).ok_or_else(not_found)?;
        draft.artifacts[index].visual.title = trimmed.to_owned();
        draft.artifacts[index].updated_at = (self.options.now)();
        fit_pages_to_budget(&mut draft, id, self.options.artifacts_max_bytes);
        let out = draft.artifacts[index].clone();
        self.save_pages_unlocked(ws, &draft)?;
        Ok(out)
    }

    /// `approve(workspaceId, artifactId, digest)`.
    pub async fn approve(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        digest: &str,
    ) -> Result<WorkspaceArtifactV1, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let locks = self.locks_for(ws);
        let _g = locks.pages.lock().await;
        let mut draft = self.load_pages_unlocked(ws)?;
        let index = draft.artifacts.iter().position(|a| a.id == id).ok_or_else(not_found)?;
        if workspace_artifact_digest(&draft.artifacts[index].sources, &draft.artifacts[index].actions) != digest {
            return Err("This artifact changed after you looked at it. Review its commands again.".to_owned());
        }
        draft.artifacts[index].approved_digest = Some(digest.to_owned());
        let out = draft.artifacts[index].clone();
        self.save_pages_unlocked(ws, &draft)?;
        Ok(out)
    }

    /// `saveState(workspaceId, artifactId, revision, state)`.
    pub async fn save_state(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
        state: IndexMap<String, Value>,
    ) -> Result<(), String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let locks = self.locks_for(ws);
        let _g = locks.pages.lock().await;
        let mut draft = self.load_pages_unlocked(ws)?;
        let index = draft.artifacts.iter().position(|a| a.id == id).ok_or_else(not_found)?;
        if draft.artifacts[index].revision != revision {
            return Ok(());
        }
        let mut candidate = draft.artifacts[index].clone();
        candidate.visual.state = Some(state);
        let val = serde_json::to_value(&candidate).map_err(|e| e.to_string())?;
        let next = parse_workspace_artifact_v1(&val)
            .ok_or_else(|| "The artifact's state is too large or uses a reserved key name.".to_owned())?;
        draft.artifacts[index].visual = next.visual;
        fit_page_to_budget(&mut draft, id, self.options.artifacts_max_bytes);
        self.save_pages_unlocked(ws, &draft)
    }

    /// `delete(workspaceId, artifactId)`.
    pub async fn delete(&self, workspace_id: &str, artifact_id: &str) -> Result<bool, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let locks = self.locks_for(ws);
        let removed = {
            let _g = locks.pages.lock().await;
            let mut draft = self.load_pages_unlocked(ws)?;
            let before = draft.artifacts.len();
            draft.artifacts.retain(|a| a.id != id);
            let removed = draft.artifacts.len() != before;
            self.save_pages_unlocked(ws, &draft)?;
            removed
        };
        {
            let _g = locks.snapshots.lock().await;
            let mut draft = self.load_snapshots_unlocked(ws)?;
            draft.snapshots.shift_remove(id);
            self.save_snapshots_unlocked(ws, &draft)?;
        }
        let hist_res: Result<(), String> = {
            let mut h_cache = locks.history.lock().await;
            match self.load_history_unlocked(ws, &mut h_cache) {
                Ok(mut draft) => {
                    draft.revisions.shift_remove(id);
                    self.save_history_unlocked(ws, &draft, &mut h_cache)
                }
                Err(e) => Err(e),
            }
        };
        if let Err(e) = hist_res {
            (self.options.on_history_error)(&e);
        }
        Ok(removed)
    }

    /// `saveSnapshot(workspaceId, artifact, results)`.
    pub async fn save_snapshot(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        revision: u64,
        declared_sources: &[WorkspaceArtifactSourceV1],
        results: &IndexMap<String, WorkspaceArtifactSourceResultV1>,
    ) -> Result<WorkspaceArtifactSnapshotV1, String> {
        let ws = require_workspace_id(workspace_id)?;
        let id = require_artifact_id(artifact_id)?;
        let locks = self.locks_for(ws);
        let _g = locks.snapshots.lock().await;
        let mut draft = self.load_snapshots_unlocked(ws)?;
        let previous = draft.snapshots.get(id).cloned();
        let mut sources = IndexMap::new();
        for source in declared_sources {
            let name = source.name();
            let before = previous.as_ref().and_then(|p| p.sources.get(name));
            let Some(result) = results.get(name) else {
                if let Some(b) = before {
                    sources.insert(name.to_owned(), b.clone());
                }
                continue;
            };
            if result.status == WorkspaceArtifactSourceStatus::Ok {
                sources.insert(name.to_owned(), result.clone());
                continue;
            }
            let mut merged = result.clone();
            if merged.data_json.is_none()
                && merged.policy_denied != Some(true)
                && let Some(prev_data) = before.and_then(|b| b.data_json.clone())
            {
                merged.data_json = Some(prev_data);
            }
            sources.insert(name.to_owned(), merged);
        }
        let snapshot = WorkspaceArtifactSnapshotV1 {
            file_policy_version: Some(1),
            revision,
            refreshed_at: (self.options.now)(),
            sources,
        };
        draft.snapshots.insert(id.to_owned(), snapshot.clone());
        self.save_snapshots_unlocked(ws, &draft)?;
        Ok(snapshot)
    }

    /// `removeWorkspace(workspaceId)`.
    pub async fn remove_workspace(&self, workspace_id: &str) -> Result<(), String> {
        let ws = require_workspace_id(workspace_id)?;
        let removed_locks = {
            let mut guard = self.locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(ws)
        };
        if let Some(locks) = removed_locks {
            locks.detached.store(true, std::sync::atomic::Ordering::SeqCst);
            let _h = locks.history.lock().await;
        }
        for path in [self.pages_path(ws), self.snapshots_path(ws), self.history_path(ws)] {
            drop(std::fs::remove_file(path));
        }
        Ok(())
    }
}

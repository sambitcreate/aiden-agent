//! Runs workspace artifact sources and action buttons with shared-refresh deduplication,
//! generation ordering, freshness reuse, and policy checks (`main/services/workspace-artifacts/runner.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use indexmap::IndexMap;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::argv_runner::{ArgvPlanOptions, BoundedCommandResult, run_argv_plan, run_bounded_shell};
use crate::file_policy::{
    ArtifactFileError, MAX_EDITOR_LINES, artifact_file_allowed, assert_artifact_file_path, read_workspace_artifact_file,
};
use crate::markup_edits::{safe_cut_byte_index, utf16_len};
use crate::store::WorkspaceArtifactStore;
use crate::types::{
    ResolvedWorkspaceArtifactCommand, WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactChangeReason,
    WorkspaceArtifactPermission, WorkspaceArtifactSourceAccess, WorkspaceArtifactSourceResultV1,
    WorkspaceArtifactSourceStatus, WorkspaceArtifactSourceV1, WorkspaceArtifactV1, WorkspaceArtifactView,
    WorkspaceArtifactsChangedEvent, parse_workspace_artifact_output, resolve_workspace_artifact_command,
    workspace_artifact_command_access, workspace_artifact_source_access,
};

const FOLDER_UNAVAILABLE: &str = "The workspace folder is unavailable.";

/// `WorkspaceArtifactRunContext`.
#[derive(Debug, Clone)]
pub struct WorkspaceArtifactRunContext {
    pub folder_path: Option<PathBuf>,
    pub permission: WorkspaceArtifactPermission,
}

/// `WorkspaceArtifactActionResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceArtifactActionResult {
    pub ok: bool,
    pub output: String,
}

/// `WorkspaceArtifactRefreshOptions`.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceArtifactRefreshOptions {
    pub reuse_from: Option<(u64, Vec<WorkspaceArtifactSourceV1>)>,
}

/// Future helper alias.
pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Injectable shell command executor (`BoundedShellCommandOptions`).
pub type RunShellFn = Arc<
    dyn Fn(
            String,
            PathBuf,
            HashMap<String, String>,
            u64,
            usize,
            Option<CancelSignal>,
        ) -> BoxFut<Result<BoundedCommandResult, String>>
        + Send
        + Sync,
>;
/// Injectable argv plan executor (`runArgvPlan`).
pub type RunArgvFn = Arc<dyn Fn(ArgvPlanOptions) -> BoxFut<Result<BoundedCommandResult, String>> + Send + Sync>;
/// Injectable workspace file reader.
pub type ReadFileFn =
    Arc<dyn Fn(PathBuf, String, Option<CancelSignal>) -> BoxFut<Result<String, ArtifactFileError>> + Send + Sync>;
/// Injectable file-policy check.
pub type FileAllowedFn = Arc<dyn Fn(PathBuf, String) -> BoxFut<Result<bool, String>> + Send + Sync>;

/// Dependencies for [`WorkspaceArtifactRunner`].
#[derive(Clone)]
pub struct WorkspaceArtifactRunnerDeps {
    pub run_shell: RunShellFn,
    pub run_argv: RunArgvFn,
    pub read_file: ReadFileFn,
    pub file_allowed: FileAllowedFn,
    pub env: Arc<dyn Fn() -> HashMap<String, String> + Send + Sync>,
    pub store: WorkspaceArtifactStore,
    pub notify: Arc<dyn Fn(WorkspaceArtifactsChangedEvent) + Send + Sync>,
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl WorkspaceArtifactRunnerDeps {
    /// Production defaults backed by `run_bounded_shell`, `run_argv_plan`, and `read_workspace_artifact_file`.
    pub fn production(
        store: WorkspaceArtifactStore,
        env: Arc<dyn Fn() -> HashMap<String, String> + Send + Sync>,
        notify: Arc<dyn Fn(WorkspaceArtifactsChangedEvent) + Send + Sync>,
    ) -> Self {
        Self {
            run_shell: Arc::new(|cmd, cwd, env_map, timeout_ms, max_bytes, sig| {
                Box::pin(async move { Ok(run_bounded_shell(&cmd, &cwd, &env_map, timeout_ms, max_bytes, sig).await) })
            }),
            run_argv: Arc::new(|opts| Box::pin(async move { Ok(run_argv_plan(opts).await) })),
            read_file: Arc::new(|root, file, sig| {
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || read_workspace_artifact_file(&root, &file, sig.as_ref(), None))
                        .await
                        .unwrap_or(Err(ArtifactFileError::Unreadable("task failed".to_owned())))
                })
            }),
            file_allowed: Arc::new(|root, file| {
                Box::pin(async move { artifact_file_allowed(&root, &file).map_err(|e| e.to_string()) })
            }),
            env,
            store,
            notify,
            now: Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64),
        }
    }
}

/// `workspaceArtifactFolderKey(realFolderPath)`: 16-hex-char SHA-256 prefix of the real folder path.
pub fn workspace_artifact_folder_key(real_folder_path: &Path) -> String {
    let mut h = Sha256::new();
    h.update(real_folder_path.to_string_lossy().as_bytes());
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    hex[..16].to_owned()
}

fn clip(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if utf16_len(trimmed) <= max {
        return trimmed.to_owned();
    }
    let cut = safe_cut_byte_index(trimmed, max.saturating_sub(1));
    format!("{}…", &trimmed[..cut])
}

fn head_and_tail(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    const GAP: &str = " … ";
    let total = utf16_len(trimmed);
    if total <= max || max < 2 * utf16_len(GAP) {
        return clip(trimmed, max);
    }
    let room = max - utf16_len(GAP);
    let head_u16 = (room as f64 * 0.4).floor() as usize;
    let head_byte = safe_cut_byte_index(trimmed, head_u16);
    let tail_from_u16 = total.saturating_sub(room - head_u16);
    let mut tail_byte = safe_cut_byte_index(trimmed, tail_from_u16);
    // If tail_from_u16 landed inside a surrogate pair, advance past that char.
    if utf16_len(&trimmed[..tail_byte]) < tail_from_u16
        && let Some(ch) = trimmed[tail_byte..].chars().next()
    {
        tail_byte += ch.len_utf8();
    }
    format!("{}{GAP}{}", trimmed[..head_byte].trim_end(), trimmed[tail_byte..].trim_start())
}

fn format_failure(result: &BoundedCommandResult) -> String {
    let reason = if result.timed_out {
        "Timed out.".to_owned()
    } else if result.output_limit_exceeded {
        "Printed more than an artifact can hold.".to_owned()
    } else {
        match result.exit_code {
            Some(code) => format!("Exited with code {code}."),
            None => "Exited with code ?.".to_owned(),
        }
    };
    let raw_detail = if !result.stderr.is_empty() { &result.stderr } else { &result.stdout };
    let budget = WORKSPACE_ARTIFACT_LIMITS.error_chars.saturating_sub(reason.len() + 1);
    let detail = head_and_tail(raw_detail, budget);
    if detail.is_empty() { reason } else { format!("{reason} {detail}") }
}

fn too_large_file(file: &str) -> String {
    format!(
        "{file} is larger than the {} KiB an artifact can read.",
        WORKSPACE_ARTIFACT_LIMITS.source_output_bytes / 1024
    )
}

fn format_file_error(file: &str, error: &ArtifactFileError) -> String {
    match error {
        ArtifactFileError::NotFound(_) => format!("There is no file at {file}."),
        ArtifactFileError::TooLarge => too_large_file(file),
        ArtifactFileError::Aborted => "Cancelled.".to_owned(),
        ArtifactFileError::NotText(_) => format!("{file} is not a text file."),
        ArtifactFileError::Unreadable(msg) if msg.contains("more than 50,000 lines") => {
            format!(
                "{file} has more than {} lines, more than an artifact can read.",
                format_with_commas(MAX_EDITOR_LINES)
            )
        }
        other => other.to_string(),
    }
}

fn format_with_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn verified_folder(folder: &Path) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(folder).map_err(|_| FOLDER_UNAVAILABLE.to_owned())?;
    let meta = std::fs::metadata(&real).map_err(|_| FOLDER_UNAVAILABLE.to_owned())?;
    if meta.is_dir() { Ok(real) } else { Err(FOLDER_UNAVAILABLE.to_owned()) }
}

fn same_source(a: &WorkspaceArtifactSourceV1, b: &WorkspaceArtifactSourceV1) -> bool {
    a == b
}

fn fresh_for_ms(artifact: &WorkspaceArtifactV1) -> u64 {
    artifact.refresh.interval_seconds.unwrap_or(WORKSPACE_ARTIFACT_LIMITS.min_interval_seconds) * 1000
}

type SourceResults = IndexMap<String, WorkspaceArtifactSourceResultV1>;

fn reusable_reads(
    view: &WorkspaceArtifactView,
    reuse_from: Option<&(u64, Vec<WorkspaceArtifactSourceV1>)>,
    approved: bool,
    context: &WorkspaceArtifactRunContext,
    now: u64,
) -> SourceResults {
    let (Some((prev_rev, prev_sources)), Some(snapshot)) = (reuse_from, view.snapshot.as_ref()) else {
        return IndexMap::new();
    };
    let Some(ref folder) = context.folder_path else { return IndexMap::new() };
    let folder_key = workspace_artifact_folder_key(folder);
    let window = fresh_for_ms(&view.artifact);
    let mut reused = IndexMap::new();
    for source in &view.artifact.sources {
        let Some(result) = snapshot.sources.get(source.name()) else { continue };
        if result.status != WorkspaceArtifactSourceStatus::Ok || result.data_json.is_none() {
            continue;
        }
        if now < result.at || now - result.at >= window {
            continue;
        }
        if result.folder.as_deref() != Some(folder_key.as_str()) {
            continue;
        }
        let before = if snapshot.revision == view.artifact.revision {
            Some(source)
        } else if snapshot.revision == *prev_rev {
            prev_sources.iter().find(|s| s.name() == source.name())
        } else {
            None
        };
        if before.is_none_or(|b| !same_source(b, source)) {
            continue;
        }
        if workspace_artifact_source_access(context.permission, true, source, approved)
            != WorkspaceArtifactSourceAccess::Run
        {
            continue;
        }
        reused.insert(source.name().to_owned(), result.clone());
    }
    reused
}

fn cancelled_results(sources: &[WorkspaceArtifactSourceV1], at: u64) -> SourceResults {
    sources
        .iter()
        .map(|s| {
            (
                s.name().to_owned(),
                WorkspaceArtifactSourceResultV1 {
                    status: WorkspaceArtifactSourceStatus::Error,
                    policy_denied: None,
                    at,
                    data_json: None,
                    error: Some("Cancelled.".to_owned()),
                    folder: None,
                },
            )
        })
        .collect()
}

struct SharedRefresh {
    key: String,
    generation: u64,
    cancel: CancelSignal,
    callers: std::sync::atomic::AtomicUsize,
    done: tokio::sync::watch::Receiver<Option<Result<SourceResults, String>>>,
}

#[derive(Default)]
struct RunnerState {
    in_flight: HashMap<String, Arc<SharedRefresh>>,
    generations: HashMap<String, u64>,
    live: HashMap<String, Vec<Arc<SharedRefresh>>>,
    saved_generation: HashMap<String, u64>,
}

impl RunnerState {
    fn should_save(&self, id: &str, entry: &SharedRefresh) -> bool {
        if entry.cancel.is_cancelled() || entry.generation <= self.saved_generation.get(id).copied().unwrap_or(0) {
            return false;
        }
        if let Some(list) = self.live.get(id) {
            for other in list {
                if other.generation > entry.generation && !other.cancel.is_cancelled() {
                    return false;
                }
            }
        }
        true
    }
}

/// `WorkspaceArtifactRunner`.
#[derive(Clone)]
pub struct WorkspaceArtifactRunner {
    deps: WorkspaceArtifactRunnerDeps,
    state: Arc<Mutex<RunnerState>>,
}

impl WorkspaceArtifactRunner {
    /// Creates a new runner over `deps`.
    pub fn new(deps: WorkspaceArtifactRunnerDeps) -> Self {
        Self { deps, state: Arc::new(Mutex::new(RunnerState::default())) }
    }

    async fn run_source(
        deps: WorkspaceArtifactRunnerDeps,
        source: WorkspaceArtifactSourceV1,
        approved: bool,
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
    ) -> WorkspaceArtifactSourceResultV1 {
        let at = (deps.now)();
        let access =
            workspace_artifact_source_access(context.permission, context.folder_path.is_some(), &source, approved);
        if access == WorkspaceArtifactSourceAccess::Blocked {
            return WorkspaceArtifactSourceResultV1 {
                status: WorkspaceArtifactSourceStatus::Blocked,
                policy_denied: None,
                at,
                data_json: None,
                error: Some("Workspace access is off.".to_owned()),
                folder: None,
            };
        }
        if access == WorkspaceArtifactSourceAccess::NeedsApproval {
            return WorkspaceArtifactSourceResultV1 {
                status: WorkspaceArtifactSourceStatus::Blocked,
                policy_denied: None,
                at,
                data_json: None,
                error: Some("Waiting for you to allow this page’s commands.".to_owned()),
                folder: None,
            };
        }
        let Some(root) = context.folder_path else {
            return WorkspaceArtifactSourceResultV1 {
                status: WorkspaceArtifactSourceStatus::Blocked,
                policy_denied: None,
                at,
                data_json: None,
                error: Some("Workspace access is off.".to_owned()),
                folder: None,
            };
        };

        let text = match &source {
            WorkspaceArtifactSourceV1::File { file, .. } => {
                if let Err(err) = assert_artifact_file_path(file) {
                    return WorkspaceArtifactSourceResultV1 {
                        status: WorkspaceArtifactSourceStatus::Error,
                        policy_denied: Some(true),
                        at,
                        data_json: None,
                        error: Some(clip(&format_file_error(file, &err), WORKSPACE_ARTIFACT_LIMITS.error_chars)),
                        folder: None,
                    };
                }
                let fut = (deps.read_file)(root.clone(), file.clone(), signal.clone());
                let res = tokio::time::timeout(
                    std::time::Duration::from_millis(WORKSPACE_ARTIFACT_LIMITS.source_timeout_ms),
                    fut,
                )
                .await;
                let text = match res {
                    Ok(Ok(t)) => t,
                    Ok(Err(err)) => {
                        return WorkspaceArtifactSourceResultV1 {
                            status: WorkspaceArtifactSourceStatus::Error,
                            policy_denied: err.is_policy_denied().then_some(true),
                            at,
                            data_json: None,
                            error: Some(clip(&format_file_error(file, &err), WORKSPACE_ARTIFACT_LIMITS.error_chars)),
                            folder: None,
                        };
                    }
                    Err(_) => {
                        return WorkspaceArtifactSourceResultV1 {
                            status: WorkspaceArtifactSourceStatus::Error,
                            policy_denied: None,
                            at,
                            data_json: None,
                            error: Some(clip(
                                &format!("Reading {file} timed out."),
                                WORKSPACE_ARTIFACT_LIMITS.error_chars,
                            )),
                            folder: None,
                        };
                    }
                };
                if text.len() > WORKSPACE_ARTIFACT_LIMITS.source_output_bytes {
                    return WorkspaceArtifactSourceResultV1 {
                        status: WorkspaceArtifactSourceStatus::Error,
                        policy_denied: None,
                        at,
                        data_json: None,
                        error: Some(too_large_file(file)),
                        folder: None,
                    };
                }
                text
            }
            WorkspaceArtifactSourceV1::Shell { command, .. } => {
                let res = (deps.run_shell)(
                    command.clone(),
                    root.clone(),
                    (deps.env)(),
                    WORKSPACE_ARTIFACT_LIMITS.source_timeout_ms,
                    WORKSPACE_ARTIFACT_LIMITS.source_output_bytes,
                    signal,
                )
                .await;
                let result = match res {
                    Ok(r) => r,
                    Err(_) => {
                        return WorkspaceArtifactSourceResultV1 {
                            status: WorkspaceArtifactSourceStatus::Error,
                            policy_denied: None,
                            at,
                            data_json: None,
                            error: Some("The command cannot be run.".to_owned()),
                            folder: None,
                        };
                    }
                };
                if result.aborted {
                    return WorkspaceArtifactSourceResultV1 {
                        status: WorkspaceArtifactSourceStatus::Error,
                        policy_denied: None,
                        at,
                        data_json: None,
                        error: Some("Cancelled.".to_owned()),
                        folder: None,
                    };
                }
                if result.exit_code != Some(0) || result.timed_out || result.output_limit_exceeded {
                    return WorkspaceArtifactSourceResultV1 {
                        status: WorkspaceArtifactSourceStatus::Error,
                        policy_denied: None,
                        at,
                        data_json: None,
                        error: Some(format_failure(&result)),
                        folder: None,
                    };
                }
                result.stdout
            }
        };

        match parse_workspace_artifact_output(source.parse_mode(), &text) {
            Ok(data_json) => WorkspaceArtifactSourceResultV1 {
                status: WorkspaceArtifactSourceStatus::Ok,
                policy_denied: None,
                at,
                data_json: Some(data_json),
                error: None,
                folder: Some(workspace_artifact_folder_key(&root)),
            },
            Err(error) => WorkspaceArtifactSourceResultV1 {
                status: WorkspaceArtifactSourceStatus::Error,
                policy_denied: None,
                at,
                data_json: None,
                error: Some(error),
                folder: None,
            },
        }
    }

    async fn run_sources(
        deps: WorkspaceArtifactRunnerDeps,
        sources: Vec<WorkspaceArtifactSourceV1>,
        approved: bool,
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
    ) -> SourceResults {
        let mut handles = Vec::with_capacity(sources.len());
        for source in sources {
            let name = source.name().to_owned();
            let deps = deps.clone();
            let ctx = context.clone();
            let sig = signal.clone();
            handles.push((name, tokio::spawn(Self::run_source(deps, source, approved, ctx, sig))));
        }
        let mut out = IndexMap::new();
        for (name, handle) in handles {
            let res = handle.await.unwrap_or(WorkspaceArtifactSourceResultV1 {
                status: WorkspaceArtifactSourceStatus::Error,
                policy_denied: None,
                at: (deps.now)(),
                data_json: None,
                error: Some("The command cannot be run.".to_owned()),
                folder: None,
            });
            out.insert(name, res);
        }
        out
    }

    /// `check(sources, approved, context, signal)`: runs sources once and saves nothing.
    pub async fn check(
        &self,
        sources: &[WorkspaceArtifactSourceV1],
        approved: bool,
        mut context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
    ) -> SourceResults {
        if signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return cancelled_results(sources, (self.deps.now)());
        }
        if let Some(ref folder) = context.folder_path {
            match verified_folder(folder) {
                Ok(real) => context.folder_path = Some(real),
                Err(msg) => {
                    let at = (self.deps.now)();
                    return sources
                        .iter()
                        .map(|s| {
                            (
                                s.name().to_owned(),
                                WorkspaceArtifactSourceResultV1 {
                                    status: WorkspaceArtifactSourceStatus::Error,
                                    policy_denied: None,
                                    at,
                                    data_json: None,
                                    error: Some(msg.clone()),
                                    folder: None,
                                },
                            )
                        })
                        .collect();
                }
            }
        }
        Self::run_sources(self.deps.clone(), sources.to_vec(), approved, context, signal).await
    }

    /// `refresh(workspaceId, artifactId, context, signal, options)`.
    pub async fn refresh(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
        options: WorkspaceArtifactRefreshOptions,
    ) -> Result<SourceResults, String> {
        let view = self
            .deps
            .store
            .get(workspace_id, artifact_id)
            .await?
            .ok_or_else(|| "No artifact with that id exists in this workspace.".to_owned())?;
        if signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Ok(cancelled_results(&view.artifact.sources, (self.deps.now)()));
        }
        let id = format!("{workspace_id}:{artifact_id}");
        let approved = view.artifact.approved_digest.as_deref() == Some(view.digest.as_str());
        let mut folder_path = context.folder_path.clone();
        let mut folder_error: Option<String> = None;
        if let Some(ref folder) = folder_path {
            match verified_folder(folder) {
                Ok(real) => folder_path = Some(real),
                Err(msg) => folder_error = Some(msg),
            }
        }
        if signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Ok(cancelled_results(&view.artifact.sources, (self.deps.now)()));
        }
        let resolved_ctx =
            WorkspaceArtifactRunContext { folder_path: folder_path.clone(), permission: context.permission };
        let full_key = format!(
            "{}\0{approved}\0{:?}\0{}",
            view.digest,
            context.permission,
            folder_path.as_ref().map(|p| p.to_string_lossy()).unwrap_or_default()
        );
        let mut reused = if folder_error.is_none() {
            reusable_reads(&view, options.reuse_from.as_ref(), approved, &resolved_ctx, (self.deps.now)())
        } else {
            IndexMap::new()
        };
        if let Some(ref folder) = folder_path {
            let mut disallowed = HashSet::new();
            for source in &view.artifact.sources {
                if let WorkspaceArtifactSourceV1::File { name, file, .. } = source
                    && reused.contains_key(name)
                {
                    let ok = (self.deps.file_allowed)(folder.clone(), file.clone()).await.unwrap_or(false);
                    if !ok {
                        disallowed.insert(name.clone());
                    }
                }
            }
            for name in disallowed {
                reused.shift_remove(&name);
            }
        }
        if signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Ok(cancelled_results(&view.artifact.sources, (self.deps.now)()));
        }
        let mut reused_names: Vec<String> = reused.keys().cloned().collect();
        reused_names.sort();
        let key = if reused_names.is_empty() {
            full_key.clone()
        } else {
            format!("{full_key}\0reuse\0{}", reused_names.join("\0"))
        };

        let shared = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let existing = st.in_flight.get(&id).cloned();
            let joinable =
                existing.as_ref().is_some_and(|e| !e.cancel.is_cancelled() && (e.key == key || e.key == full_key));
            if let Some(e) = existing.filter(|_| joinable) {
                e.callers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                e
            } else {
                let generation = st.generations.get(&id).copied().unwrap_or(0) + 1;
                st.generations.insert(id.clone(), generation);
                let cancel = CancelSignal::new();
                let (tx, rx) = tokio::sync::watch::channel(None);
                let entry = Arc::new(SharedRefresh {
                    key,
                    generation,
                    cancel: cancel.clone(),
                    callers: std::sync::atomic::AtomicUsize::new(1),
                    done: rx,
                });
                st.in_flight.insert(id.clone(), Arc::clone(&entry));
                st.live.entry(id.clone()).or_default().push(Arc::clone(&entry));

                let deps = self.deps.clone();
                let state = Arc::clone(&self.state);
                let ws = workspace_id.to_owned();
                let art_id = artifact_id.to_owned();
                let id_clone = id.clone();
                let entry_clone = Arc::clone(&entry);
                let view_clone = view.clone();
                tokio::spawn(async move {
                    let results: SourceResults = if let Some(ref f_err) = folder_error {
                        let at = (deps.now)();
                        view_clone
                            .artifact
                            .sources
                            .iter()
                            .map(|s| {
                                (
                                    s.name().to_owned(),
                                    WorkspaceArtifactSourceResultV1 {
                                        status: WorkspaceArtifactSourceStatus::Error,
                                        policy_denied: None,
                                        at,
                                        data_json: None,
                                        error: Some(f_err.clone()),
                                        folder: None,
                                    },
                                )
                            })
                            .collect()
                    } else {
                        let to_run: Vec<WorkspaceArtifactSourceV1> = view_clone
                            .artifact
                            .sources
                            .iter()
                            .filter(|s| !reused.contains_key(s.name()))
                            .cloned()
                            .collect();
                        let ran =
                            Self::run_sources(deps.clone(), to_run, approved, resolved_ctx, Some(cancel.clone())).await;
                        let mut combined = IndexMap::new();
                        for source in &view_clone.artifact.sources {
                            if let Some(r) = reused.get(source.name()) {
                                combined.insert(source.name().to_owned(), r.clone());
                            } else if let Some(r) = ran.get(source.name()) {
                                combined.insert(source.name().to_owned(), r.clone());
                            }
                        }
                        combined
                    };

                    let should = state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .should_save(&id_clone, &entry_clone);
                    let outcome: Result<SourceResults, String> = if should {
                        match deps.store.get(&ws, &art_id).await {
                            Ok(Some(current)) if current.digest == view_clone.digest => {
                                let still_should = {
                                    let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                    if st.should_save(&id_clone, &entry_clone) {
                                        st.saved_generation.insert(id_clone.clone(), generation);
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if still_should {
                                    if let Err(err) = deps
                                        .store
                                        .save_snapshot(
                                            &ws,
                                            &current.artifact.id,
                                            current.artifact.revision,
                                            &current.artifact.sources,
                                            &results,
                                        )
                                        .await
                                    {
                                        Err(err)
                                    } else {
                                        (deps.notify)(WorkspaceArtifactsChangedEvent {
                                            workspace_id: ws.clone(),
                                            artifact_id: art_id.clone(),
                                            reason: WorkspaceArtifactChangeReason::Refreshed,
                                            chat_id: None,
                                        });
                                        Ok(results)
                                    }
                                } else {
                                    Ok(results)
                                }
                            }
                            Ok(_) => Ok(results),
                            Err(err) => Err(err),
                        }
                    } else {
                        Ok(results)
                    };

                    {
                        let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if st.in_flight.get(&id_clone).is_some_and(|e| Arc::ptr_eq(e, &entry_clone)) {
                            st.in_flight.remove(&id_clone);
                        }
                        if let Some(list) = st.live.get_mut(&id_clone) {
                            list.retain(|e| !Arc::ptr_eq(e, &entry_clone));
                            if list.is_empty() {
                                st.live.remove(&id_clone);
                            }
                        }
                    }
                    drop(tx.send(Some(outcome)));
                });
                entry
            }
        };

        let mut rx = shared.done.clone();
        let wait_done = async {
            loop {
                if let Some(res) = rx.borrow().clone() {
                    return res;
                }
                if rx.changed().await.is_err() {
                    return Ok(cancelled_results(&view.artifact.sources, (self.deps.now)()));
                }
            }
        };

        if let Some(sig) = signal {
            tokio::pin!(wait_done);
            tokio::select! {
                res = &mut wait_done => {
                    shared.callers.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    res
                }
                () = sig.cancelled() => {
                    if shared.callers.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                        shared.cancel.cancel();
                        // Whoever cancelled may change the folder next, so its commands end first.
                        drop(wait_done.await);
                    }
                    Ok(cancelled_results(&view.artifact.sources, (self.deps.now)()))
                }
            }
        } else {
            let res = wait_done.await;
            shared.callers.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            res
        }
    }

    /// `runAction(workspaceId, artifactId, actionName, args, context, signal, expectedDigest)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_action(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        action_name: &str,
        args: &[Value],
        context: WorkspaceArtifactRunContext,
        signal: Option<CancelSignal>,
        expected_digest: &str,
    ) -> Result<WorkspaceArtifactActionResult, String> {
        let view = self
            .deps
            .store
            .get(workspace_id, artifact_id)
            .await?
            .ok_or_else(|| "No artifact with that id exists in this workspace.".to_owned())?;
        if expected_digest != view.digest {
            return Err("This page changed after you pressed the button. Try it again.".to_owned());
        }
        let action = view
            .artifact
            .actions
            .iter()
            .find(|a| a.name == action_name)
            .ok_or_else(|| format!("This page has no button named \"{action_name}\"."))?;
        let approved = view.artifact.approved_digest.as_deref() == Some(view.digest.as_str());
        let access = workspace_artifact_command_access(context.permission, context.folder_path.is_some(), approved);
        if access == WorkspaceArtifactSourceAccess::Blocked {
            return Err("Workspace access is off, so this page’s buttons can’t run.".to_owned());
        }
        if access == WorkspaceArtifactSourceAccess::NeedsApproval {
            return Err("Allow this page’s commands first.".to_owned());
        }
        let resolved = resolve_workspace_artifact_command(action, args)?;
        let cwd = verified_folder(context.folder_path.as_deref().ok_or_else(|| FOLDER_UNAVAILABLE.to_owned())?)?;
        let result = match resolved {
            ResolvedWorkspaceArtifactCommand::Argv { steps, .. } => {
                (self.deps.run_argv)(ArgvPlanOptions {
                    steps,
                    cwd,
                    env: (self.deps.env)(),
                    timeout_ms: WORKSPACE_ARTIFACT_LIMITS.action_timeout_ms,
                    max_output_bytes: WORKSPACE_ARTIFACT_LIMITS.source_output_bytes,
                    signal,
                })
                .await?
            }
            ResolvedWorkspaceArtifactCommand::Shell { command, .. } => {
                (self.deps.run_shell)(
                    command,
                    cwd,
                    (self.deps.env)(),
                    WORKSPACE_ARTIFACT_LIMITS.action_timeout_ms,
                    WORKSPACE_ARTIFACT_LIMITS.source_output_bytes,
                    signal,
                )
                .await?
            }
        };
        if result.aborted {
            return Err("Cancelled.".to_owned());
        }
        let ok = result.exit_code == Some(0) && !result.timed_out && !result.output_limit_exceeded;
        let joined = [result.stdout.as_str(), result.stderr.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let output = clip(&joined, WORKSPACE_ARTIFACT_LIMITS.action_output_chars);
        Ok(WorkspaceArtifactActionResult { ok, output: if ok { output } else { format_failure(&result) } })
    }
}

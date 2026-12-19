//! Writing a design app on disk (`main/services/design-canvas/app-server/mock-app.ts`),
//! unified onto canonical `app_server_a::app_page_files`, `app_server_a::app_detect`,
//! `canvas_store::canvas_config`, and `design_md::{draft, reader}`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

pub use crate::app_server_a::app_detect::read_workspace_patterns;
pub use crate::app_server_a::app_page_files::{
    ConfinedTarget, PageFileFs, PageFsError, PageLstatInfo, ReadBytesFailure, ReadBytesResult, RealPageFileFs,
    TargetRefusalReason, WriteConfinedResult, confined_target, create_page_file, read_regular_file_bytes,
    write_confined_file,
};
use crate::design_md::draft::design_md_draft_result_for;
use crate::design_md::lint_client::LintFailureStatus;
use crate::design_md::linter::DesignMdExportFormat;
pub use crate::design_md::reader::{
    DesignMdContentExportState, DesignMdContentState, DesignMdReader as RealDesignMdReader,
};

use super::app_routes::{RealRouteFs, RouteFs, confined_root, read_route_file};
use super::canvas_config::{
    CanvasConfigInspection, CanvasConfigText, SaveCanvasConfigChoice, SaveCanvasConfigOutcome, inspect_canvas_config,
    read_canvas_config_text, save_canvas_config_app,
};
use super::launch_support::BoxFuture;
use super::mock_app_core::{
    DesignMockKind, MOCK_FOLDERS, MockConfigFile, MockConfigInput, MockFolderState, UI_ROOT_CANDIDATES,
    exposed_globals, guess_ui_root, is_mock_folder, is_mock_package, mock_config,
};
use super::routes_core::scan_ts_tokens;
use super::server_core::{DesktopShell, WorkspacePatterns, is_path_inside, parse_package_json};

/// Bounded template read caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemplateLimits {
    /// Maximum number of files.
    pub files: usize,
    /// Maximum total bytes across all files.
    pub total_bytes: usize,
    /// Maximum bytes per file.
    pub file_bytes: usize,
    /// Maximum folder depth.
    pub depth: usize,
}

/// Default template limits.
pub const TEMPLATE_LIMITS: TemplateLimits =
    TemplateLimits { files: 64, total_bytes: 1024 * 1024, file_bytes: 256 * 1024, depth: 6 };

const PACKAGE_JSON_CAP: usize = 64 * 1024;
const FILE_MODE: u32 = 0o644;

/// Where the template lives: packaged app resources, or the repository in development.
pub fn design_app_template_dir(is_packaged: bool, resources_path: &Path, app_path: &Path) -> PathBuf {
    if is_packaged {
        resources_path.join("design-app-template")
    } else {
        app_path.join("resources").join("design-app-template")
    }
}

/// Template read result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadTemplateResult {
    /// Sorted map of template-relative POSIX paths to bytes.
    Ok(BTreeMap<String, Vec<u8>>),
    /// Template missing, contained links/special files, or exceeded limits.
    TemplateProblem,
}

/// Read the template directory bounded and without following links, using canonical
/// `app_server_a::app_page_files::read_regular_file_bytes`.
pub fn read_template(dir: &Path, limits: TemplateLimits) -> ReadTemplateResult {
    let Ok(root) = fs::canonicalize(dir) else {
        return ReadTemplateResult::TemplateProblem;
    };
    let mut files = BTreeMap::new();
    let mut total = 0usize;

    fn walk(
        absolute: &Path,
        relative: &str,
        depth: usize,
        cap: TemplateLimits,
        files: &mut BTreeMap<String, Vec<u8>>,
        total: &mut usize,
    ) -> bool {
        if depth > cap.depth {
            return false;
        }
        let Ok(read_dir) = fs::read_dir(absolute) else { return false };
        let mut names = Vec::new();
        for entry in read_dir {
            let Ok(entry) = entry else { return false };
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        for name in names {
            let child = absolute.join(&name);
            let rel = if relative.is_empty() { name } else { format!("{relative}/{name}") };
            let Ok(info) = fs::symlink_metadata(&child) else { return false };
            if info.file_type().is_symlink() {
                return false;
            }
            if info.is_dir() {
                if !walk(&child, &rel, depth + 1, cap, files, total) {
                    return false;
                }
                continue;
            }
            if !info.is_file() || files.len() >= cap.files {
                return false;
            }
            match read_regular_file_bytes(&child, cap.file_bytes, false) {
                ReadBytesResult::Ok { bytes, .. } => {
                    *total = total.saturating_add(bytes.len());
                    if *total > cap.total_bytes {
                        return false;
                    }
                    files.insert(rel, bytes);
                }
                ReadBytesResult::Err(_) => return false,
            }
        }
        true
    }

    if !walk(&root, "", 0, limits, &mut files, &mut total) || !files.contains_key("package.json") {
        return ReadTemplateResult::TemplateProblem;
    }
    ReadTemplateResult::Ok(files)
}

fn mock_folder_state(real_root: &Path, folder: &str) -> MockFolderState {
    let absolute = real_root.join(folder);
    let info = match fs::symlink_metadata(&absolute) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return MockFolderState::Missing,
        Err(_) => return MockFolderState::Taken,
    };
    if info.file_type().is_symlink() || !info.is_dir() {
        return MockFolderState::Taken;
    }
    match read_regular_file_bytes(&absolute.join("package.json"), PACKAGE_JSON_CAP, false) {
        ReadBytesResult::Ok { bytes, .. } => {
            let text = String::from_utf8_lossy(&bytes);
            if is_mock_package(parse_package_json(&text).as_ref()) {
                MockFolderState::Mock
            } else {
                MockFolderState::Taken
            }
        }
        ReadBytesResult::Err(_) => MockFolderState::Taken,
    }
}

/// Inspect each `MOCK_FOLDERS` entry without following symlinks.
pub fn mock_folder_states(workspace_root: &Path) -> HashMap<String, MockFolderState> {
    let real_root = fs::canonicalize(workspace_root).ok();
    let mut states = HashMap::new();
    for folder in MOCK_FOLDERS {
        let state = match &real_root {
            Some(root) => mock_folder_state(root, folder),
            None => MockFolderState::Taken,
        };
        states.insert(folder.to_owned(), state);
    }
    states
}

/// Whether `app_root` is a real design app folder on disk.
pub fn is_design_app_root(real_root: &Path, app_root: &str) -> bool {
    is_mock_folder(app_root) && mock_folder_state(real_root, app_root) == MockFolderState::Mock
}

/// Disk facts that [`super::mock_app_core::mock_offer`] decides from.
#[derive(Debug, Clone, PartialEq)]
pub struct MockOfferInputs {
    /// Folder states for `MOCK_FOLDERS`.
    pub folders: HashMap<String, MockFolderState>,
    /// Workspace include/exclude patterns.
    pub patterns: WorkspacePatterns,
    /// Inspected `.aiden/canvas.json`, or `None` if missing.
    pub config: Option<CanvasConfigInspection>,
}

/// Read folder states, workspace patterns, and `.aiden/canvas.json` from disk.
pub fn read_mock_inputs(workspace_root: &Path) -> MockOfferInputs {
    let folders = mock_folder_states(workspace_root);
    let patterns = read_workspace_patterns(workspace_root);
    let config = match read_canvas_config_text(workspace_root) {
        CanvasConfigText::Ok { text } => Some(inspect_canvas_config(&text)),
        CanvasConfigText::Missing => None,
        _ => Some(CanvasConfigInspection::Invalid),
    };
    MockOfferInputs { folders, patterns, config }
}

// ---- react-nonweb first pass (S109) ----

const JSX_SCAN_ENTRIES: usize = 400;
const PRELOAD_FILES: usize = 8;
const PRELOAD_DEPTH: usize = 4;
const PRELOAD_BYTES: usize = 256 * 1024;
const PRELOAD_SCAN_ENTRIES: usize = 2000;

fn skip_folder(name: &str) -> bool {
    name.starts_with('.') || name.eq_ignore_ascii_case("node_modules")
}

fn is_preload_filename(name: &str) -> bool {
    if !name.starts_with("preload") || name.contains('/') {
        return false;
    }
    matches!(name.rsplit_once('.').map(|(_, ext)| ext), Some("ts" | "js" | "mjs" | "cjs"))
}

fn has_jsx(fs_ops: &dyn RouteFs, absolute: &Path, levels: usize, entries_seen: &mut usize) -> bool {
    let Ok(entries) = fs_ops.readdir(absolute) else { return false };
    for entry in &entries {
        *entries_seen += 1;
        if *entries_seen > JSX_SCAN_ENTRIES {
            return false;
        }
        if entry.is_file && !entry.is_symlink && (entry.name.ends_with(".tsx") || entry.name.ends_with(".jsx")) {
            return true;
        }
    }
    if levels <= 1 {
        return false;
    }
    for entry in &entries {
        if entry.is_dir
            && !entry.is_symlink
            && !skip_folder(&entry.name)
            && has_jsx(fs_ops, &absolute.join(&entry.name), levels - 1, entries_seen)
        {
            return true;
        }
    }
    false
}

fn preload_globals(fs_ops: &dyn RouteFs, source_real: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut entries_seen = 0usize;

    fn walk(fs_ops: &dyn RouteFs, absolute: &Path, depth: usize, found: &mut Vec<PathBuf>, entries_seen: &mut usize) {
        if found.len() >= PRELOAD_FILES || depth > PRELOAD_DEPTH {
            return;
        }
        let Ok(mut entries) = fs_ops.readdir(absolute) else { return };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in entries {
            *entries_seen += 1;
            if *entries_seen > PRELOAD_SCAN_ENTRIES || found.len() >= PRELOAD_FILES {
                return;
            }
            if entry.is_symlink {
                continue;
            }
            if entry.is_file && is_preload_filename(&entry.name) {
                found.push(absolute.join(&entry.name));
            } else if entry.is_dir && !skip_folder(&entry.name) {
                walk(fs_ops, &absolute.join(&entry.name), depth + 1, found, entries_seen);
            }
        }
    }

    walk(fs_ops, source_real, 0, &mut found, &mut entries_seen);
    let mut globals = Vec::new();
    for file in found {
        let Some(read) = read_route_file(&file, PRELOAD_BYTES) else { continue };
        let Some(tokens) = scan_ts_tokens(&read.value, None, false) else { continue };
        for name in exposed_globals(&tokens) {
            if !globals.contains(&name) {
                globals.push(name);
            }
        }
    }
    globals
}

/// Input to [`first_mock_config`].
#[derive(Debug, Clone)]
pub struct FirstMockConfigInput<'a> {
    /// Starter or react-nonweb.
    pub kind: DesignMockKind,
    /// Source root for react-nonweb.
    pub source: Option<&'a str>,
    /// Optional desktop shell.
    pub shell: Option<DesktopShell>,
    /// True for React Native / Expo.
    pub react_native: bool,
}

/// Build the initial `aiden.mock.json` for a workspace by inspecting its UI folders and preload scripts.
pub fn first_mock_config(
    workspace_root: &Path,
    input: FirstMockConfigInput<'_>,
    fs_ops: Option<&dyn RouteFs>,
) -> MockConfigFile {
    let Some(source) = input.source else {
        return mock_config(MockConfigInput {
            kind: DesignMockKind::Starter,
            source: None,
            ui_root: None,
            shell: None,
            globals: &[],
        });
    };
    if input.kind == DesignMockKind::Starter {
        return mock_config(MockConfigInput {
            kind: DesignMockKind::Starter,
            source: None,
            ui_root: None,
            shell: None,
            globals: &[],
        });
    }
    let real_fs = RealRouteFs;
    let fs_ref: &dyn RouteFs = fs_ops.unwrap_or(&real_fs);
    let source_real = confined_root(fs_ref, workspace_root, source);
    let mut folder_has_jsx = HashMap::new();
    let mut globals = Vec::new();
    if let Some(src_real) = source_real
        && let Ok(workspace_real) = fs_ref.realpath(workspace_root)
    {
        for candidate in UI_ROOT_CANDIDATES {
            let rel = if source == "." { candidate.to_owned() } else { format!("{source}/{candidate}") };
            let real = confined_root(fs_ref, workspace_root, &rel);
            let present = real.is_some_and(|r| {
                let mut seen = 0usize;
                is_path_inside(&workspace_real, &r) && has_jsx(fs_ref, &r, 2, &mut seen)
            });
            folder_has_jsx.insert(rel, present);
        }
        if input.shell == Some(DesktopShell::Electron) {
            globals = preload_globals(fs_ref, &src_real);
        }
    }
    let ui_root = guess_ui_root(source, &folder_has_jsx);
    mock_config(MockConfigInput {
        kind: DesignMockKind::ReactNonweb,
        source: Some(source),
        ui_root: ui_root.as_deref(),
        shell: if input.react_native { None } else { input.shell },
        globals: &globals,
    })
}

// ---- DESIGN.md drafting, linting & css-vars exporting (S110) ----

/// Reason a mock DESIGN.md draft kept the starter pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockDesignMdStarterReason {
    /// No color or font tokens found.
    NoTokens,
    /// Draft failed lint.
    Lint,
    /// Draft failed CSS export or produced empty CSS.
    Export,
    /// Source invalid/outside workspace or linter unavailable.
    Unavailable,
    /// Linter/exporter timed out.
    Timeout,
}

/// Output of [`draft_mock_design_md`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockDesignMd {
    /// Drafted DESIGN.md and exported `src/theme.css` passed lint and export.
    Drafted {
        /// Drafted `DESIGN.md` bytes.
        design_md: Vec<u8>,
        /// Exported `src/theme.css` bytes.
        theme_css: Vec<u8>,
        /// Workspace-relative style source paths.
        style_sources: Vec<String>,
    },
    /// Kept starter pair with reason.
    Starter {
        /// Workspace-relative style source paths found.
        style_sources: Vec<String>,
        /// Why starter was kept.
        reason: MockDesignMdStarterReason,
    },
}

/// Async reader seam for `draft_mock_design_md`, implemented by canonical
/// `crate::design_md::reader::DesignMdReader`.
pub trait DesignMdContentReader: Send + Sync {
    /// Lint `DESIGN.md` text.
    fn lint_content(
        &self,
        content: String,
        signal: Option<crate::design_md::support::CancellationToken>,
    ) -> BoxFuture<'static, Result<DesignMdContentState, String>>;
    /// Export `DESIGN.md` text into `format`.
    fn export_content(
        &self,
        content: String,
        format: DesignMdExportFormat,
        signal: Option<crate::design_md::support::CancellationToken>,
    ) -> BoxFuture<'static, Result<DesignMdContentExportState, String>>;
}

impl DesignMdContentReader for RealDesignMdReader {
    fn lint_content(
        &self,
        content: String,
        signal: Option<crate::design_md::support::CancellationToken>,
    ) -> BoxFuture<'static, Result<DesignMdContentState, String>> {
        let reader = self.clone();
        Box::pin(async move { reader.lint_content(&content, signal).await.map_err(|e| e.message) })
    }

    fn export_content(
        &self,
        content: String,
        format: DesignMdExportFormat,
        signal: Option<crate::design_md::support::CancellationToken>,
    ) -> BoxFuture<'static, Result<DesignMdContentExportState, String>> {
        let reader = self.clone();
        Box::pin(async move { reader.export_content(&content, format, signal.as_ref()).await.map_err(|e| e.message) })
    }
}

fn bridge_cancel(signal: Option<&CancellationToken>) -> Option<crate::design_md::support::CancellationToken> {
    let tok = signal?;
    let dm = crate::design_md::support::CancellationToken::new();
    if tok.is_cancelled() {
        dm.abort();
        return Some(dm);
    }
    let dm_clone = dm.clone();
    let tok_clone = tok.clone();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            tok_clone.cancelled().await;
            dm_clone.abort();
        });
    }
    Some(dm)
}

fn failure_reason(status: LintFailureStatus) -> MockDesignMdStarterReason {
    match status {
        LintFailureStatus::TimedOut => MockDesignMdStarterReason::Timeout,
        LintFailureStatus::Busy | LintFailureStatus::LinterUnavailable | LintFailureStatus::LintFailed => {
            MockDesignMdStarterReason::Unavailable
        }
    }
}

/// Draft a `DESIGN.md` + `src/theme.css` pair in memory from `source` using canonical
/// `design_md::draft::design_md_draft_result_for` and `design_md::reader::DesignMdReader`.
pub async fn draft_mock_design_md(
    workspace_root: &Path,
    source: &str,
    reader: &dyn DesignMdContentReader,
    signal: Option<&CancellationToken>,
) -> MockDesignMd {
    let dm_signal = bridge_cancel(signal);
    let draft = match design_md_draft_result_for(workspace_root, source, dm_signal.as_ref()).await {
        Ok(d) => d,
        Err(_) => {
            return MockDesignMd::Starter { style_sources: Vec::new(), reason: MockDesignMdStarterReason::Unavailable };
        }
    };
    let style_sources = draft.sources;
    if draft.colors + draft.fonts == 0 {
        return MockDesignMd::Starter { style_sources, reason: MockDesignMdStarterReason::NoTokens };
    }
    let lint = match reader.lint_content(draft.content.clone(), dm_signal.clone()).await {
        Ok(res) => res,
        Err(_) => return MockDesignMd::Starter { style_sources, reason: MockDesignMdStarterReason::Export },
    };
    match lint {
        DesignMdContentState::Ok(payload) if payload.summary.errors == 0 => {}
        DesignMdContentState::Ok(_) | DesignMdContentState::TooLarge { .. } => {
            return MockDesignMd::Starter { style_sources, reason: MockDesignMdStarterReason::Lint };
        }
        DesignMdContentState::Failed { status } => {
            return MockDesignMd::Starter { style_sources, reason: failure_reason(status) };
        }
    }
    let exported = match reader.export_content(draft.content.clone(), DesignMdExportFormat::CssVars, dm_signal).await {
        Ok(res) => res,
        Err(_) => return MockDesignMd::Starter { style_sources, reason: MockDesignMdStarterReason::Export },
    };
    match exported {
        DesignMdContentExportState::Ok { text } if !text.trim().is_empty() => {
            MockDesignMd::Drafted { design_md: draft.content.into_bytes(), theme_css: text.into_bytes(), style_sources }
        }
        DesignMdContentExportState::Failed { status } => {
            MockDesignMd::Starter { style_sources, reason: failure_reason(status) }
        }
        DesignMdContentExportState::Ok { .. }
        | DesignMdContentExportState::Oversized { .. }
        | DesignMdContentExportState::Error { .. }
        | DesignMdContentExportState::TooLarge { .. } => {
            MockDesignMd::Starter { style_sources, reason: MockDesignMdStarterReason::Export }
        }
    }
}

/// Merge template files with `aiden.mock.json` and (when drafted) `DESIGN.md` + `src/theme.css`.
pub fn mock_files(
    template: &BTreeMap<String, Vec<u8>>,
    config: &MockConfigFile,
    design_md: &MockDesignMd,
) -> BTreeMap<String, Vec<u8>> {
    let mut files = template.clone();
    let json_text = serde_json::to_string_pretty(config).unwrap_or_else(|_| "{}".to_owned());
    files.insert("aiden.mock.json".to_owned(), format!("{json_text}\n").into_bytes());
    if let MockDesignMd::Drafted { design_md: md, theme_css, .. } = design_md {
        files.insert("DESIGN.md".to_owned(), md.clone());
        files.insert("src/theme.css".to_owned(), theme_css.clone());
    }
    files
}

// ---- Confined create-only write (S107, using app_server_a::app_page_files) ----

/// Step at which [`write_mock_app`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockWriteFailureStep {
    /// Failed while creating folders or writing files.
    Write,
    /// Post-write sha256 verification detected a mismatch.
    Verify,
}

/// Whether `.aiden/canvas.json` was updated after writing the mock app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CanvasConfigSaveStatus {
    /// Entry saved.
    Saved,
    /// Save failed or unsupported version (design app remains in place).
    NotSaved,
}

/// Result of [`write_mock_app`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockWriteResult {
    /// All files written and verified.
    Ok {
        /// Sorted list of written relative paths.
        written: Vec<String>,
        /// Whether `canvas.json` was updated.
        canvas_config: CanvasConfigSaveStatus,
    },
    /// Failed partway; nothing deleted, every written/emptied file named in `kept`.
    Err {
        /// Step where writing failed.
        step: MockWriteFailureStep,
        /// Sorted list of files left on disk.
        kept: Vec<String>,
    },
}

/// Callback signature for custom `.aiden/canvas.json` saving.
pub type SaveConfigFn<'a> = &'a dyn Fn(&Path, &str, &str) -> Result<SaveCanvasConfigOutcome, String>;

/// Hooks and options for [`write_mock_app`].
pub struct WriteMockAppOptions<'a> {
    /// Cancellation / admission signal.
    pub signal: &'a CancellationToken,
    /// Optional custom filesystem seam (canonical `app_server_a::app_page_files::PageFileFs`).
    pub fs: Option<&'a dyn PageFileFs>,
    /// Hook invoked after each folder is created.
    pub after_folder: Option<&'a mut dyn FnMut(&str)>,
    /// Hook invoked after all files are written, before verification.
    pub before_verify: Option<&'a mut dyn FnMut()>,
    /// Custom `save_canvas_config_app` override.
    pub save_config: Option<SaveConfigFn<'a>>,
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push(HEX[(b >> 4) as usize] as char);
        hex.push(HEX[(b & 0x0f) as usize] as char);
    }
    hex
}

fn folders_of<'a>(files: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut folders = BTreeSet::new();
    folders.insert(String::new());
    for file in files {
        let parts: Vec<&str> = file.split('/').collect();
        for end in 1..parts.len() {
            folders.insert(parts[..end].join("/"));
        }
    }
    let mut list: Vec<String> = folders.into_iter().collect();
    list.sort_by(|a, b| {
        if a.is_empty() && b.is_empty() {
            std::cmp::Ordering::Equal
        } else if a.is_empty() {
            std::cmp::Ordering::Less
        } else if b.is_empty() {
            std::cmp::Ordering::Greater
        } else {
            a.split('/').count().cmp(&b.split('/').count()).then_with(|| a.cmp(b))
        }
    });
    list
}

/// Write `files` into a brand-new `folder` under `workspace_root`, writing `package.json` last,
/// using canonical `app_server_a::app_page_files::{confined_target, write_confined_file, read_regular_file_bytes}`
/// and never deleting on failure.
pub async fn write_mock_app(
    workspace_root: &Path,
    folder: &str,
    files: &BTreeMap<String, Vec<u8>>,
    mut options: WriteMockAppOptions<'_>,
) -> Result<MockWriteResult, String> {
    if !is_mock_folder(folder) {
        return Err("That isn't a design app folder.".to_owned());
    }
    let Ok(workspace_real) = fs::canonicalize(workspace_root) else {
        return Ok(MockWriteResult::Err { step: MockWriteFailureStep::Write, kept: Vec::new() });
    };
    let real_fs = RealPageFileFs;
    let fs_ref: &dyn PageFileFs = options.fs.unwrap_or(&real_fs);
    let mut written: Vec<(String, PathBuf, String)> = Vec::new();

    let rollback =
        |written: &[(String, PathBuf, String)], step: MockWriteFailureStep, emptied: Option<&str>| -> MockWriteResult {
            let mut kept: Vec<String> = written.iter().map(|(rel, _, _)| rel.clone()).collect();
            if let Some(e) = emptied {
                kept.push(e.to_owned());
            }
            kept.sort();
            MockWriteResult::Err { step, kept }
        };

    for sub in folders_of(files.keys()) {
        if options.signal.is_cancelled() {
            return Ok(rollback(&written, MockWriteFailureStep::Write, None));
        }
        let rel = if sub.is_empty() { folder.to_owned() } else { format!("{folder}/{sub}") };
        // `confined_target` with `create = true` verifies every ancestor is a real non-symlink
        // directory, creates the single leaf folder through `PageFileFs::mkdir` (held-folder fd
        // on Linux), verifies `realpath` stayed inside `workspace_real`, and sets
        // `created_folder = Some(...)` only when the folder did not already exist.
        match confined_target(&workspace_real, &format!("{rel}/_"), true, fs_ref) {
            ConfinedTarget::Ok { created_folder: Some(_), .. } => {}
            _ => return Ok(rollback(&written, MockWriteFailureStep::Write, None)),
        }
        if let Some(hook) = options.after_folder.as_deref_mut() {
            hook(&rel);
        }
    }

    // Write `package.json` last so a partial write never carries the design-app marker.
    let mut ordered: Vec<(&String, &Vec<u8>)> = files.iter().collect();
    ordered.sort_by_key(|(rel, _)| usize::from(rel.as_str() == "package.json"));

    for (rel, bytes) in ordered {
        if options.signal.is_cancelled() {
            return Ok(rollback(&written, MockWriteFailureStep::Write, None));
        }
        let full_rel = format!("{folder}/{rel}");
        match write_confined_file(&workspace_real, &full_rel, bytes, FILE_MODE, false, fs_ref) {
            WriteConfinedResult::Ok { absolute, .. } => {
                written.push((rel.clone(), absolute, sha256_bytes(bytes)));
            }
            WriteConfinedResult::Err { empty, .. } => {
                let emptied = empty.as_deref().map(|_| rel.as_str());
                return Ok(rollback(&written, MockWriteFailureStep::Write, emptied));
            }
        }
    }

    if let Some(hook) = options.before_verify.as_deref_mut() {
        hook();
    }
    if options.signal.is_cancelled() {
        return Ok(rollback(&written, MockWriteFailureStep::Write, None));
    }

    for (_, absolute, expected_sha) in &written {
        match read_regular_file_bytes(absolute, TEMPLATE_LIMITS.file_bytes, false) {
            ReadBytesResult::Ok { bytes, .. } if sha256_bytes(&bytes) == *expected_sha => {}
            _ => return Ok(rollback(&written, MockWriteFailureStep::Verify, None)),
        }
    }

    let canvas_config = match options.save_config {
        Some(saver) => match saver(&workspace_real, folder, "dev") {
            Ok(SaveCanvasConfigOutcome::Saved) => CanvasConfigSaveStatus::Saved,
            _ => CanvasConfigSaveStatus::NotSaved,
        },
        None => {
            let choice = SaveCanvasConfigChoice { root: folder.to_owned(), script: "dev".to_owned() };
            match save_canvas_config_app(&workspace_real, &choice, None).await {
                Ok(SaveCanvasConfigOutcome::Saved) => CanvasConfigSaveStatus::Saved,
                _ => CanvasConfigSaveStatus::NotSaved,
            }
        }
    };

    let mut names: Vec<String> = written.into_iter().map(|(rel, _, _)| rel).collect();
    names.sort();
    Ok(MockWriteResult::Ok { written: names, canvas_config })
}

// ---- E2E only (unpackaged builds) ----

/// Read `AIDEN_E2E_DESIGN_APP_NODE_MODULES` only in unpackaged builds and only when absolute.
pub fn e2e_design_app_node_modules(is_packaged: bool, env: &HashMap<String, String>) -> Option<String> {
    if is_packaged {
        return None;
    }
    let val = env.get("AIDEN_E2E_DESIGN_APP_NODE_MODULES")?;
    if !val.is_empty() && Path::new(val).is_absolute() { Some(val.clone()) } else { None }
}

/// Symlink `target` as `<workspace>/<folder>/node_modules` (create-only, confined).
pub fn link_design_app_node_modules(workspace_root: &Path, folder: &str, target: &Path) -> Result<(), String> {
    if !is_mock_folder(folder) {
        return Err("That isn't a design app folder.".to_owned());
    }
    let root = fs::canonicalize(workspace_root).map_err(|e| e.to_string())?;
    let dir = root.join(folder);
    let info = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
    let real_dir = fs::canonicalize(&dir).map_err(|e| e.to_string())?;
    if !info.is_dir() || info.file_type().is_symlink() || real_dir != dir {
        return Err("The design app folder moved.".to_owned());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, dir.join("node_modules")).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        Err("Symlinking node_modules is only supported on Unix.".to_owned())
    }
}

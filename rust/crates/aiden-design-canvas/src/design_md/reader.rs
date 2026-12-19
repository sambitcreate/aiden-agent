//! Reads, lints, exports, and caches an app's `DESIGN.md` (R3, S44)
//! (`main/services/design-canvas/design-md/reader.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_analytics::sanitize::count_bucket;
use aiden_core::{Clock, SystemClock};
pub use aiden_design_core::design_md_status::DESIGN_MD_MAX_BYTES;
use aiden_fs::open_no_follow;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::design_md::component_refs::{
    DesignMdComponentRef, ParsedDesignMdComponentRef, extract_design_md_component_refs,
    resolve_design_md_component_ref_status,
};
use crate::design_md::credential_paths::is_credential_target;
use crate::design_md::lint_client::{
    DesignMdWorkerRequest, DesignMdWorkerResponse, LintFailureCause, LintFailureStatus, LintOutcome,
    RunDesignMdWorkerOptions, run_design_md_worker,
};
use crate::design_md::linter::{
    DESIGN_MD_COMPONENT_LIMIT_CHARS, DESIGN_MD_COMPONENT_LIMIT_COMPONENTS, DESIGN_MD_COMPONENT_LIMIT_PROPERTIES,
    DesignMdComponent, DesignMdComponentProperty, DesignMdExportFormat, DesignMdFinding, DesignMdLintResult,
    DesignMdOmitted, DesignMdSeverity, DesignMdSummary, DesignMdSymbolValue, DesignMdTypographyParts,
};
use crate::design_md::locate::{DesignMdInvalidReason, DesignMdSource, LocatedDesignMd};
use crate::design_md::prose::{DesignMdProse, prose_sections};
use crate::design_md::sections::canonical_section;
use crate::design_md::support::{AbortError, CancellationToken, cut_chars, is_path_inside, sha256_hex, strip_bom};

/// Maximum export text kept by the reader or shown by the tool (64 KiB).
pub const DESIGN_MD_EXPORT_MAX_BYTES: usize = 64 * 1024;
/// A timed-out file/export is retried after 5 minutes.
pub const DESIGN_MD_TIMED_OUT_RETRY_MS: i64 = 5 * 60_000;

const MAX_TOKENS: usize = 300;
const MAX_VALUE_CHARS: usize = 200;
const MAX_MESSAGE_CHARS: usize = 300;
const MAX_NAME_CHARS: usize = 200;
const MAX_OMITTED: usize = 40;
const DEFAULT_MAX_ENTRIES: usize = 16;
const MAX_PARSED_REFS_ENTRIES: usize = 32;

/// One flattened token from `DESIGN.md` (`DesignMdToken`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignMdToken {
    /// Dot-separated token path (`colors.primary`, `typography.body`).
    pub path: String,
    /// Token kind (`color`, `dimension`, `typography`, `value`).
    pub kind: String,
    /// Formatted display value (capped to 200 chars).
    pub value: String,
    /// Structured typography parts (only on typography tokens).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<DesignMdTypographyParts>,
}

/// Core linted payload shared by file reads and `lintContent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdOkPayload {
    /// SHA-256 hex digest of BOM-stripped content.
    pub hash: String,
    /// Diagnostic counts (including Aiden's own warnings).
    pub summary: DesignMdSummary,
    /// Findings (capped message/rule/path).
    pub findings: Vec<DesignMdFinding>,
    /// Section headings (capped).
    pub sections: Vec<String>,
    /// Omitted sections (capped at 40).
    pub omitted: Vec<DesignMdOmitted>,
    /// Flattened, sorted tokens (capped at 300).
    pub tokens: Vec<DesignMdToken>,
    /// True when tokens exceeded 300.
    pub truncated: bool,
    /// Capped components list (40 x 20 x 200).
    pub components: Vec<DesignMdComponent>,
    /// Bounded Overview and Do's and Don'ts guidance prose.
    pub prose: DesignMdProse,
    /// Opt-in live confined component card links (`@*.canvas.tsx`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_refs: Option<Vec<DesignMdComponentRef>>,
}

/// Ok state for a located `DESIGN.md` file (`DesignMdOkState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignMdOkState {
    /// Workspace-relative POSIX path.
    pub path: String,
    /// How it was located.
    pub source: DesignMdSource,
    /// SHA-256 hex digest.
    pub hash: String,
    /// Diagnostic counts.
    pub summary: DesignMdSummary,
    /// Findings.
    pub findings: Vec<DesignMdFinding>,
    /// Section headings.
    pub sections: Vec<String>,
    /// Omitted sections.
    pub omitted: Vec<DesignMdOmitted>,
    /// Flattened, sorted tokens.
    pub tokens: Vec<DesignMdToken>,
    /// True when tokens were truncated at 300.
    pub truncated: bool,
    /// Capped components.
    pub components: Vec<DesignMdComponent>,
    /// Bounded guidance prose.
    pub prose: DesignMdProse,
    /// Opt-in live component refs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_refs: Option<Vec<DesignMdComponentRef>>,
}

/// Full state of an app's `DESIGN.md` (`DesignMdState`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "Ok is the primary variant returned on valid DESIGN.md reads")]
pub enum DesignMdState {
    /// Successfully read and linted.
    Ok(DesignMdOkState),
    /// No `DESIGN.md` exists.
    Missing {
        /// Folders/override searched.
        searched: Vec<String>,
    },
    /// Lookup path or symlink is invalid.
    Invalid {
        /// Refusal reason.
        reason: DesignMdInvalidReason,
    },
    /// File exceeds 64 KiB.
    TooLarge {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// Actual size in bytes.
        size: u64,
    },
    /// File vanished, isn't regular, is credential-protected, or changed mid-read.
    Unreadable {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
    },
    /// Worker returned a failure status (`timed-out`, `lint-failed`, `linter-unavailable`, `busy`).
    Failed {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// Failure status.
        status: LintFailureStatus,
        /// Opt-in component refs (still resolved even on `lint-failed` / `timed-out`, m9).
        component_refs: Option<Vec<DesignMdComponentRef>>,
    },
}

impl DesignMdState {
    /// Wire status string (`"ok"`, `"missing"`, `"invalid"`, `"too-large"`, `"unreadable"`, etc.).
    pub fn status_str(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Missing { .. } => "missing",
            Self::Invalid { .. } => "invalid",
            Self::TooLarge { .. } => "too-large",
            Self::Unreadable { .. } => "unreadable",
            Self::Failed { status, .. } => status.as_str(),
        }
    }
}

/// Result of `lintContent` (no file path, no cache, no analytics).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "Ok is the primary variant returned on valid DESIGN.md content")]
pub enum DesignMdContentState {
    /// Linted cleanly.
    Ok(DesignMdOkPayload),
    /// Text exceeds 64 KiB.
    TooLarge {
        /// UTF-8 byte length.
        size: usize,
    },
    /// Worker failure status.
    Failed {
        /// Failure status.
        status: LintFailureStatus,
    },
}

/// Result of `exportContent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignMdContentExportState {
    /// Emitted text within 64 KiB.
    Ok {
        /// Emitted text.
        text: String,
    },
    /// Emitted text exceeded 64 KiB; text is discarded.
    Oversized {
        /// Byte size of the oversized export.
        bytes: usize,
    },
    /// Emitter returned structured errors.
    Error {
        /// Capped error strings.
        errors: Vec<String>,
    },
    /// Input text exceeded 64 KiB before invoking worker.
    TooLarge {
        /// Input UTF-8 byte length.
        size: usize,
    },
    /// Worker failure status.
    Failed {
        /// Failure status.
        status: LintFailureStatus,
    },
}

/// Result of `export` on a located file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignMdExportState {
    /// Emitted text within 64 KiB.
    Ok {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// Emitted text.
        text: String,
    },
    /// Emitted text exceeded 64 KiB.
    Oversized {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// Byte size.
        bytes: usize,
    },
    /// Emitter returned errors.
    Error {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// Capped error strings.
        errors: Vec<String>,
    },
    /// No `DESIGN.md` exists.
    Missing {
        /// Searched folders.
        searched: Vec<String>,
    },
    /// Invalid lookup path.
    Invalid {
        /// Refusal reason.
        reason: DesignMdInvalidReason,
    },
    /// Input file exceeded 64 KiB.
    TooLarge {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// File size.
        size: u64,
    },
    /// File unreadable or credential-protected.
    Unreadable {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
    },
    /// Worker failure.
    Failed {
        /// Workspace-relative path.
        path: String,
        /// Lookup source.
        source: DesignMdSource,
        /// Failure status.
        status: LintFailureStatus,
    },
}

/// Analytics properties for `design_md_linted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignMdLintedEvent {
    /// Bucketed error count (`count_bucket`).
    pub errors_bucket: &'static str,
    /// Bucketed warning count (`count_bucket`).
    pub warnings_bucket: &'static str,
}

/// Worker execution hook injected into [`DesignMdReader`].
pub type ReaderRunFn = Arc<
    dyn Fn(
            DesignMdWorkerRequest,
            RunDesignMdWorkerOptions,
        ) -> Pin<Box<dyn Future<Output = Result<LintOutcome<DesignMdWorkerResponse>, AbortError>> + Send>>
        + Send
        + Sync,
>;

/// Test hook executed after path checks and just before opening the file.
pub type BeforeReadHook = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Analytics reporter callback for `design_md_linted`.
pub type ReaderReportFn = Arc<dyn Fn(&str, DesignMdLintedEvent) + Send + Sync>;
/// Fixed-word logger callback for [`DesignMdReader`].
pub type ReaderLogFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Options for [`DesignMdReader::new`].
#[derive(Default)]
pub struct DesignMdReaderDeps {
    /// Worker runner (defaults to [`run_design_md_worker`]).
    pub run: Option<ReaderRunFn>,
    /// Analytics reporter for `design_md_linted`.
    pub report: Option<ReaderReportFn>,
    /// Fixed-word logger (never receives file content or thrown messages).
    pub log: Option<ReaderLogFn>,
    /// Maximum cached file/export entries (defaults to 16).
    pub max_entries: Option<usize>,
    /// Optional test hook running right before opening the file.
    pub before_read: Option<BeforeReadHook>,
    /// Clock for 5-minute timed-out retry windows.
    pub clock: Option<Arc<dyn Clock>>,
}

/// Options for [`DesignMdReader::read`].
#[derive(Clone)]
pub struct DesignMdReadOptions {
    /// Whether to emit `design_md_linted` once per new content (defaults to `true`).
    pub report: bool,
    /// Optional cancellation signal.
    pub signal: Option<CancellationToken>,
    /// Opt-in live component refs resolution for the given `app_root`.
    pub component_refs_app_root: Option<String>,
}

impl Default for DesignMdReadOptions {
    fn default() -> Self {
        Self::default_reporting()
    }
}

impl DesignMdReadOptions {
    /// Default read options (`report: true`).
    pub fn default_reporting() -> Self {
        Self { report: true, signal: None, component_refs_app_root: None }
    }
}

fn is_unresolved_ref_pattern(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) else {
        return false;
    };
    !inner.is_empty() && !inner.contains('}')
}

/// Aiden's own findings added to `@google/design.md` 0.4.0's result (`withAidenFindings`). Pure.
pub fn with_aiden_findings(mut result: DesignMdLintResult) -> DesignMdLintResult {
    let mut added = Vec::new();
    let mut counts: IndexMap<String, usize> = IndexMap::new();
    for section in &result.sections {
        let name = canonical_section(section.trim()).to_owned();
        *counts.entry(name).or_insert(0) += 1;
    }
    for (name, count) in counts {
        if count > 1 {
            added.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                rule: Some("aiden/duplicate-section".to_owned()),
                path: Some("sections".to_owned()),
                message: format!("Section \"{name}\" appears {count} times."),
            });
        }
    }
    for (key, value) in &result.symbols {
        if let DesignMdSymbolValue::Unresolved { unresolved } = value
            && is_unresolved_ref_pattern(unresolved)
        {
            added.push(DesignMdFinding {
                severity: DesignMdSeverity::Warning,
                rule: Some("aiden/unresolved-ref".to_owned()),
                path: Some(key.clone()),
                message: format!("{key} refers to {unresolved}, which doesn't resolve, so the token is left out."),
            });
        }
    }
    result.summary.warnings += added.len();
    result.findings.extend(added);
    result
}

fn cut_parts(parts: &DesignMdTypographyParts) -> DesignMdTypographyParts {
    DesignMdTypographyParts {
        font_family: parts.font_family.as_deref().filter(|s| !s.is_empty()).map(|s| cut_chars(s, MAX_VALUE_CHARS)),
        font_size: parts.font_size.as_deref().filter(|s| !s.is_empty()).map(|s| cut_chars(s, MAX_VALUE_CHARS)),
        font_weight: parts.font_weight.as_deref().filter(|s| !s.is_empty()).map(|s| cut_chars(s, MAX_VALUE_CHARS)),
        line_height: parts.line_height.as_deref().filter(|s| !s.is_empty()).map(|s| cut_chars(s, MAX_VALUE_CHARS)),
        letter_spacing: parts
            .letter_spacing
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| cut_chars(s, MAX_VALUE_CHARS)),
    }
}

fn cut_components(components: &[DesignMdComponent]) -> Vec<DesignMdComponent> {
    components
        .iter()
        .take(DESIGN_MD_COMPONENT_LIMIT_COMPONENTS)
        .map(|comp| DesignMdComponent {
            name: cut_chars(&comp.name, DESIGN_MD_COMPONENT_LIMIT_CHARS),
            properties: comp
                .properties
                .iter()
                .take(DESIGN_MD_COMPONENT_LIMIT_PROPERTIES)
                .map(|prop| DesignMdComponentProperty {
                    name: cut_chars(&prop.name, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                    kind: cut_chars(&prop.kind, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                    value: cut_chars(&prop.value, DESIGN_MD_COMPONENT_LIMIT_CHARS),
                })
                .collect(),
        })
        .collect()
}

fn build_ok_payload(result: DesignMdLintResult, hash: String, content: &str) -> DesignMdOkPayload {
    let raw_components = result.components.clone();
    let with_aiden = with_aiden_findings(result);
    let mut tokens: Vec<DesignMdToken> = with_aiden
        .symbols
        .iter()
        .filter_map(|(key, val)| match val {
            DesignMdSymbolValue::Unresolved { .. } => None,
            DesignMdSymbolValue::Resolved { kind, text, parts } => Some(DesignMdToken {
                path: cut_chars(key, MAX_VALUE_CHARS),
                kind: kind.clone(),
                value: cut_chars(text, MAX_VALUE_CHARS),
                parts: if kind == "typography" { parts.as_ref().map(cut_parts) } else { None },
            }),
        })
        .collect();
    tokens.sort_by(|a, b| a.path.cmp(&b.path));
    let truncated = tokens.len() > MAX_TOKENS;
    tokens.truncate(MAX_TOKENS);

    DesignMdOkPayload {
        hash,
        summary: with_aiden.summary,
        findings: with_aiden
            .findings
            .into_iter()
            .map(|f| DesignMdFinding {
                severity: f.severity,
                message: cut_chars(&f.message, MAX_MESSAGE_CHARS),
                rule: f.rule.map(|r| cut_chars(&r, MAX_NAME_CHARS)),
                path: f.path.map(|p| cut_chars(&p, MAX_NAME_CHARS)),
            })
            .collect(),
        sections: with_aiden.sections.into_iter().map(|s| cut_chars(&s, MAX_NAME_CHARS)).collect(),
        omitted: with_aiden
            .omitted
            .into_iter()
            .take(MAX_OMITTED)
            .map(|o| DesignMdOmitted {
                section: cut_chars(&o.section, MAX_NAME_CHARS),
                reason: o.reason.map(|r| cut_chars(&r, MAX_NAME_CHARS)),
            })
            .collect(),
        tokens,
        truncated,
        components: cut_components(&raw_components),
        prose: prose_sections(content),
        component_refs: None,
    }
}

/// Bounded `O_NOFOLLOW | O_NONBLOCK` read with post-read realpath + dev/ino verification.
fn read_pinned(joined_path: &Path, real_path: &Path) -> Option<String> {
    let mut file = open_no_follow(real_path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.by_ref().take((DESIGN_MD_MAX_BYTES as u64).saturating_add(1)).read_to_end(&mut buf).ok()?;
    if buf.len() > DESIGN_MD_MAX_BYTES {
        return None;
    }
    if std::fs::canonicalize(joined_path).ok().as_deref() != Some(real_path)
        || std::fs::canonicalize(real_path).ok().as_deref() != Some(real_path)
    {
        return None;
    }
    let current = std::fs::metadata(real_path).ok()?;
    if current.dev() != opened.dev() || current.ino() != opened.ino() {
        return None;
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone)]
enum CachedLintBody {
    Ok(Box<DesignMdOkPayload>),
    Failed(LintFailureStatus),
}

#[derive(Debug, Clone)]
struct CacheEntry {
    hash: String,
    body: CachedLintBody,
    reported: bool,
    retry_at: Option<i64>,
}

#[derive(Debug, Clone)]
struct ExportCacheEntry {
    outcome: DesignMdContentExportState,
    retry_at: Option<i64>,
}

struct LoadedFile {
    real_path: PathBuf,
    content: String,
    hash: String,
    path: String,
    source: DesignMdSource,
}

enum LoadFailure {
    Missing { searched: Vec<String> },
    Invalid { reason: DesignMdInvalidReason },
    TooLarge { path: String, source: DesignMdSource, size: u64 },
    Unreadable { path: String, source: DesignMdSource },
}

impl LoadFailure {
    fn into_read_state(self) -> DesignMdState {
        match self {
            Self::Missing { searched } => DesignMdState::Missing { searched },
            Self::Invalid { reason } => DesignMdState::Invalid { reason },
            Self::TooLarge { path, source, size } => DesignMdState::TooLarge { path, source, size },
            Self::Unreadable { path, source } => DesignMdState::Unreadable { path, source },
        }
    }

    fn into_export_state(self) -> DesignMdExportState {
        match self {
            Self::Missing { searched } => DesignMdExportState::Missing { searched },
            Self::Invalid { reason } => DesignMdExportState::Invalid { reason },
            Self::TooLarge { path, source, size } => DesignMdExportState::TooLarge { path, source, size },
            Self::Unreadable { path, source } => DesignMdExportState::Unreadable { path, source },
        }
    }
}

/// Reads, lints, exports, and caches `DESIGN.md` documents with pinned I/O and coalescing.
#[derive(Clone)]
pub struct DesignMdReader {
    inner: Arc<ReaderInner>,
}

struct ReaderInner {
    run: ReaderRunFn,
    report: Option<ReaderReportFn>,
    log: Option<ReaderLogFn>,
    max_entries: usize,
    before_read: Option<BeforeReadHook>,
    clock: Arc<dyn Clock>,
    unavailable: AtomicBool,
    cache: Mutex<IndexMap<PathBuf, CacheEntry>>,
    parsed_refs_cache: Mutex<IndexMap<String, Vec<ParsedDesignMdComponentRef>>>,
    exports: Mutex<IndexMap<String, ExportCacheEntry>>,
    in_flight_reads: Mutex<HashMap<String, broadcast::Sender<CacheEntry>>>,
    in_flight_exports: Mutex<HashMap<String, broadcast::Sender<DesignMdContentExportState>>>,
}

impl Default for DesignMdReader {
    fn default() -> Self {
        Self::new(DesignMdReaderDeps::default())
    }
}

impl DesignMdReader {
    /// Construct a new [`DesignMdReader`].
    pub fn new(deps: DesignMdReaderDeps) -> Self {
        let run = deps.run.unwrap_or_else(|| Arc::new(|req, opts| Box::pin(run_design_md_worker(req, opts))));
        let clock = deps.clock.unwrap_or_else(|| Arc::new(SystemClock::new()));
        Self {
            inner: Arc::new(ReaderInner {
                run,
                report: deps.report,
                log: deps.log,
                max_entries: deps.max_entries.unwrap_or(DEFAULT_MAX_ENTRIES),
                before_read: deps.before_read,
                clock,
                unavailable: AtomicBool::new(false),
                cache: Mutex::new(IndexMap::new()),
                parsed_refs_cache: Mutex::new(IndexMap::new()),
                exports: Mutex::new(IndexMap::new()),
                in_flight_reads: Mutex::new(HashMap::new()),
                in_flight_exports: Mutex::new(HashMap::new()),
            }),
        }
    }

    async fn load(&self, workspace_root: &Path, located: &LocatedDesignMd) -> Result<LoadedFile, LoadFailure> {
        let (path_str, source) = match located {
            LocatedDesignMd::Missing { searched, .. } => {
                return Err(LoadFailure::Missing { searched: searched.clone() });
            }
            LocatedDesignMd::Invalid { reason } => return Err(LoadFailure::Invalid { reason: *reason }),
            LocatedDesignMd::Found { path, source, .. } => (path.clone(), *source),
        };
        let ws = workspace_root.to_path_buf();
        let path_for_stat = path_str.clone();
        let (joined, real_path) = tokio::task::spawn_blocking(move || {
            let Ok(real_root) = std::fs::canonicalize(&ws) else {
                return Err(LoadFailure::Unreadable { path: path_for_stat, source });
            };
            let mut joined = real_root.clone();
            for seg in path_for_stat.split('/') {
                joined.push(seg);
            }
            let Ok(real_path) = std::fs::canonicalize(&joined) else {
                return Err(LoadFailure::Unreadable { path: path_for_stat, source });
            };
            if !is_path_inside(&real_root, &real_path) {
                return Err(LoadFailure::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace });
            }
            if is_credential_target(&real_root, &real_path) || is_credential_target(&real_root, &joined) {
                return Err(LoadFailure::Unreadable { path: path_for_stat, source });
            }
            match std::fs::symlink_metadata(&real_path) {
                Ok(info) => {
                    if !info.is_file() {
                        return Err(LoadFailure::Unreadable { path: path_for_stat, source });
                    }
                    if info.len() > DESIGN_MD_MAX_BYTES as u64 {
                        return Err(LoadFailure::TooLarge { path: path_for_stat, source, size: info.len() });
                    }
                }
                Err(_) => return Err(LoadFailure::Unreadable { path: path_for_stat, source }),
            }
            Ok((joined, real_path))
        })
        .await
        .map_err(|_| LoadFailure::Unreadable { path: path_str.clone(), source })??;

        if let Some(ref hook) = self.inner.before_read {
            hook().await;
        }
        let joined_for_read = joined.clone();
        let real_for_read = real_path.clone();
        let Some(text) =
            tokio::task::spawn_blocking(move || read_pinned(&joined_for_read, &real_for_read)).await.ok().flatten()
        else {
            return Err(LoadFailure::Unreadable { path: path_str, source });
        };
        let content = strip_bom(&text).to_owned();
        let hash = sha256_hex(&content);
        Ok(LoadedFile { real_path, content, hash, path: path_str, source })
    }

    fn get_parsed_refs(
        &self,
        real_path: &Path,
        hash: &str,
        app_root: &str,
        design_md_path: &str,
        content: &str,
    ) -> Vec<ParsedDesignMdComponentRef> {
        let key = format!("{}\0{hash}\0{app_root}\0{design_md_path}", real_path.display());
        if let Ok(mut map) = self.inner.parsed_refs_cache.lock()
            && let Some(cached) = map.shift_remove(&key)
        {
            map.insert(key, cached.clone());
            return cached;
        }
        let parsed = extract_design_md_component_refs(content, design_md_path, app_root);
        if let Ok(mut map) = self.inner.parsed_refs_cache.lock() {
            map.insert(key, parsed.clone());
            while map.len() > MAX_PARSED_REFS_ENTRIES {
                map.shift_remove_index(0);
            }
        }
        parsed
    }

    /// Read pinned `DESIGN.md` bytes and resolve component refs without starting a lint worker.
    pub async fn read_component_refs(
        &self,
        workspace_root: &Path,
        located: &LocatedDesignMd,
        app_root: &str,
    ) -> Vec<DesignMdComponentRef> {
        let Ok(loaded) = self.load(workspace_root, located).await else {
            return Vec::new();
        };
        let parsed = self.get_parsed_refs(&loaded.real_path, &loaded.hash, app_root, &loaded.path, &loaded.content);
        resolve_design_md_component_ref_status(workspace_root, app_root, &parsed).await
    }

    /// R3: Read, lint, and cache the state of `located`.
    pub async fn read(
        &self,
        workspace_root: &Path,
        located: &LocatedDesignMd,
        options: DesignMdReadOptions,
    ) -> Result<DesignMdState, AbortError> {
        let loaded = match self.load(workspace_root, located).await {
            Ok(l) => l,
            Err(fail) => return Ok(fail.into_read_state()),
        };

        let cached_entry = {
            let now = self.inner.clock.now_ms();
            self.inner.cache.lock().ok().and_then(|map| {
                let entry = map.get(&loaded.real_path)?;
                if entry.hash != loaded.hash {
                    return None;
                }
                if entry.retry_at.is_some_and(|at| now >= at) {
                    return None;
                }
                Some(entry.clone())
            })
        };

        let entry = if let Some(hit) = cached_entry {
            self.inner.remember(&loaded.real_path, hit.clone());
            hit
        } else {
            let key = format!("read\0{}\0{}", loaded.real_path.display(), loaded.hash);
            self.read_coalesced(&key, &loaded, options.signal.as_ref()).await?
        };

        // Mark reported atomically in the cache so concurrent callers emit at most one event.
        if options.report
            && let CachedLintBody::Ok(ref payload) = entry.body
        {
            let should_report = self
                .inner
                .cache
                .lock()
                .ok()
                .and_then(|mut map| {
                    let cached = map.get_mut(&loaded.real_path)?;
                    if cached.hash == loaded.hash && !cached.reported {
                        cached.reported = true;
                        Some(true)
                    } else {
                        Some(false)
                    }
                })
                .unwrap_or(false);
            if should_report && let Some(ref report) = self.inner.report {
                #[allow(clippy::cast_precision_loss)]
                let ev = DesignMdLintedEvent {
                    errors_bucket: count_bucket(payload.summary.errors as f64),
                    warnings_bucket: count_bucket(payload.summary.warnings as f64),
                };
                report("design_md_linted", ev);
            }
        }

        let refs = if let Some(ref app_root) = options.component_refs_app_root {
            let parsed = self.get_parsed_refs(&loaded.real_path, &loaded.hash, app_root, &loaded.path, &loaded.content);
            Some(resolve_design_md_component_ref_status(workspace_root, app_root, &parsed).await)
        } else {
            None
        };

        Ok(match entry.body {
            CachedLintBody::Ok(payload) => DesignMdState::Ok(DesignMdOkState {
                path: loaded.path,
                source: loaded.source,
                hash: payload.hash,
                summary: payload.summary,
                findings: payload.findings,
                sections: payload.sections,
                omitted: payload.omitted,
                tokens: payload.tokens,
                truncated: payload.truncated,
                components: payload.components,
                prose: payload.prose,
                component_refs: refs,
            }),
            CachedLintBody::Failed(status) => {
                DesignMdState::Failed { path: loaded.path, source: loaded.source, status, component_refs: refs }
            }
        })
    }

    async fn read_coalesced(
        &self,
        key: &str,
        loaded: &LoadedFile,
        signal: Option<&CancellationToken>,
    ) -> Result<CacheEntry, AbortError> {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("The DESIGN.md check was cancelled."));
        }
        let (mut rx, is_leader) = {
            let Ok(mut map) = self.inner.in_flight_reads.lock() else {
                return Err(AbortError::new("The DESIGN.md check was cancelled."));
            };
            if let Some(tx) = map.get(key) {
                (tx.subscribe(), false)
            } else {
                let (tx, rx) = broadcast::channel(1);
                map.insert(key.to_owned(), tx);
                (rx, true)
            }
        };

        if is_leader {
            let inner = Arc::clone(&self.inner);
            let key_owned = key.to_owned();
            let content = loaded.content.clone();
            let hash = loaded.hash.clone();
            let real_path = loaded.real_path.clone();
            let fallback = CacheEntry {
                hash: hash.clone(),
                body: CachedLintBody::Failed(LintFailureStatus::LintFailed),
                reported: false,
                retry_at: None,
            };
            tokio::spawn(async move {
                let guard = InFlightReadGuard { inner: Arc::clone(&inner), key: key_owned, fallback: Some(fallback) };
                let body = match inner.lint_raw(&content, hash.clone(), None).await {
                    Ok(b) => b,
                    Err(_) => CachedLintBody::Failed(LintFailureStatus::LintFailed),
                };
                let retry_at = match body {
                    CachedLintBody::Failed(LintFailureStatus::TimedOut) => {
                        Some(inner.clock.now_ms() + DESIGN_MD_TIMED_OUT_RETRY_MS)
                    }
                    _ => None,
                };
                let should_cache = matches!(
                    body,
                    CachedLintBody::Ok(_)
                        | CachedLintBody::Failed(LintFailureStatus::TimedOut | LintFailureStatus::LintFailed)
                );
                let fresh = CacheEntry { hash, body, reported: false, retry_at };
                if should_cache {
                    inner.remember(&real_path, fresh.clone());
                }
                guard.finish(fresh);
            });
        }

        wait_broadcast(&mut rx, signal).await
    }

    /// Lint text directly (no path, no cache, no analytics event).
    pub async fn lint_content(
        &self,
        content: &str,
        signal: Option<CancellationToken>,
    ) -> Result<DesignMdContentState, AbortError> {
        let text = strip_bom(content);
        let size = text.len();
        if size > DESIGN_MD_MAX_BYTES {
            return Ok(DesignMdContentState::TooLarge { size });
        }
        let body = self.inner.lint_raw(text, sha256_hex(text), signal).await?;
        Ok(match body {
            CachedLintBody::Ok(payload) => DesignMdContentState::Ok(*payload),
            CachedLintBody::Failed(status) => DesignMdContentState::Failed { status },
        })
    }

    /// Export a located `DESIGN.md` file in `format`, cached by content hash and format.
    pub async fn export(
        &self,
        workspace_root: &Path,
        located: &LocatedDesignMd,
        format: DesignMdExportFormat,
        signal: Option<&CancellationToken>,
    ) -> Result<DesignMdExportState, AbortError> {
        let loaded = match self.load(workspace_root, located).await {
            Ok(l) => l,
            Err(fail) => return Ok(fail.into_export_state()),
        };
        let state = self.export_cached(&loaded.content, &loaded.hash, format, signal).await?;
        Ok(match state {
            DesignMdContentExportState::Ok { text } => {
                DesignMdExportState::Ok { path: loaded.path, source: loaded.source, text }
            }
            DesignMdContentExportState::Oversized { bytes } => {
                DesignMdExportState::Oversized { path: loaded.path, source: loaded.source, bytes }
            }
            DesignMdContentExportState::Error { errors } => {
                DesignMdExportState::Error { path: loaded.path, source: loaded.source, errors }
            }
            DesignMdContentExportState::TooLarge { size } => {
                DesignMdExportState::TooLarge { path: loaded.path, source: loaded.source, size: size as u64 }
            }
            DesignMdContentExportState::Failed { status } => {
                DesignMdExportState::Failed { path: loaded.path, source: loaded.source, status }
            }
        })
    }

    /// Export raw `DESIGN.md` text (same cap, worker, limits, and hash-keyed cache as `export`).
    pub async fn export_content(
        &self,
        content: &str,
        format: DesignMdExportFormat,
        signal: Option<&CancellationToken>,
    ) -> Result<DesignMdContentExportState, AbortError> {
        let text = strip_bom(content);
        let size = text.len();
        if size > DESIGN_MD_MAX_BYTES {
            return Ok(DesignMdContentExportState::TooLarge { size });
        }
        self.export_cached(text, &sha256_hex(text), format, signal).await
    }

    async fn export_cached(
        &self,
        content: &str,
        hash: &str,
        format: DesignMdExportFormat,
        signal: Option<&CancellationToken>,
    ) -> Result<DesignMdContentExportState, AbortError> {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("The DESIGN.md check was cancelled."));
        }
        let key = format!("{hash}:{}", format.as_str());
        let cached = {
            let now = self.inner.clock.now_ms();
            self.inner.exports.lock().ok().and_then(|map| {
                let entry = map.get(&key)?;
                if entry.retry_at.is_some_and(|at| now >= at) {
                    return None;
                }
                Some(entry.outcome.clone())
            })
        };
        if let Some(hit) = cached {
            return Ok(hit);
        }

        let (mut rx, is_leader) = {
            let Ok(mut map) = self.inner.in_flight_exports.lock() else {
                return Err(AbortError::new("The DESIGN.md check was cancelled."));
            };
            if let Some(tx) = map.get(&key) {
                (tx.subscribe(), false)
            } else {
                let (tx, rx) = broadcast::channel(1);
                map.insert(key.clone(), tx);
                (rx, true)
            }
        };

        if is_leader {
            let inner = Arc::clone(&self.inner);
            let key_owned = key.clone();
            let content_owned = content.to_owned();
            tokio::spawn(async move {
                let guard = InFlightExportGuard {
                    inner: Arc::clone(&inner),
                    key: key_owned.clone(),
                    fallback: Some(DesignMdContentExportState::Failed { status: LintFailureStatus::LintFailed }),
                };
                let worker_outcome =
                    inner.run_worker(DesignMdWorkerRequest::Export { content: content_owned, format }, None).await;
                let state = match worker_outcome {
                    Ok(LintOutcome::Ok(DesignMdWorkerResponse::Export(res))) => {
                        if res.success {
                            if let Some(text) = res.text {
                                let bytes = text.len();
                                if bytes > DESIGN_MD_EXPORT_MAX_BYTES {
                                    DesignMdContentExportState::Oversized { bytes }
                                } else {
                                    DesignMdContentExportState::Ok { text }
                                }
                            } else {
                                DesignMdContentExportState::Error { errors: Vec::new() }
                            }
                        } else {
                            let errors = res
                                .errors
                                .unwrap_or_default()
                                .into_iter()
                                .map(|e| cut_chars(&e, MAX_MESSAGE_CHARS))
                                .collect();
                            DesignMdContentExportState::Error { errors }
                        }
                    }
                    Ok(LintOutcome::Ok(_)) => {
                        if let Some(ref log) = inner.log {
                            log("The DESIGN.md linter failed on an export.");
                        }
                        DesignMdContentExportState::Failed { status: LintFailureStatus::LintFailed }
                    }
                    Ok(LintOutcome::Err { status, .. }) => {
                        if status == LintFailureStatus::LintFailed
                            && let Some(ref log) = inner.log
                        {
                            log("The DESIGN.md linter failed on an export.");
                        }
                        DesignMdContentExportState::Failed { status }
                    }
                    Err(_) => DesignMdContentExportState::Failed { status: LintFailureStatus::LintFailed },
                };

                let cacheable = !matches!(
                    state,
                    DesignMdContentExportState::Failed {
                        status: LintFailureStatus::Busy | LintFailureStatus::LinterUnavailable
                    }
                );
                if cacheable {
                    let retry_at = match state {
                        DesignMdContentExportState::Failed { status: LintFailureStatus::TimedOut } => {
                            Some(inner.clock.now_ms() + DESIGN_MD_TIMED_OUT_RETRY_MS)
                        }
                        _ => None,
                    };
                    if let Ok(mut map) = inner.exports.lock() {
                        map.shift_remove(&key_owned);
                        map.insert(key_owned, ExportCacheEntry { outcome: state.clone(), retry_at });
                        while map.len() > inner.max_entries {
                            map.shift_remove_index(0);
                        }
                    }
                }
                guard.finish(state);
            });
        }

        wait_broadcast(&mut rx, signal).await
    }
}

struct InFlightReadGuard {
    inner: Arc<ReaderInner>,
    key: String,
    fallback: Option<CacheEntry>,
}

impl InFlightReadGuard {
    fn finish(mut self, entry: CacheEntry) {
        self.fallback = None;
        if let Ok(mut map) = self.inner.in_flight_reads.lock()
            && let Some(tx) = map.remove(&self.key)
        {
            drop(tx.send(entry));
        }
    }
}

impl Drop for InFlightReadGuard {
    fn drop(&mut self) {
        if let Some(fallback) = self.fallback.take()
            && let Ok(mut map) = self.inner.in_flight_reads.lock()
            && let Some(tx) = map.remove(&self.key)
        {
            drop(tx.send(fallback));
        }
    }
}

struct InFlightExportGuard {
    inner: Arc<ReaderInner>,
    key: String,
    fallback: Option<DesignMdContentExportState>,
}

impl InFlightExportGuard {
    fn finish(mut self, state: DesignMdContentExportState) {
        self.fallback = None;
        if let Ok(mut map) = self.inner.in_flight_exports.lock()
            && let Some(tx) = map.remove(&self.key)
        {
            drop(tx.send(state));
        }
    }
}

impl Drop for InFlightExportGuard {
    fn drop(&mut self) {
        if let Some(fallback) = self.fallback.take()
            && let Ok(mut map) = self.inner.in_flight_exports.lock()
            && let Some(tx) = map.remove(&self.key)
        {
            drop(tx.send(fallback));
        }
    }
}

impl ReaderInner {
    fn remember(&self, real_path: &Path, entry: CacheEntry) {
        if let Ok(mut map) = self.cache.lock() {
            map.shift_remove(real_path);
            map.insert(real_path.to_path_buf(), entry);
            while map.len() > self.max_entries {
                map.shift_remove_index(0);
            }
        }
    }

    async fn run_worker(
        &self,
        request: DesignMdWorkerRequest,
        signal: Option<CancellationToken>,
    ) -> Result<LintOutcome<DesignMdWorkerResponse>, AbortError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Ok(LintOutcome::Err { status: LintFailureStatus::LinterUnavailable, cause: None });
        }
        let outcome =
            (self.run)(request, RunDesignMdWorkerOptions { signal, ..RunDesignMdWorkerOptions::default() }).await?;
        if let LintOutcome::Err { cause: Some(LintFailureCause::LoadTimeout), .. } = outcome {
            self.unavailable.store(true, Ordering::SeqCst);
        }
        Ok(outcome)
    }

    async fn lint_raw(
        &self,
        content: &str,
        hash: String,
        signal: Option<CancellationToken>,
    ) -> Result<CachedLintBody, AbortError> {
        let outcome = self.run_worker(DesignMdWorkerRequest::Lint { content: content.to_owned() }, signal).await?;
        match outcome {
            LintOutcome::Ok(DesignMdWorkerResponse::Lint(res)) => {
                Ok(CachedLintBody::Ok(Box::new(build_ok_payload(res, hash, content))))
            }
            LintOutcome::Ok(_) => {
                if let Some(ref log) = self.log {
                    log("The DESIGN.md linter failed on a file.");
                }
                Ok(CachedLintBody::Failed(LintFailureStatus::LintFailed))
            }
            LintOutcome::Err { status, .. } => {
                if status == LintFailureStatus::LintFailed
                    && let Some(ref log) = self.log
                {
                    log("The DESIGN.md linter failed on a file.");
                }
                Ok(CachedLintBody::Failed(status))
            }
        }
    }
}

async fn wait_broadcast<T: Clone>(
    rx: &mut broadcast::Receiver<T>,
    signal: Option<&CancellationToken>,
) -> Result<T, AbortError> {
    if signal.is_some_and(CancellationToken::is_aborted) {
        return Err(AbortError::new("The DESIGN.md check was cancelled."));
    }
    if let Some(sig) = signal {
        tokio::select! {
            biased;
            () = sig.cancelled() => Err(AbortError::new("The DESIGN.md check was cancelled.")),
            res = rx.recv() => res.map_err(|_| AbortError::new("The DESIGN.md check was cancelled.")),
        }
    } else {
        rx.recv().await.map_err(|_| AbortError::new("The DESIGN.md check was cancelled."))
    }
}

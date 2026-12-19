//! The `design_system` agent tool (R4, S36) (`main/services/design-canvas/design-md/tool.ts`).
//!
//! Reads, lints, exports, or drafts an app's `DESIGN.md`. Never writes files;
//! every untrusted value from the file reaches the model only inside `fence_as_data`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_design_core::design_md_status::design_md_status_words;
use aiden_shared::follow_through::fence_as_data;
use serde::Serialize;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::design_md::draft::{DesignMdLiveSource, LiveVarsPayload, design_md_draft_for};
use crate::design_md::linter::{DesignMdExportFormat, DesignMdFinding, DesignMdOmitted};
use crate::design_md::locate::{
    DESIGN_MD_NAME, DesignAppRootsFn, LocatedDesignMd, create_design_app_roots, join_relative, locate_design_md,
};
use crate::design_md::reader::{
    DESIGN_MD_EXPORT_MAX_BYTES, DesignMdContentState, DesignMdExportState, DesignMdReadOptions, DesignMdReader,
    DesignMdState,
};
use crate::design_md::support::{
    AbortError, CancellationToken, CanvasConfig, is_path_inside, is_safe_workspace_relative_path, read_canvas_config,
};

/// Maximum `design_system` tool calls per agent turn.
pub const DESIGN_SYSTEM_CALLS_PER_TURN: usize = 20;
const MAX_FINDINGS: usize = 50;
const MAX_SECTIONS: usize = 40;
const MAX_FENCED_BYTES: usize = 64 * 1024;
const NOTHING_WRITTEN: &str =
    "Nothing was written. Show the person what you'll write, then write it with write_file once they've said yes.";

/// Reader operations required by [`create_design_system_tool`] and `create_design_md_turn`.
pub trait DesignSystemReader: Send + Sync {
    /// Read and lint a located `DESIGN.md`.
    fn read<'a>(
        &'a self,
        workspace_root: &'a Path,
        located: &'a LocatedDesignMd,
        options: DesignMdReadOptions,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdState, AbortError>> + Send + 'a>>;

    /// Lint raw `DESIGN.md` content directly.
    fn lint_content<'a>(
        &'a self,
        content: &'a str,
        signal: Option<CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdContentState, AbortError>> + Send + 'a>>;

    /// Export a located `DESIGN.md` in `format`.
    fn export<'a>(
        &'a self,
        workspace_root: &'a Path,
        located: &'a LocatedDesignMd,
        format: DesignMdExportFormat,
        signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdExportState, AbortError>> + Send + 'a>>;
}

impl DesignSystemReader for DesignMdReader {
    fn read<'a>(
        &'a self,
        workspace_root: &'a Path,
        located: &'a LocatedDesignMd,
        options: DesignMdReadOptions,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdState, AbortError>> + Send + 'a>> {
        Box::pin(DesignMdReader::read(self, workspace_root, located, options))
    }

    fn lint_content<'a>(
        &'a self,
        content: &'a str,
        signal: Option<CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdContentState, AbortError>> + Send + 'a>> {
        Box::pin(DesignMdReader::lint_content(self, content, signal))
    }

    fn export<'a>(
        &'a self,
        workspace_root: &'a Path,
        located: &'a LocatedDesignMd,
        format: DesignMdExportFormat,
        signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdExportState, AbortError>> + Send + 'a>> {
        Box::pin(DesignMdReader::export(self, workspace_root, located, format, signal))
    }
}

/// Async draft generator hook (`draftFor`).
pub type DraftForFn = Arc<
    dyn Fn(
            PathBuf,
            String,
            Option<CancellationToken>,
            Option<DesignMdLiveSource>,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

/// Async live token probe hook (`liveTokens(appRoot, signal)`).
pub type LiveTokensFn = Arc<
    dyn Fn(
            String,
            Option<CancellationToken>,
        ) -> Pin<Box<dyn Future<Output = Result<Option<LiveVarsPayload>, String>> + Send>>
        + Send
        + Sync,
>;

/// Async config loader hook.
pub type ConfigLoaderFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<CanvasConfig>> + Send>> + Send + Sync>;

/// Async availability check hook (`stillAvailable`).
pub type StillAvailableFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// Draft target callback payload (`{ target, appRoot }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftedNotification {
    /// Workspace-relative target path.
    pub target: String,
    /// Workspace-relative app root.
    pub app_root: String,
}

/// Dependencies for [`create_design_system_tool`].
pub struct DesignSystemToolDeps {
    /// Workspace root directory.
    pub workspace_root: PathBuf,
    /// `DESIGN.md` reader.
    pub reader: Arc<dyn DesignSystemReader>,
    /// Optional app roots resolver.
    pub app_roots: Option<DesignAppRootsFn>,
    /// Optional `.aiden/canvas.json` loader.
    pub config: Option<ConfigLoaderFn>,
    /// Optional availability check run on every call.
    pub still_available: Option<StillAvailableFn>,
    /// Optional custom draft generator.
    pub draft_for: Option<DraftForFn>,
    /// Optional live CSS variable probe for drafts.
    pub live_tokens: Option<LiveTokensFn>,
    /// Optional callback notified on each drafted result.
    pub on_draft: Option<Arc<dyn Fn(DraftedNotification) + Send + Sync>>,
}

/// Tool text content part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolTextContent {
    /// Always `"text"`.
    pub content_type: &'static str,
    /// Rendered response text (JSON head + optional fenced data).
    pub text: String,
}

/// Tool execution result (`{ content: [{ type: "text", text }], details: None }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSystemToolResult {
    /// Single text content block.
    pub content: Vec<ToolTextContent>,
}

impl DesignSystemToolResult {
    /// Convenience accessor for the first text block.
    pub fn text(&self) -> &str {
        self.content.first().map_or("", |c| c.text.as_str())
    }
}

/// Where `design_system draft` aims for `app_root`: the `canvas.json` override when safe `.md`,
/// else `<app_root>/DESIGN.md` (or `DESIGN.md` for `.`).
pub fn draft_target(config: Option<&CanvasConfig>, app_root: &str) -> String {
    let override_path = config
        .and_then(|c| c.apps.iter().find(|entry| entry.root == app_root && entry.design_md.is_some()))
        .and_then(|entry| entry.design_md.as_deref());
    match override_path {
        Some(ov) if is_safe_workspace_relative_path(ov, Some(".md")) => ov.to_owned(),
        _ => join_relative(app_root, DESIGN_MD_NAME),
    }
}

/// Validate that `value` is a safe workspace-relative path pointing to an existing directory inside `workspace_root`.
pub async fn checked_app_root(workspace_root: &Path, value: &str) -> Result<String, String> {
    const REFUSAL: &str =
        "appRoot must be \".\" or a workspace-relative folder such as apps/web, inside the workspace.";
    if !is_safe_workspace_relative_path(value, None) {
        return Err(REFUSAL.to_owned());
    }
    let ws = workspace_root.to_path_buf();
    let val = value.to_owned();
    tokio::task::spawn_blocking(move || {
        let Ok(real_root) = std::fs::canonicalize(&ws) else {
            return Err(REFUSAL.to_owned());
        };
        let mut joined = real_root.clone();
        if val != "." {
            for seg in val.split('/') {
                joined.push(seg);
            }
        }
        let Ok(folder) = std::fs::canonicalize(&joined) else {
            return Err(REFUSAL.to_owned());
        };
        if !is_path_inside(&real_root, &folder) {
            return Err(REFUSAL.to_owned());
        }
        match std::fs::metadata(&folder) {
            Ok(m) if m.is_dir() => Ok(val),
            _ => Err(REFUSAL.to_owned()),
        }
    })
    .await
    .map_err(|_| REFUSAL.to_owned())?
}

fn answer(head: JsonValue, rest: &[&str]) -> DesignSystemToolResult {
    let head_str = serde_json::to_string(&head).unwrap_or_else(|_| "{}".to_owned());
    let mut parts = Vec::with_capacity(1 + rest.len());
    parts.push(head_str);
    for r in rest {
        parts.push((*r).to_owned());
    }
    DesignSystemToolResult { content: vec![ToolTextContent { content_type: "text", text: parts.join("\n") }] }
}

fn quote_json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn status_word(status: &str) -> &'static str {
    design_md_status_words(status).unwrap_or("")
}

fn state_head(state: &DesignMdState, app_root: &str) -> JsonMap<String, JsonValue> {
    let mut map = JsonMap::new();
    match state {
        DesignMdState::Ok(ok) => {
            map.insert("status".to_owned(), JsonValue::String("ok".to_owned()));
            map.insert("appRoot".to_owned(), JsonValue::String(app_root.to_owned()));
            map.insert("path".to_owned(), JsonValue::String(ok.path.clone()));
            map.insert(
                "source".to_owned(),
                serde_json::to_value(ok.source).unwrap_or_else(|_| JsonValue::String("workspace".to_owned())),
            );
            map.insert("summary".to_owned(), serde_json::to_value(ok.summary).unwrap_or(JsonValue::Null));
        }
        DesignMdState::Missing { searched } => {
            map.insert("status".to_owned(), JsonValue::String("missing".to_owned()));
            map.insert("appRoot".to_owned(), JsonValue::String(app_root.to_owned()));
            map.insert(
                "searched".to_owned(),
                JsonValue::Array(searched.iter().cloned().map(JsonValue::String).collect()),
            );
            map.insert("message".to_owned(), JsonValue::String(status_word("missing").to_owned()));
        }
        DesignMdState::Invalid { .. } => {
            map.insert("status".to_owned(), JsonValue::String("invalid".to_owned()));
            map.insert("appRoot".to_owned(), JsonValue::String(app_root.to_owned()));
            map.insert("message".to_owned(), JsonValue::String(status_word("invalid").to_owned()));
        }
        DesignMdState::TooLarge { path, source, size } => {
            map.insert("status".to_owned(), JsonValue::String("too-large".to_owned()));
            map.insert("appRoot".to_owned(), JsonValue::String(app_root.to_owned()));
            map.insert("path".to_owned(), JsonValue::String(path.clone()));
            map.insert(
                "source".to_owned(),
                serde_json::to_value(source).unwrap_or_else(|_| JsonValue::String("workspace".to_owned())),
            );
            map.insert("bytes".to_owned(), JsonValue::from(*size));
            map.insert("message".to_owned(), JsonValue::String(status_word("too-large").to_owned()));
        }
        DesignMdState::Unreadable { path, source } => {
            map.insert("status".to_owned(), JsonValue::String("unreadable".to_owned()));
            map.insert("appRoot".to_owned(), JsonValue::String(app_root.to_owned()));
            map.insert("path".to_owned(), JsonValue::String(path.clone()));
            map.insert(
                "source".to_owned(),
                serde_json::to_value(source).unwrap_or_else(|_| JsonValue::String("workspace".to_owned())),
            );
            map.insert("message".to_owned(), JsonValue::String(status_word("unreadable").to_owned()));
        }
        DesignMdState::Failed { path, source, status, .. } => {
            let st = status.as_str();
            map.insert("status".to_owned(), JsonValue::String(st.to_owned()));
            map.insert("appRoot".to_owned(), JsonValue::String(app_root.to_owned()));
            map.insert("path".to_owned(), JsonValue::String(path.clone()));
            map.insert(
                "source".to_owned(),
                serde_json::to_value(source).unwrap_or_else(|_| JsonValue::String("workspace".to_owned())),
            );
            map.insert("message".to_owned(), JsonValue::String(status_word(st).to_owned()));
        }
    }
    map
}

fn export_non_ok_head(
    state: &DesignMdExportState,
    app_root: &str,
    format: DesignMdExportFormat,
) -> JsonMap<String, JsonValue> {
    let mut map = match state {
        DesignMdExportState::Missing { searched } => {
            state_head(&DesignMdState::Missing { searched: searched.clone() }, app_root)
        }
        DesignMdExportState::Invalid { reason } => state_head(&DesignMdState::Invalid { reason: *reason }, app_root),
        DesignMdExportState::TooLarge { path, source, size } => {
            state_head(&DesignMdState::TooLarge { path: path.clone(), source: *source, size: *size }, app_root)
        }
        DesignMdExportState::Unreadable { path, source } => {
            state_head(&DesignMdState::Unreadable { path: path.clone(), source: *source }, app_root)
        }
        DesignMdExportState::Failed { path, source, status } => state_head(
            &DesignMdState::Failed { path: path.clone(), source: *source, status: *status, component_refs: None },
            app_root,
        ),
        _ => JsonMap::new(),
    };
    map.insert("format".to_owned(), JsonValue::String(format.as_str().to_owned()));
    map
}

fn fitting_count(total: usize, make_json: impl Fn(usize) -> String) -> usize {
    if make_json(total).len() <= MAX_FENCED_BYTES {
        return total;
    }
    let mut low = 0usize;
    let mut high = total.saturating_sub(1);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if make_json(mid).len() <= MAX_FENCED_BYTES {
            low = mid;
        } else {
            high = mid.saturating_sub(1);
        }
    }
    low
}

fn bounded_json<T: Serialize>(items: &[T]) -> (String, usize, bool) {
    let make = |count: usize| serde_json::to_string(&items[..count]).unwrap_or_else(|_| "[]".to_owned());
    let shown = fitting_count(items.len(), make);
    (make(shown), shown, shown < items.len())
}

#[derive(Serialize)]
struct ReadTokenWire<'a> {
    path: &'a str,
    kind: &'a str,
    value: &'a str,
}

#[derive(Serialize)]
struct ReadPayloadWire<'a> {
    sections: &'a [String],
    omitted: &'a [DesignMdOmitted],
    tokens: &'a [ReadTokenWire<'a>],
}

fn bounded_lists(sections: &[String], omitted: &[DesignMdOmitted], tokens: &[ReadTokenWire<'_>]) -> (String, bool) {
    let make = |s: usize, o: usize, k: usize| {
        let payload = ReadPayloadWire { sections: &sections[..s], omitted: &omitted[..o], tokens: &tokens[..k] };
        serde_json::to_string(&payload).unwrap_or_else(|_| r#"{"sections":[],"omitted":[],"tokens":[]}"#.to_owned())
    };
    let s = fitting_count(sections.len(), |c| make(c, 0, 0));
    let o = fitting_count(omitted.len(), |c| make(s, c, 0));
    let k = fitting_count(tokens.len(), |c| make(s, o, c));
    (make(s, o, k), s < sections.len() || o < omitted.len() || k < tokens.len())
}

#[derive(Serialize)]
struct FindingWire<'a> {
    severity: crate::design_md::linter::DesignMdSeverity,
    #[serde(skip_serializing_if = "Option::is_none")]
    rule: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a str>,
    message: &'a str,
}

fn findings_wire(findings: &[DesignMdFinding]) -> Vec<FindingWire<'_>> {
    findings
        .iter()
        .take(MAX_FINDINGS)
        .map(|f| FindingWire {
            severity: f.severity,
            rule: f.rule.as_deref(),
            path: f.path.as_deref(),
            message: &f.message,
        })
        .collect()
}

/// Stateful per-turn `design_system` tool instance.
pub struct DesignSystemTool {
    /// Tool name (`"design_system"`).
    pub name: &'static str,
    /// Tool label (`"Design system"`).
    pub label: &'static str,
    /// Model-facing tool description.
    pub description: &'static str,
    workspace_root: PathBuf,
    reader: Arc<dyn DesignSystemReader>,
    app_roots: DesignAppRootsFn,
    config: ConfigLoaderFn,
    still_available: Option<StillAvailableFn>,
    draft_for: DraftForFn,
    live_tokens: Option<LiveTokensFn>,
    on_draft: Option<Arc<dyn Fn(DraftedNotification) + Send + Sync>>,
    calls: AtomicUsize,
}

impl DesignSystemTool {
    /// Execute one `design_system` call with JSON parameters.
    pub async fn execute(
        &self,
        _call_id: &str,
        params: &JsonValue,
        signal: Option<&CancellationToken>,
    ) -> Result<DesignSystemToolResult, AbortError> {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if count > DESIGN_SYSTEM_CALLS_PER_TURN {
            let mut head = JsonMap::new();
            head.insert("status".to_owned(), JsonValue::String("limit_reached".to_owned()));
            head.insert("limit".to_owned(), JsonValue::from(DESIGN_SYSTEM_CALLS_PER_TURN));
            head.insert(
                "message".to_owned(),
                JsonValue::String(format!(
                    "This turn has used its {DESIGN_SYSTEM_CALLS_PER_TURN} design_system calls. Do not retry: tell the person what you found and let them ask you to go on."
                )),
            );
            return Ok(answer(JsonValue::Object(head), &[]));
        }

        if let Some(ref check) = self.still_available
            && !check().await
        {
            let mut head = JsonMap::new();
            head.insert("status".to_owned(), JsonValue::String("unavailable".to_owned()));
            head.insert("reason".to_owned(), JsonValue::String("Design mode is off in this chat.".to_owned()));
            return Ok(answer(JsonValue::Object(head), &[]));
        }

        let err_answer = |msg: String| {
            let mut head = JsonMap::new();
            head.insert("status".to_owned(), JsonValue::String("error".to_owned()));
            head.insert("message".to_owned(), JsonValue::String(msg));
            answer(JsonValue::Object(head), &[])
        };

        let Some(action) = params.get("action").and_then(JsonValue::as_str) else {
            return Ok(err_answer("action must be one of read, lint, export, draft.".to_owned()));
        };
        if !matches!(action, "read" | "lint" | "export" | "draft") {
            return Ok(err_answer("action must be one of read, lint, export, draft.".to_owned()));
        }

        if action == "lint"
            && let Some(raw_content) = params.get("content")
        {
            let Some(content) = raw_content.as_str() else {
                return Ok(err_answer("content must be DESIGN.md text.".to_owned()));
            };
            let state = self.reader.lint_content(content, signal.cloned()).await?;
            return Ok(match state {
                DesignMdContentState::Ok(payload) => {
                    let wire = findings_wire(&payload.findings);
                    let (json, shown, cut) = bounded_json(&wire);
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("ok".to_owned()));
                    head.insert("source".to_owned(), JsonValue::String("content".to_owned()));
                    head.insert("summary".to_owned(), serde_json::to_value(payload.summary).unwrap_or(JsonValue::Null));
                    head.insert("findingsShown".to_owned(), JsonValue::from(shown));
                    head.insert("truncated".to_owned(), JsonValue::Bool(cut));
                    let fenced = fence_as_data("Findings for the DESIGN.md text you gave", &json);
                    answer(JsonValue::Object(head), &[&fenced])
                }
                DesignMdContentState::TooLarge { size } => {
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("too-large".to_owned()));
                    head.insert("source".to_owned(), JsonValue::String("content".to_owned()));
                    head.insert("bytes".to_owned(), JsonValue::from(size));
                    head.insert("message".to_owned(), JsonValue::String(status_word("too-large").to_owned()));
                    answer(JsonValue::Object(head), &[])
                }
                DesignMdContentState::Failed { status } => {
                    let st = status.as_str();
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String(st.to_owned()));
                    head.insert("source".to_owned(), JsonValue::String("content".to_owned()));
                    head.insert("message".to_owned(), JsonValue::String(status_word(st).to_owned()));
                    answer(JsonValue::Object(head), &[])
                }
            });
        }

        let current_config = (self.config)().await;
        let requested_root = match params.get("appRoot") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(s)) if s.is_empty() => None,
            Some(JsonValue::String(s)) => Some(s.clone()),
            Some(_) => {
                return Ok(err_answer(
                    "appRoot must be \".\" or a workspace-relative folder such as apps/web, inside the workspace."
                        .to_owned(),
                ));
            }
        };

        let app_root_raw = match requested_root {
            Some(r) => r,
            None => {
                let res =
                    (self.app_roots)(self.workspace_root.clone(), current_config.clone(), signal.cloned()).await?;
                res.roots.into_iter().next().unwrap_or_else(|| ".".to_owned())
            }
        };

        let root = match checked_app_root(&self.workspace_root, &app_root_raw).await {
            Ok(r) => r,
            Err(msg) => return Ok(err_answer(msg)),
        };

        let located = locate_design_md(&self.workspace_root, &root, current_config.as_ref(), signal).await?;

        if action == "draft" {
            match located {
                LocatedDesignMd::Invalid { .. } => {
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("invalid".to_owned()));
                    head.insert("appRoot".to_owned(), JsonValue::String(root));
                    head.insert("message".to_owned(), JsonValue::String(status_word("invalid").to_owned()));
                    return Ok(answer(JsonValue::Object(head), &[]));
                }
                LocatedDesignMd::Found { path, .. } => {
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("exists".to_owned()));
                    head.insert("appRoot".to_owned(), JsonValue::String(root));
                    head.insert("path".to_owned(), JsonValue::String(path));
                    head.insert(
                        "message".to_owned(),
                        JsonValue::String(
                            "This app already has a DESIGN.md. Call design_system with action read instead.".to_owned(),
                        ),
                    );
                    return Ok(answer(JsonValue::Object(head), &[]));
                }
                LocatedDesignMd::Missing { .. } => {}
            }

            let target = draft_target(current_config.as_ref(), &root);
            let live_source: Option<DesignMdLiveSource> = self.live_tokens.as_ref().map(|lt| {
                let lt = Arc::clone(lt);
                let root_clone = root.clone();
                let sig_clone = signal.cloned();
                Arc::new(move || {
                    let lt = Arc::clone(&lt);
                    let r = root_clone.clone();
                    let s = sig_clone.clone();
                    Box::pin(async move { lt(r, s).await })
                        as Pin<Box<dyn Future<Output = Result<Option<LiveVarsPayload>, String>> + Send>>
                }) as DesignMdLiveSource
            });

            let draft =
                match (self.draft_for)(self.workspace_root.clone(), root.clone(), signal.cloned(), live_source).await {
                    Ok(d) => d,
                    Err(msg) => return Ok(err_answer(msg)),
                };
            let checked = self.reader.lint_content(&draft, signal.cloned()).await?;
            if let Some(ref on_draft) = self.on_draft {
                on_draft(DraftedNotification { target: target.clone(), app_root: root.clone() });
            }
            let mut head = JsonMap::new();
            head.insert("status".to_owned(), JsonValue::String("drafted".to_owned()));
            head.insert("appRoot".to_owned(), JsonValue::String(root));
            head.insert("target".to_owned(), JsonValue::String(target.clone()));
            match checked {
                DesignMdContentState::Ok(payload) => {
                    head.insert("summary".to_owned(), serde_json::to_value(payload.summary).unwrap_or(JsonValue::Null));
                }
                DesignMdContentState::TooLarge { .. } => {
                    head.insert("lint".to_owned(), JsonValue::String("too-large".to_owned()));
                }
                DesignMdContentState::Failed { status } => {
                    head.insert("lint".to_owned(), JsonValue::String(status.as_str().to_owned()));
                }
            }
            let fenced = fence_as_data(&format!("Draft DESIGN.md for {}", quote_json_string(&target)), &draft);
            return Ok(answer(JsonValue::Object(head), &[&fenced, NOTHING_WRITTEN]));
        }

        if action == "export" {
            let format_raw = params.get("format").and_then(JsonValue::as_str).unwrap_or("css-tailwind");
            let Some(format) = DesignMdExportFormat::parse(format_raw) else {
                return Ok(err_answer("format must be one of css-tailwind, json-tailwind, dtcg, css-vars.".to_owned()));
            };
            let state = self.reader.export(&self.workspace_root, &located, format, signal).await?;
            return Ok(match state {
                DesignMdExportState::Oversized { path, bytes, .. } => {
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("too-large".to_owned()));
                    head.insert("appRoot".to_owned(), JsonValue::String(root));
                    head.insert("path".to_owned(), JsonValue::String(path));
                    head.insert("format".to_owned(), JsonValue::String(format.as_str().to_owned()));
                    head.insert("bytes".to_owned(), JsonValue::from(bytes));
                    head.insert(
                        "message".to_owned(),
                        JsonValue::String(format!(
                            "This export is {bytes} bytes, over the {} KiB limit, so it isn't shown. Export a smaller format or read the tokens instead.",
                            DESIGN_MD_EXPORT_MAX_BYTES / 1024
                        )),
                    );
                    answer(JsonValue::Object(head), &[])
                }
                DesignMdExportState::Ok { path, text, .. } => {
                    let bytes = text.len();
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("ok".to_owned()));
                    head.insert("appRoot".to_owned(), JsonValue::String(root));
                    head.insert("path".to_owned(), JsonValue::String(path.clone()));
                    head.insert("format".to_owned(), JsonValue::String(format.as_str().to_owned()));
                    head.insert("bytes".to_owned(), JsonValue::from(bytes));
                    let fenced =
                        fence_as_data(&format!("{} export of {}", format.as_str(), quote_json_string(&path)), &text);
                    answer(JsonValue::Object(head), &[&fenced])
                }
                DesignMdExportState::Error { path, errors, .. } => {
                    let (json, _, cut) = bounded_json(&errors);
                    let mut head = JsonMap::new();
                    head.insert("status".to_owned(), JsonValue::String("error".to_owned()));
                    head.insert("appRoot".to_owned(), JsonValue::String(root));
                    head.insert("path".to_owned(), JsonValue::String(path.clone()));
                    head.insert("format".to_owned(), JsonValue::String(format.as_str().to_owned()));
                    head.insert("truncated".to_owned(), JsonValue::Bool(cut));
                    head.insert(
                        "message".to_owned(),
                        JsonValue::String("The export failed; the reasons follow.".to_owned()),
                    );
                    let fenced = fence_as_data(&format!("Export errors for {}", quote_json_string(&path)), &json);
                    answer(JsonValue::Object(head), &[&fenced])
                }
                other => answer(JsonValue::Object(export_non_ok_head(&other, &root, format)), &[]),
            });
        }

        // `read` or file-backed `lint`
        let state = self
            .reader
            .read(
                &self.workspace_root,
                &located,
                DesignMdReadOptions { report: true, signal: signal.cloned(), component_refs_app_root: None },
            )
            .await?;

        let DesignMdState::Ok(ref ok) = state else {
            return Ok(answer(JsonValue::Object(state_head(&state, &root)), &[]));
        };

        if action == "lint" {
            let wire = findings_wire(&ok.findings);
            let (json, shown, cut) = bounded_json(&wire);
            let mut head = state_head(&state, &root);
            head.insert("findingsShown".to_owned(), JsonValue::from(shown));
            head.insert("truncated".to_owned(), JsonValue::Bool(cut));
            let fenced = fence_as_data(&format!("DESIGN.md findings for {}", quote_json_string(&ok.path)), &json);
            return Ok(answer(JsonValue::Object(head), &[&fenced]));
        }

        // `read`: sections (capped 40), omitted, and 3-field tokens (no parts, no components, no prose).
        let sections: &[String] = &ok.sections[..ok.sections.len().min(MAX_SECTIONS)];
        let tokens: Vec<ReadTokenWire<'_>> =
            ok.tokens.iter().map(|t| ReadTokenWire { path: &t.path, kind: &t.kind, value: &t.value }).collect();
        let (json, cut) = bounded_lists(sections, &ok.omitted, &tokens);
        let mut head = state_head(&state, &root);
        head.insert("truncated".to_owned(), JsonValue::Bool(ok.truncated || cut));
        head.insert("sectionCount".to_owned(), JsonValue::from(ok.sections.len()));
        let fenced =
            fence_as_data(&format!("DESIGN.md tokens and sections from {}", quote_json_string(&ok.path)), &json);
        Ok(answer(JsonValue::Object(head), &[&fenced]))
    }
}

/// Create the `design_system` agent tool (`createDesignSystemTool`).
pub fn create_design_system_tool(deps: DesignSystemToolDeps) -> DesignSystemTool {
    let app_roots = deps.app_roots.unwrap_or_else(|| create_design_app_roots(None).into_fn());
    let ws = deps.workspace_root.clone();
    let config = deps.config.unwrap_or_else(|| {
        let ws = ws.clone();
        Arc::new(move || {
            let ws = ws.clone();
            Box::pin(async move { tokio::task::spawn_blocking(move || read_canvas_config(&ws)).await.ok().flatten() })
        })
    });
    let draft_for = deps.draft_for.unwrap_or_else(|| {
        Arc::new(|ws_root, app_root, sig, live| {
            Box::pin(async move {
                design_md_draft_for(&ws_root, &app_root, sig.as_ref(), live).await.map_err(|e| e.message)
            })
        })
    });

    DesignSystemTool {
        name: "design_system",
        label: "Design system",
        description: "Read, check, export or draft the app's DESIGN.md, the design system's source of truth: its tokens, sections and lint findings, its Tailwind, DTCG or CSS-variable export, or a starter draft from the app's own styles. It never writes files; write DESIGN.md yourself with write_file after the person agrees.",
        workspace_root: deps.workspace_root,
        reader: deps.reader,
        app_roots,
        config,
        still_available: deps.still_available,
        draft_for,
        live_tokens: deps.live_tokens,
        on_draft: deps.on_draft,
        calls: AtomicUsize::new(0),
    }
}

//! Export and import of workspace artifact pages (`main/services/workspace-artifacts/transfer.ts`).

use std::collections::HashMap;
use std::sync::Arc;

use aiden_genui_core::aiden_ui::{
    AIDEN_UI_CATALOG_VERSION, AidenUiNodeV1, CompiledAumParts, ValidateCompiledAumOptions, parse_chat_ui_visual_v1,
    validate_compiled_aum,
};
use base64::Engine as _;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::file_policy::assert_artifact_file_path;
use crate::store::WorkspaceArtifactContent;
use crate::types::{
    WORKSPACE_ARTIFACT_LIMITS, WorkspaceArtifactActionV1, WorkspaceArtifactRefreshV1, WorkspaceArtifactSourceV1,
    WorkspaceArtifactV1, is_workspace_artifact_title, parse_workspace_artifact_actions,
    parse_workspace_artifact_description, parse_workspace_artifact_refresh, parse_workspace_artifact_sources,
    parse_workspace_artifact_v1,
};

/// `WORKSPACE_ARTIFACT_FILE_FORMAT`.
pub const WORKSPACE_ARTIFACT_FILE_FORMAT: &str = "aiden-artifact-page";
/// `WORKSPACE_ARTIFACT_FILE_VERSION`.
pub const WORKSPACE_ARTIFACT_FILE_VERSION: u32 = 1;
/// `WORKSPACE_ARTIFACT_FILE_MAX_BYTES`.
pub const WORKSPACE_ARTIFACT_FILE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// `WORKSPACE_ARTIFACT_IMPORT_TTL_MS`.
pub const WORKSPACE_ARTIFACT_IMPORT_TTL_MS: u64 = 5 * 60_000;
const MAX_PENDING_IMPORTS: usize = 8;

/// Visual payload inside an exported page file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactPageFileVisualV1 {
    pub catalog_version: u32,
    pub tree: AidenUiNodeV1,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_json: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    pub fallback_text: String,
}

/// `WorkspaceArtifactPageFileV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceArtifactPageFileV1 {
    pub format: String,
    pub version: u32,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub visual: WorkspaceArtifactPageFileVisualV1,
    pub sources: Vec<WorkspaceArtifactSourceV1>,
    pub actions: Vec<WorkspaceArtifactActionV1>,
    pub refresh: WorkspaceArtifactRefreshV1,
}

/// `workspaceArtifactPageFile(artifact)`.
pub fn workspace_artifact_page_file(artifact: &WorkspaceArtifactV1) -> WorkspaceArtifactPageFileV1 {
    WorkspaceArtifactPageFileV1 {
        format: WORKSPACE_ARTIFACT_FILE_FORMAT.to_owned(),
        version: WORKSPACE_ARTIFACT_FILE_VERSION,
        title: artifact.visual.title.clone(),
        description: artifact.description.clone(),
        visual: WorkspaceArtifactPageFileVisualV1 {
            catalog_version: artifact.visual.catalog_version,
            tree: artifact.visual.tree.clone(),
            data_json: artifact.visual.data_json.clone(),
            state: artifact.initial_state.clone(),
            layout: (artifact.visual.layout.as_deref() == Some("wide")).then(|| "wide".to_owned()),
            fallback_text: artifact.visual.fallback_text.clone(),
        },
        sources: artifact.sources.clone(),
        actions: artifact.actions.clone(),
        refresh: artifact.refresh.clone(),
    }
}

/// `workspaceArtifactPageFileName(title)` (matches `safeExportFileName(title, { fallback: "Aiden page", extension: ".aiden-page.json" })`).
pub fn workspace_artifact_page_file_name(title: &str) -> String {
    const EXPORT_BASE_NAME_MAX_BYTES: usize = 150;
    let prefix_end = crate::markup_edits::safe_cut_byte_index(title, 640);
    let mut cleaned = String::with_capacity(prefix_end);
    for ch in title[..prefix_end].chars() {
        let code = ch as u32;
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || code < 0x20
            || (0x7f..=0x9f).contains(&code)
            || (0x200b..=0x200f).contains(&code)
            || (0x202a..=0x202e).contains(&code)
            || (0x2066..=0x2069).contains(&code)
            || code == 0xfeff
        {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    let mut byte_end = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        let next = idx + ch.len_utf8();
        if next > EXPORT_BASE_NAME_MAX_BYTES {
            break;
        }
        byte_end = next;
    }
    let base = trimmed[..byte_end].trim();
    let safe = if base.is_empty() { "Aiden page" } else { base };
    format!("{safe}.aiden-page.json")
}

fn cannot_import(reason: impl std::fmt::Display) -> String {
    format!("This page can’t be imported: {reason}")
}

/// `parseWorkspaceArtifactPageFile(value)`.
pub fn parse_workspace_artifact_page_file(value: &Value) -> Result<WorkspaceArtifactContent, String> {
    let Some(obj) = value.as_object() else {
        return Err("This file isn’t an Aiden page. Choose a file exported with Export page.".to_owned());
    };
    if obj.get("format").and_then(Value::as_str) != Some(WORKSPACE_ARTIFACT_FILE_FORMAT) {
        return Err("This file isn’t an Aiden page. Choose a file exported with Export page.".to_owned());
    }
    let version = obj.get("version");
    if version.and_then(Value::as_u64) != Some(u64::from(WORKSPACE_ARTIFACT_FILE_VERSION)) {
        if let Some(v) = version.and_then(Value::as_u64)
            && v > u64::from(WORKSPACE_ARTIFACT_FILE_VERSION)
        {
            return Err("This page was exported by a newer Aiden. Update Aiden to import it.".to_owned());
        }
        return Err("This page file’s version isn’t one Aiden can read.".to_owned());
    }
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| is_workspace_artifact_title(t))
        .ok_or_else(|| {
            cannot_import(format!(
                "its title must be 1–{} visible characters on one line.",
                WORKSPACE_ARTIFACT_LIMITS.title_chars
            ))
        })?
        .to_owned();
    let description = parse_workspace_artifact_description(obj.get("description")).map_err(cannot_import)?;
    let sources = parse_workspace_artifact_sources(obj.get("sources")).map_err(cannot_import)?;
    for source in &sources {
        if let WorkspaceArtifactSourceV1::File { file, .. } = source {
            assert_artifact_file_path(file).map_err(cannot_import)?;
        }
    }
    let actions = parse_workspace_artifact_actions(obj.get("actions"), true).map_err(cannot_import)?;
    let refresh = parse_workspace_artifact_refresh(obj.get("refresh")).map_err(cannot_import)?;
    let Some(raw) = obj.get("visual").and_then(Value::as_object) else {
        return Err(cannot_import("it has no page."));
    };
    if raw.get("catalogVersion").and_then(Value::as_u64) != Some(u64::from(AIDEN_UI_CATALOG_VERSION)) {
        return Err(cannot_import("it was made for components this Aiden doesn’t have."));
    }
    let layout = match raw.get("layout") {
        None => None,
        Some(Value::String(s)) if s == "column" => None,
        Some(Value::String(s)) if s == "wide" => Some("wide".to_owned()),
        _ => return Err(cannot_import("its layout must be \"column\" or \"wide\".")),
    };
    let raw_tree = aiden_json::Value::from(raw.get("tree").cloned().unwrap_or(Value::Null));
    let raw_data_json = raw.get("dataJson").cloned().map(aiden_json::Value::from);
    let raw_state = raw.get("state").cloned().map(aiden_json::Value::from);
    let (v_tree, v_data_json, v_state) = match validate_compiled_aum(
        CompiledAumParts { tree: &raw_tree, data_json: raw_data_json.as_ref(), state: raw_state.as_ref() },
        ValidateCompiledAumOptions { artifact_actions: true },
    ) {
        aiden_genui_core::aiden_ui::ValidatedCompiledAum::Ok { tree, data_json, state } => (tree, data_json, state),
        aiden_genui_core::aiden_ui::ValidatedCompiledAum::Err(err) => return Err(cannot_import(err)),
    };

    let mut vis_obj = serde_json::Map::new();
    vis_obj.insert("version".to_owned(), Value::from(1));
    vis_obj.insert("kind".to_owned(), Value::from("ui"));
    vis_obj.insert("id".to_owned(), Value::from("pending"));
    vis_obj.insert("title".to_owned(), Value::from(title.clone()));
    vis_obj.insert("catalogVersion".to_owned(), Value::from(AIDEN_UI_CATALOG_VERSION));
    vis_obj.insert("tree".to_owned(), serde_json::to_value(&v_tree).unwrap_or(Value::Null));
    if let Some(dj) = v_data_json {
        vis_obj.insert("dataJson".to_owned(), Value::from(dj));
    }
    if let Some(ref st) = v_state {
        vis_obj.insert("state".to_owned(), serde_json::to_value(st).unwrap_or(Value::Null));
    }
    if let Some(fb) = raw.get("fallbackText") {
        vis_obj.insert("fallbackText".to_owned(), fb.clone());
    }
    if let Some(ref l) = layout {
        vis_obj.insert("layout".to_owned(), Value::from(l.clone()));
    }
    let aiden_vis = aiden_json::Value::from(Value::Object(vis_obj));
    let visual = parse_chat_ui_visual_v1(&aiden_vis)
        .ok_or_else(|| cannot_import("its page is invalid or larger than an artifact can hold."))?;

    let mut candidate_vis = visual.clone();
    candidate_vis.id = "import".to_owned();
    let candidate_val = serde_json::json!({
        "version": 1,
        "id": "import",
        "workspaceId": "import",
        "visual": candidate_vis,
        "sources": sources,
        "actions": actions,
        "refresh": refresh,
        "revision": 1,
        "createdAt": 0,
        "updatedAt": 0,
    });
    let mut candidate_obj = candidate_val.as_object().cloned().unwrap_or_default();
    if let Some(ref d) = description {
        candidate_obj.insert("description".to_owned(), Value::from(d.clone()));
    }
    if let Some(ref st) = v_state {
        candidate_obj.insert("initialState".to_owned(), serde_json::to_value(st).unwrap_or(Value::Null));
    }
    if parse_workspace_artifact_v1(&Value::Object(candidate_obj)).is_none() {
        return Err(cannot_import("its page is invalid or larger than an artifact can hold."));
    }

    Ok(WorkspaceArtifactContent {
        title,
        description,
        visual,
        markup: None,
        markup_dropped: false,
        initial_state: v_state,
        sources,
        actions,
        refresh,
    })
}

/// `parseWorkspaceArtifactPageFileText(text)`.
pub fn parse_workspace_artifact_page_file_text(text: &str) -> Result<WorkspaceArtifactContent, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| "This file isn’t an Aiden page. Choose a file exported with Export page.".to_owned())?;
    parse_workspace_artifact_page_file(&value)
}

struct PendingImport {
    workspace_id: String,
    owner: String,
    content: WorkspaceArtifactContent,
    expires_at: u64,
}

const EXPIRED: &str = "This import is no longer available. Choose the file again.";

/// `WorkspaceArtifactImports`: holds one-time previewed imports bound to `(workspace_id, owner)`.
pub struct WorkspaceArtifactImports {
    pending: IndexMap<String, PendingImport>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    new_token: Arc<dyn Fn() -> String + Send + Sync>,
    ttl_ms: u64,
}

impl WorkspaceArtifactImports {
    /// Creates a new holder with optional clock, token generator, and TTL.
    pub fn new(
        now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
        new_token: Option<Arc<dyn Fn() -> String + Send + Sync>>,
        ttl_ms: Option<u64>,
    ) -> Self {
        Self {
            pending: IndexMap::new(),
            now: now.unwrap_or_else(|| {
                Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64)
            }),
            new_token: new_token.unwrap_or_else(|| {
                Arc::new(|| {
                    let mut bytes = [0u8; 24];
                    let _ignored = getrandom::fill(&mut bytes);
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
                })
            }),
            ttl_ms: ttl_ms.unwrap_or(WORKSPACE_ARTIFACT_IMPORT_TTL_MS),
        }
    }

    fn prune(&mut self) {
        let now = (self.now)();
        self.pending.retain(|_, entry| entry.expires_at > now);
    }

    /// Holds `content` under a one-time token for `(workspace_id, owner)`.
    pub fn hold(&mut self, workspace_id: &str, owner: &str, content: WorkspaceArtifactContent) -> String {
        self.prune();
        while self.pending.len() >= MAX_PENDING_IMPORTS {
            self.pending.shift_remove_index(0);
        }
        let token = (self.new_token)();
        let expires_at = (self.now)().saturating_add(self.ttl_ms);
        self.pending.insert(
            token.clone(),
            PendingImport { workspace_id: workspace_id.to_owned(), owner: owner.to_owned(), content, expires_at },
        );
        token
    }

    /// Consumes `token` once for the matching `(workspace_id, owner)`.
    pub fn take(&mut self, workspace_id: &str, owner: &str, token: &str) -> Result<WorkspaceArtifactContent, String> {
        self.prune();
        let matches = self.pending.get(token).is_some_and(|e| e.workspace_id == workspace_id && e.owner == owner);
        if !matches {
            return Err(EXPIRED.to_owned());
        }
        self.pending.shift_remove(token).map(|e| e.content).ok_or_else(|| EXPIRED.to_owned())
    }

    /// Discards `token` if owned by `(workspace_id, owner)`.
    pub fn discard(&mut self, workspace_id: &str, owner: &str, token: &str) -> bool {
        let matches = self.pending.get(token).is_some_and(|e| e.workspace_id == workspace_id && e.owner == owner);
        if !matches {
            return false;
        }
        self.pending.shift_remove(token).is_some()
    }
}

/// Optional map helper unused warning guard.
pub type ImportMetaMap = HashMap<String, String>;

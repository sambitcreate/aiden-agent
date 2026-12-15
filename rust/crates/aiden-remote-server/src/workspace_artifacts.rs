//! Workspace artifacts on phones (contract revision 71): the pages a workspace keeps, listed by
//! name and opened as read-only snapshots in the same sandboxed viewer document as chat visuals
//! (`main/services/aiden-remote-workspace-artifacts.ts` + `main/services/visual-viewer-document.ts`).
//!
//! Nothing here runs a source, an action or a refresh, and nothing names a path.

use std::sync::Arc;

use aiden_artifacts::store::WorkspaceArtifactStore;
use aiden_artifacts::types::{ChatUiVisualV1, WorkspaceArtifactView, workspace_artifact_data_json};
use aiden_json::{Object, Value};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;

use crate::http::url_search_params;

/// `VISUAL_VIEWER_CSP` (`renderer/shared/visual-viewer.ts`).
pub const VISUAL_VIEWER_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src about:srcdoc; child-src about:srcdoc; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:";

/// `VISUAL_VIEWER_PAYLOAD_ELEMENT_ID`.
pub const VISUAL_VIEWER_PAYLOAD_ELEMENT_ID: &str = "aiden-visual-payload";

/// `MAX_VISUAL_VIEWER_DOCUMENT_BYTES`.
pub const MAX_VISUAL_VIEWER_DOCUMENT_BYTES: usize = 12 * 1024 * 1024;

/// `AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX`.
pub const AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX: usize = 100;

/// `AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS`.
pub const AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS: usize = 120;

/// `isAidenRemoteWorkspaceArtifactId` (`^[A-Za-z0-9_-]{1,64}$`).
pub fn is_aiden_remote_workspace_artifact_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `VisualViewerAppearance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualViewerAppearance {
    /// `"light"` or `"dark"`.
    pub scheme: String,
    /// One of the known theme presets (unknown valid ids fall back to `"aiden"`).
    pub preset: String,
}

/// `THEME_PRESETS` ids (`renderer/shared/appearance.ts`).
const THEME_PRESET_IDS: [&str; 10] =
    ["aiden", "slate", "berry", "moss", "paper", "calm", "graphite", "dusk", "midnight", "monochrome"];

/// `parseVisualViewerQuery(query)` (`main/services/visual-viewer-document.ts`).
pub fn parse_visual_viewer_query(query: &str) -> Result<VisualViewerAppearance, String> {
    let params = url_search_params(query);
    let parsed = aiden_browser::ui_state::parse_visual_viewer_query(&params)?;
    // The query is valid here; its theme is matched against the app's real presets.
    let asked = params.iter().find(|(key, _)| key == "theme").map_or("aiden", |(_, theme)| theme.as_str());
    let preset = if THEME_PRESET_IDS.contains(&asked) { asked } else { "aiden" };
    Ok(VisualViewerAppearance { scheme: parsed.scheme, preset: preset.to_owned() })
}

/// `VisualViewerSource` (`main/services/visual-viewer-document.ts`).
#[derive(Debug, Clone)]
pub enum VisualViewerSource {
    /// Native Aiden UI visual or saved workspace page snapshot.
    Ui {
        /// Page title.
        title: String,
        /// Visual tree + bound snapshot data.
        visual: Box<ChatUiVisualV1>,
        /// Optional base64 image attachments (empty for workspace pages).
        attachments: Vec<(String, String, String)>,
        /// Optional `"wide"` layout.
        layout: Option<String>,
    },
    /// HTML visual.
    Html {
        /// Page title.
        title: String,
        /// Guest HTML.
        html: String,
        /// Optional `"wide"` layout.
        layout: Option<String>,
    },
}

/// Strong validator for exact viewer document bytes (`visualViewerDocumentEtag`).
pub fn visual_viewer_document_etag(document: &str) -> String {
    aiden_browser::ui_state::visual_viewer_document_etag(document)
}

/// The viewer bundle and host libraries, each read once per process (`visual-viewer-main.ts`
/// `once`): a failed read is not cached, so a later request can retry.
struct ViewerAssets {
    bundle: std::sync::Mutex<Option<Arc<aiden_browser::ui_state::LoadedVisualViewerBundle>>>,
    libraries: std::sync::Mutex<Option<Arc<std::collections::BTreeMap<String, String>>>>,
}

fn viewer_assets() -> &'static ViewerAssets {
    static ASSETS: std::sync::OnceLock<ViewerAssets> = std::sync::OnceLock::new();
    ASSETS.get_or_init(|| ViewerAssets { bundle: std::sync::Mutex::new(None), libraries: std::sync::Mutex::new(None) })
}

fn load_viewer_bundle() -> Result<Arc<aiden_browser::ui_state::LoadedVisualViewerBundle>, String> {
    let mut slot = viewer_assets().bundle.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(bundle) = slot.as_ref() {
        return Ok(Arc::clone(bundle));
    }
    let loaded = aiden_browser::ui_state::load_visual_viewer_bundle_in(
        &aiden_browser::ui_state::visual_viewer_bundle_directory(),
    )
    .map_err(|err| err.to_string())?;
    let loaded = Arc::new(loaded);
    *slot = Some(Arc::clone(&loaded));
    Ok(loaded)
}

fn load_viewer_libraries() -> Result<Arc<std::collections::BTreeMap<String, String>>, String> {
    let mut slot = viewer_assets().libraries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(libraries) = slot.as_ref() {
        return Ok(Arc::clone(libraries));
    }
    let loaded = Arc::new(aiden_browser::ui_state::load_visual_viewer_libraries()?);
    *slot = Some(Arc::clone(&loaded));
    Ok(loaded)
}

/// `visualViewerInstalled()`: whether this build ships the phone viewer page.
pub fn visual_viewer_installed() -> bool {
    aiden_browser::ui_state::visual_viewer_installed_in(&aiden_browser::ui_state::visual_viewer_bundle_directory())
}

/// `buildVisualViewerDocument(source, appearance, await loadVisualViewerBundle(),
/// await loadVisualViewerLibraries())`: the self-contained sandboxed viewer document with the
/// built viewer page and the vendored host libraries inlined.
pub fn build_default_visual_viewer_document(
    source: &VisualViewerSource,
    appearance: &VisualViewerAppearance,
) -> HostResult<String> {
    let bundle = load_viewer_bundle().map_err(HostError::msg)?;
    let libraries = load_viewer_libraries().map_err(HostError::msg)?;
    build_visual_viewer_document_with(source, appearance, &bundle.as_bundle(), &libraries)
}

/// [`build_default_visual_viewer_document`] with an explicit bundle and libraries.
pub fn build_visual_viewer_document_with(
    source: &VisualViewerSource,
    appearance: &VisualViewerAppearance,
    bundle: &aiden_browser::ui_state::VisualViewerBundle<'_>,
    libraries: &std::collections::BTreeMap<String, String>,
) -> HostResult<String> {
    let app_appearance = aiden_browser::ui_state::VisualViewerAppearance {
        scheme: appearance.scheme.clone(),
        preset: appearance.preset.clone(),
    };
    let doc_result = match source {
        VisualViewerSource::Ui { title, visual, attachments, layout } => {
            let visual_json = serde_json::to_value(visual).unwrap_or(serde_json::Value::Null);
            let att_json: Vec<serde_json::Value> = attachments
                .iter()
                .map(|(id, mime, data)| serde_json::json!({ "id": id, "mimeType": mime, "data": data }))
                .collect();
            let src = aiden_browser::ui_state::VisualViewerSource::Ui {
                title,
                visual: visual_json,
                attachments: att_json,
                layout: layout.as_deref(),
            };
            aiden_browser::ui_state::build_visual_viewer_document(&src, &app_appearance, bundle, libraries)
        }
        VisualViewerSource::Html { title, html, layout } => {
            let src = aiden_browser::ui_state::VisualViewerSource::Html { title, html, layout: layout.as_deref() };
            aiden_browser::ui_state::build_visual_viewer_document(&src, &app_appearance, bundle, libraries)
        }
    };
    doc_result.map_err(|err| {
        if err.contains("too large") {
            HostError::service(ErrorCode::PayloadTooLarge, err, 413)
        } else {
            HostError::service(ErrorCode::InvalidRequest, err, 400)
        }
    })
}

/// Callback that lists one workspace's saved artifacts with their last good snapshots.
pub type WorkspaceArtifactListFn =
    Arc<dyn Fn(String) -> BoxFut<'static, HostResult<Vec<WorkspaceArtifactView>>> + Send + Sync>;

/// Callback that builds the self-contained viewer document for one page snapshot.
pub type WorkspaceArtifactRenderFn =
    Arc<dyn Fn(VisualViewerSource, VisualViewerAppearance) -> BoxFut<'static, HostResult<String>> + Send + Sync>;

#[derive(Debug, Clone)]
struct SummaryRow {
    id: String,
    title: String,
    updated_at: String,
}

fn summary_of(view: &WorkspaceArtifactView) -> Option<SummaryRow> {
    let artifact = &view.artifact;
    let title = &artifact.visual.title;
    if !is_aiden_remote_workspace_artifact_id(&artifact.id) || title.is_empty() {
        return None;
    }
    if title.chars().count() > AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS {
        return None;
    }
    let updated_at = i64::try_from(artifact.updated_at).ok().and_then(aiden_remote_proto::time::iso_millis)?;
    Some(SummaryRow { id: artifact.id.clone(), title: title.clone(), updated_at })
}

/// `AidenRemoteWorkspaceArtifactService` (`main/services/aiden-remote-workspace-artifacts.ts`).
pub struct AidenRemoteWorkspaceArtifactService {
    list_fn: WorkspaceArtifactListFn,
    render_fn: Option<WorkspaceArtifactRenderFn>,
}

impl AidenRemoteWorkspaceArtifactService {
    /// Creates the service from list and optional render callbacks.
    pub fn new(list_fn: WorkspaceArtifactListFn, render_fn: Option<WorkspaceArtifactRenderFn>) -> Self {
        Self { list_fn, render_fn }
    }

    /// Creates the service backed by a real [`WorkspaceArtifactStore`], using the built-in
    /// sandboxed snapshot renderer when `render_fn` is `None` and the viewer is installed.
    pub fn from_store(store: Arc<WorkspaceArtifactStore>, render_fn: Option<WorkspaceArtifactRenderFn>) -> Self {
        let list_fn: WorkspaceArtifactListFn = Arc::new(move |workspace_id| {
            let store = Arc::clone(&store);
            Box::pin(async move { store.list(&workspace_id).await.map_err(|e| HostError::msg(e.to_string())) })
        });
        // TS wires `render` only when `visualViewerInstalled()`: without the built viewer the
        // document route answers 404 rather than serving a page with nothing to draw it.
        let render_fn = render_fn.or_else(|| {
            visual_viewer_installed().then(|| {
                let render: WorkspaceArtifactRenderFn = Arc::new(|source, appearance| {
                    Box::pin(async move { build_default_visual_viewer_document(&source, &appearance) })
                });
                render
            })
        });
        Self { list_fn, render_fn }
    }

    /// Whether `GET .../artifacts/{artifactId}/document` can render on this host.
    pub fn supports_documents(&self) -> bool {
        self.render_fn.is_some()
    }

    /// Newest first, capped; a page the contract cannot carry is left out.
    pub async fn list(&self, workspace_id: &str) -> HostResult<Value> {
        let views = (self.list_fn)(workspace_id.to_owned()).await?;
        let mut summaries: Vec<SummaryRow> = views.iter().filter_map(summary_of).collect();
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
        let truncated = summaries.len() > AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX;
        summaries.truncate(AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX);
        let artifacts: Vec<Value> = summaries
            .into_iter()
            .map(|row| {
                let mut o = Object::new();
                o.insert("id", row.id.into());
                o.insert("title", row.title.into());
                o.insert("kind", "page".into());
                o.insert("updatedAt", row.updated_at.into());
                Value::Object(o)
            })
            .collect();
        let mut out = Object::new();
        out.insert("artifacts", Value::Array(artifacts));
        if truncated {
            out.insert("truncated", Value::Bool(true));
        }
        Ok(Value::Object(out))
    }

    /// One page as a read-only snapshot: the saved visual with each source's last good data bound
    /// in, exactly as the Artifacts tab draws it before a refresh.
    pub async fn document(
        &self,
        workspace_id: &str,
        artifact_id: &str,
        appearance: VisualViewerAppearance,
    ) -> HostResult<String> {
        let Some(render) = self.render_fn.as_ref() else {
            return Err(HostError::service(ErrorCode::NotFound, "This endpoint is unavailable.", 404));
        };
        if !is_aiden_remote_workspace_artifact_id(artifact_id) {
            return Err(HostError::service(ErrorCode::InvalidRequest, "The artifact identifier is invalid.", 400));
        }
        let unavailable = || HostError::service(ErrorCode::NotFound, "This artifact is unavailable.", 404);
        let views = (self.list_fn)(workspace_id.to_owned()).await?;
        let view = views.iter().find(|candidate| candidate.artifact.id == artifact_id).ok_or_else(unavailable)?;
        if summary_of(view).is_none() {
            return Err(unavailable());
        }
        let data_json =
            workspace_artifact_data_json(&view.artifact.visual, &view.artifact.sources, view.snapshot.as_ref());
        let mut page = view.artifact.visual.clone();
        page.data_json = data_json;
        let layout = if page.layout.as_deref() == Some("wide") { Some("wide".to_owned()) } else { None };
        let source = VisualViewerSource::Ui {
            title: page.title.clone(),
            visual: Box::new(page),
            attachments: Vec::new(),
            layout,
        };
        match render(source, appearance).await {
            Ok(doc) => Ok(doc),
            Err(HostError::Service(service)) => Err(HostError::Service(service)),
            Err(_) => Err(unavailable()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_offered_only_with_the_built_viewer_and_inline_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(WorkspaceArtifactStore::new(aiden_artifacts::store::WorkspaceArtifactStoreOptions::new(
            dir.path().to_path_buf(),
        )));
        let service = AidenRemoteWorkspaceArtifactService::from_store(store, None);
        let installed = visual_viewer_installed();
        assert_eq!(service.supports_documents(), installed);
        if !installed {
            return;
        }
        let bundle = aiden_browser::ui_state::load_visual_viewer_bundle_in(
            &aiden_browser::ui_state::visual_viewer_bundle_directory(),
        )
        .expect("viewer bundle");
        let document = build_default_visual_viewer_document(
            &VisualViewerSource::Html {
                title: "Bars".to_owned(),
                html: "<script>new Chart()</script>".to_owned(),
                layout: None,
            },
            &VisualViewerAppearance { scheme: "dark".to_owned(), preset: "aiden".to_owned() },
        )
        .expect("document");
        assert!(document.contains(&format!("<script>\n{}\n</script>", bundle.script)));
        assert!(document.contains(&format!("<style>\n{}\n</style>", bundle.style)));
        // The guest names Chart, so the vendored Chart.js is inlined into its srcdoc payload.
        let chart = aiden_browser::ui_state::load_visual_viewer_libraries().expect("libraries")["chart.js"].clone();
        assert!(chart.len() > 1000);
        assert!(document.len() > bundle.script.len() + chart.len() / 2);
    }
}

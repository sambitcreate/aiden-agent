//! Starter `DESIGN.md` generator from style files and optional live CSS variables (R8, S37, S240)
//! (`main/services/design-canvas/design-md/draft.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use aiden_design_core::design_tokens::AppCssVar;
use indexmap::IndexMap;

use crate::design_md::live_tokens::{live_token_snapshot, merge_draft_snapshots};
use crate::design_md::style_scan::find_workspace_design_system;
use crate::design_md::support::{
    CancellationToken, confined_root, is_safe_workspace_relative_path, resolve_path_lexical,
};
use crate::design_md::yaml::{YamlValue, stringify_yaml};

/// Maximum size of a drafted `DESIGN.md` (32 KiB).
pub const DESIGN_MD_DRAFT_MAX_BYTES: usize = 32 * 1024;
const NO_EVIDENCE: &str = "No evidence in the app's styles yet.";

/// One colour entry in a [`DesignTokenSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotColor {
    /// Raw token name, or `None` for a bare colour.
    pub name: Option<String>,
    /// Light (or default) colour value.
    pub value: String,
    /// Optional dark colour value.
    pub dark: Option<String>,
}

/// One font entry in a [`DesignTokenSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotFont {
    /// Raw role/variable name, or `None`.
    pub name: Option<String>,
    /// Font family name.
    pub family: String,
}

/// One named length entry (`rounded` or `spacing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotNamedValue {
    /// Token name.
    pub name: String,
    /// Dimension value (e.g. `8px`).
    pub value: String,
}

/// Input snapshot to [`draft_design_md`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignTokenSnapshot {
    /// Optional design system name (defaults to `"Design system"`).
    pub name: Option<String>,
    /// Colour entries.
    pub colors: Vec<SnapshotColor>,
    /// Font entries.
    pub fonts: Vec<SnapshotFont>,
    /// Optional corner radii.
    pub rounded: Option<Vec<SnapshotNamedValue>>,
    /// Optional spacing values.
    pub spacing: Option<Vec<SnapshotNamedValue>>,
}

/// Live CSS variable probe result (`{ vars, rootFontSize }`).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveVarsPayload {
    /// Root CSS custom properties.
    pub vars: Vec<AppCssVar>,
    /// Computed root font size in px.
    pub root_font_size: f64,
}

/// Async provider for live CSS variables (`DesignMdLiveSource`).
pub type DesignMdLiveSource =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<LiveVarsPayload>, String>> + Send>> + Send + Sync>;

/// Result of [`design_md_draft_result_for`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignMdDraftResult {
    /// Drafted `DESIGN.md` markdown.
    pub content: String,
    /// Number of colours found in style files.
    pub colors: usize,
    /// Number of fonts found in style files.
    pub fonts: usize,
    /// Workspace-relative source style file paths.
    pub sources: Vec<String>,
}

/// Errors from draft generation on disk.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DraftError {
    /// Human-readable error message.
    pub message: String,
}

impl DraftError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

/// Normalize a raw token name (`--Primary`, `$primary`, `Brand Blue!` -> `primary`, `brand-blue`).
pub fn draft_token_name(raw: Option<&str>) -> String {
    let lower = raw.unwrap_or("").to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut last_dash = false;
    for ch in lower.chars() {
        let is_ok = ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-';
        if is_ok {
            if ch == '-' {
                if !last_dash {
                    out.push('-');
                    last_dash = true;
                }
            } else {
                out.push(ch);
                last_dash = false;
            }
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn unique_names(raw: &[Option<&str>], fallback: &str, strip_prefix: Option<&str>) -> Vec<String> {
    let mut used = HashSet::new();
    let mut nameless = 0usize;
    raw.iter()
        .map(|&value| {
            let mut base = draft_token_name(value);
            if let Some(prefix) = strip_prefix
                && let Some(stripped) = base.strip_prefix(prefix)
                && !stripped.is_empty()
            {
                base = stripped.to_owned();
            }
            if base.is_empty() {
                loop {
                    nameless += 1;
                    let candidate = format!("{fallback}-{nameless}");
                    if !used.contains(&candidate) {
                        base = candidate;
                        break;
                    }
                }
            }
            let mut name = base.clone();
            let mut suffix = 2usize;
            while used.contains(&name) {
                name = format!("{base}-{suffix}");
                suffix += 1;
            }
            used.insert(name.clone());
            name
        })
        .collect()
}

fn render(snapshot: &DesignTokenSnapshot) -> String {
    let mut front: IndexMap<String, YamlValue> = IndexMap::new();
    front.insert(
        "name".to_owned(),
        YamlValue::String(snapshot.name.clone().unwrap_or_else(|| "Design system".to_owned())),
    );

    if !snapshot.colors.is_empty() {
        let raw_names: Vec<Option<&str>> = snapshot.colors.iter().map(|c| c.name.as_deref()).collect();
        let names = unique_names(&raw_names, "color", None);
        let mut colors: IndexMap<String, YamlValue> = IndexMap::new();
        let mut dark: IndexMap<String, YamlValue> = IndexMap::new();
        for (idx, color) in snapshot.colors.iter().enumerate() {
            colors.insert(names[idx].clone(), YamlValue::String(color.value.clone()));
            if let Some(ref d) = color.dark {
                dark.insert(names[idx].clone(), YamlValue::String(d.clone()));
            }
        }
        if !dark.is_empty() {
            colors.insert("dark".to_owned(), YamlValue::Map(dark));
        }
        front.insert("colors".to_owned(), YamlValue::Map(colors));
    }

    if !snapshot.fonts.is_empty() {
        let raw_names: Vec<Option<&str>> = snapshot.fonts.iter().map(|f| f.name.as_deref()).collect();
        let names = unique_names(&raw_names, "font", Some("font-"));
        let mut typography: IndexMap<String, YamlValue> = IndexMap::new();
        for (idx, font) in snapshot.fonts.iter().enumerate() {
            let mut entry = IndexMap::new();
            entry.insert("fontFamily".to_owned(), YamlValue::String(font.family.clone()));
            typography.insert(names[idx].clone(), YamlValue::Map(entry));
        }
        front.insert("typography".to_owned(), YamlValue::Map(typography));
    }

    for (group, entries) in [("rounded", snapshot.rounded.as_deref()), ("spacing", snapshot.spacing.as_deref())] {
        let Some(entries) = entries else { continue };
        if entries.is_empty() {
            continue;
        }
        let raw_names: Vec<Option<&str>> = entries.iter().map(|e| Some(e.name.as_str())).collect();
        let names = unique_names(&raw_names, group, None);
        let mut map: IndexMap<String, YamlValue> = IndexMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            map.insert(names[idx].clone(), YamlValue::String(entry.value.clone()));
        }
        front.insert(group.to_owned(), YamlValue::Map(map));
    }

    let mut omitted = Vec::new();
    for group in ["colors", "typography", "rounded", "spacing", "components"] {
        if !front.contains_key(group) {
            let mut entry = IndexMap::new();
            entry.insert("section".to_owned(), YamlValue::String(group.to_owned()));
            entry.insert("reason".to_owned(), YamlValue::String(NO_EVIDENCE.to_owned()));
            omitted.push(YamlValue::Map(entry));
        }
    }
    if !omitted.is_empty() {
        front.insert("omitted".to_owned(), YamlValue::Seq(omitted));
    }

    let yaml = stringify_yaml(&YamlValue::Map(front));

    let has_colors = !snapshot.colors.is_empty();
    let has_fonts = !snapshot.fonts.is_empty();
    let has_spacing = snapshot.spacing.as_ref().is_some_and(|s| !s.is_empty());
    let has_rounded = snapshot.rounded.as_ref().is_some_and(|r| !r.is_empty());

    let sections: [(&str, &str, bool); 8] = [
        ("Overview", "Drafted from the app's own styles. Describe the product's look and feel here.", true),
        ("Colors", "Describe when to use each colour.", has_colors),
        ("Typography", "Describe what each typeface is for.", has_fonts),
        ("Layout", "Describe the spacing scale and grid.", has_spacing),
        ("Elevation & Depth", "", false),
        ("Shapes", "Describe the corner radii.", has_rounded),
        ("Components", "", false),
        ("Do's and Don'ts", "", false),
    ];

    let body = sections
        .iter()
        .filter(|&&(_, _, show)| show)
        .map(|&(heading, placeholder, _)| format!("## {heading}\n\n{placeholder}\n"))
        .collect::<Vec<_>>()
        .join("\n");

    format!("---\n{yaml}---\n\n{body}")
}

/// R8: generate a starter `DESIGN.md` bounded to 32 KiB (dropping colours from the end to fit). Pure.
pub fn draft_design_md(snapshot: &DesignTokenSnapshot) -> String {
    let mut working = snapshot.clone();
    let mut draft = render(&working);
    while draft.len() > DESIGN_MD_DRAFT_MAX_BYTES && !working.colors.is_empty() {
        let over = draft.len() - DESIGN_MD_DRAFT_MAX_BYTES;
        let per_color = (draft.len() / working.colors.len().max(1)).max(1);
        let drop = (over / per_color / 2).max(1);
        let keep = working.colors.len().saturating_sub(drop);
        working.colors.truncate(keep);
        draft = render(&working);
    }
    draft
}

/// Draft a `DESIGN.md` from `app_root`'s own style files plus optional live CSS variables.
pub async fn design_md_draft_for(
    workspace_root: &Path,
    app_root: &str,
    signal: Option<&CancellationToken>,
    live: Option<DesignMdLiveSource>,
) -> Result<String, DraftError> {
    if !is_safe_workspace_relative_path(app_root, None) {
        return Err(DraftError::new("The app root isn't a safe workspace path."));
    }
    let resolved_ws = resolve_path_lexical(workspace_root);
    let folder = if app_root == "." {
        resolved_ws
    } else {
        let mut p = resolved_ws;
        for seg in app_root.split('/') {
            p.push(seg);
        }
        p
    };

    let (detected_res, live_res) = tokio::join!(find_workspace_design_system(&folder, signal), async {
        match live {
            Some(cb) => match cb().await {
                Ok(v) => Ok(v),
                Err(e) => {
                    if signal.is_some_and(CancellationToken::is_aborted) {
                        Err(e)
                    } else {
                        Ok(None)
                    }
                }
            },
            None => Ok(None),
        }
    });

    let detected = detected_res.map_err(|e| DraftError::new(e.message))?;
    let live_vars = live_res.map_err(DraftError::new)?;

    let files = DesignTokenSnapshot {
        name: None,
        colors: detected
            .colors
            .into_iter()
            .map(|c| SnapshotColor { name: c.name, value: c.value, dark: c.dark })
            .collect(),
        fonts: detected.fonts.into_iter().map(|f| SnapshotFont { name: f.name, family: f.family }).collect(),
        rounded: None,
        spacing: None,
    };
    let live_snapshot = live_vars.map(|lv| live_token_snapshot(&lv.vars, lv.root_font_size));
    Ok(draft_design_md(&merge_draft_snapshots(&files, live_snapshot.as_ref())))
}

/// Draft a `DESIGN.md` for a design app from a confined `source` folder (`designMdDraftResultFor`).
pub async fn design_md_draft_result_for(
    workspace_root: &Path,
    source: &str,
    signal: Option<&CancellationToken>,
) -> Result<DesignMdDraftResult, DraftError> {
    if !is_safe_workspace_relative_path(source, None) {
        return Err(DraftError::new("The source folder isn't a safe workspace path."));
    }
    let ws = workspace_root.to_path_buf();
    let src = source.to_owned();
    let Some(folder) = tokio::task::spawn_blocking(move || confined_root(&ws, &src)).await.ok().flatten() else {
        return Err(DraftError::new("The source folder isn't a folder inside the workspace."));
    };
    let detected = find_workspace_design_system(&folder, signal).await.map_err(|e| DraftError::new(e.message))?;
    let colors_count = detected.colors.len();
    let fonts_count = detected.fonts.len();
    let sources: Vec<String> = detected
        .sources
        .into_iter()
        .map(|file| if source == "." { file } else { format!("{source}/{file}") })
        .collect();
    let content = draft_design_md(&DesignTokenSnapshot {
        name: None,
        colors: detected
            .colors
            .into_iter()
            .map(|c| SnapshotColor { name: c.name, value: c.value, dark: c.dark })
            .collect(),
        fonts: detected.fonts.into_iter().map(|f| SnapshotFont { name: f.name, family: f.family }).collect(),
        rounded: None,
        spacing: None,
    });
    Ok(DesignMdDraftResult { content, colors: colors_count, fonts: fonts_count, sources })
}

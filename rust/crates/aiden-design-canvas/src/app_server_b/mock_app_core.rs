//! Pure rules for design apps (`main/services/design-canvas/app-server/mock-app-core.ts`).

use std::collections::{HashMap, HashSet};

use aiden_design_core::design_app::MockRefusal;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::canvas_config::CanvasConfigInspection;
use super::routes_core::{TsToken, TsTokenKind};
use super::server_core::{
    AppKind, AppReason, DesktopShell, DetectedApp, PackageJson, WebAppDetection, WorkspacePatterns,
    matches_workspace_pattern, parse_workspace_pattern,
};

/// Allowed design app folders, in order. Never `design/`.
pub const MOCK_FOLDERS: [&str; 9] = [
    "design-app",
    "design-app-2",
    "design-app-3",
    "design-app-4",
    "design-app-5",
    "design-app-6",
    "design-app-7",
    "design-app-8",
    "design-app-9",
];

/// Whether `root` is one of [`MOCK_FOLDERS`].
pub fn is_mock_folder(root: &str) -> bool {
    MOCK_FOLDERS.contains(&root)
}

/// State of a candidate design app folder on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MockFolderState {
    /// Folder does not exist.
    Missing,
    /// Folder is an existing design app (`aiden.designApp === 1`).
    Mock,
    /// Folder exists and is not a design app, or is a file/symlink/unreadable.
    Taken,
}

/// Whether `package.json` carries `"aiden": { "designApp": 1 }` exactly.
pub fn is_mock_package(pkg: Option<&PackageJson>) -> bool {
    let Some(pkg) = pkg else { return false };
    let Some(Value::Object(aiden)) = pkg.get("aiden") else { return false };
    matches!(aiden.get("designApp"), Some(Value::Number(n)) if n.as_u64() == Some(1) && !n.is_f64())
}

/// Whether workspace patterns would absorb `folder` into the person's workspace install.
pub fn mock_folder_covered(folder: &str, patterns: &WorkspacePatterns) -> bool {
    if patterns.exclude.iter().any(|ex| ex == folder) {
        return false;
    }
    patterns.include.iter().any(|pattern| {
        pattern.starts_with('*')
            || parse_workspace_pattern(pattern).is_none()
            || matches_workspace_pattern(folder, pattern)
    })
}

/// Kind of scaffolded design app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignMockKind {
    /// Starter React design app.
    Starter,
    /// Design app mocking an existing non-web React app.
    ReactNonweb,
}

/// What design mode can offer for a workspace (S103).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "offer", rename_all = "kebab-case")]
pub enum DesignMockOffer {
    /// Offer a starter design app.
    Starter {
        /// Target folder (`design-app`, etc.).
        folder: String,
    },
    /// Offer a React mock for a non-web React app.
    ReactNonweb {
        /// Target folder.
        folder: String,
        /// Source app root.
        source: String,
        /// Optional desktop shell.
        #[serde(skip_serializing_if = "Option::is_none")]
        shell: Option<DesktopShell>,
        /// True for React Native / Expo.
        #[serde(default, rename = "reactNative", skip_serializing_if = "std::ops::Not::not")]
        react_native: bool,
    },
    /// Existing design app already present.
    Existing {
        /// Existing folder name.
        folder: String,
    },
    /// Cannot offer a design app.
    Refused {
        /// Reason for refusal.
        why: MockRefusal,
        /// Optional target folder (for `in-workspaces`).
        #[serde(skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
}

const REFUSING_REASONS: &[(AppReason, MockRefusal)] = &[
    (AppReason::WorkspaceRunner, MockRefusal::WorkspaceRunner),
    (AppReason::UnknownFramework, MockRefusal::UnknownFramework),
    (AppReason::NoDevScript, MockRefusal::NoDevScript),
    (AppReason::InvalidPackageJson, MockRefusal::InvalidPackageJson),
];

fn root_depth(root: &str) -> usize {
    if root == "." { 0 } else { root.split('/').count() }
}

/// Decide what design mode can offer for a workspace (S103).
pub fn mock_offer(
    detection: &WebAppDetection,
    config: Option<&CanvasConfigInspection>,
    folders: &HashMap<String, MockFolderState>,
    patterns: &WorkspacePatterns,
    permission: &str,
) -> DesignMockOffer {
    if detection.truncated {
        return DesignMockOffer::Refused { why: MockRefusal::Truncated, folder: None };
    }
    if detection.apps.iter().any(|c| c.kind == AppKind::Web && !(c.mock == Some(true) && is_mock_folder(&c.root))) {
        return DesignMockOffer::Refused { why: MockRefusal::HasWebApp, folder: None };
    }
    if let Some(CanvasConfigInspection::Ok { config: cfg, .. }) = config
        && cfg.apps.iter().any(|entry| {
            !is_mock_folder(&entry.root)
                && (entry.script.is_some() || entry.url.is_some() || entry.url_refused == Some(true))
        })
    {
        return DesignMockOffer::Refused { why: MockRefusal::HasWebApp, folder: None };
    }
    if let Some(&existing) = MOCK_FOLDERS.iter().find(|&&f| folders.get(f) == Some(&MockFolderState::Mock)) {
        return DesignMockOffer::Existing { folder: existing.to_owned() };
    }
    if permission != "write" {
        return DesignMockOffer::Refused { why: MockRefusal::ReadOnly, folder: None };
    }
    let others: Vec<&DetectedApp> = detection.apps.iter().filter(|c| !is_mock_folder(&c.root)).collect();
    for &(reason, refusal) in REFUSING_REASONS {
        if others.iter().any(|c| c.reason == reason) {
            return DesignMockOffer::Refused { why: refusal, folder: None };
        }
    }
    if matches!(config, Some(CanvasConfigInspection::UnsupportedVersion { .. })) {
        return DesignMockOffer::Refused { why: MockRefusal::UnsupportedConfig, folder: None };
    }
    let Some(&folder) = MOCK_FOLDERS.iter().find(|&&f| folders.get(f) == Some(&MockFolderState::Missing)) else {
        return DesignMockOffer::Refused { why: MockRefusal::NoFreeFolder, folder: None };
    };
    if mock_folder_covered(folder, patterns) {
        return DesignMockOffer::Refused { why: MockRefusal::InWorkspaces, folder: Some(folder.to_owned()) };
    }
    let mut sources: Vec<&DetectedApp> = others.into_iter().filter(|c| c.kind == AppKind::ReactNonweb).collect();
    sources.sort_by(|a, b| root_depth(&a.root).cmp(&root_depth(&b.root)).then_with(|| a.root.cmp(&b.root)));
    if let Some(source) = sources.first() {
        return DesignMockOffer::ReactNonweb {
            folder: folder.to_owned(),
            source: source.root.clone(),
            shell: source.desktop_shell,
            react_native: source.reason == AppReason::ReactNative,
        };
    }
    DesignMockOffer::Starter { folder: folder.to_owned() }
}

// ---- aiden.mock.json first pass (S109) ----

/// UI folders to try, relative to the source root, in order.
pub const UI_ROOT_CANDIDATES: [&str; 6] = ["src/renderer", "renderer", "app/renderer", "src/web", "src/ui", "src"];

fn join_rel(base: &str, rel: &str) -> String {
    if base == "." { rel.to_owned() } else { format!("{base}/{rel}") }
}

/// Whether an alias may not name this workspace-relative folder.
pub fn alias_target_refused(rel_path: &str) -> bool {
    let segments: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    if segments.is_empty() {
        return true;
    }
    if segments.iter().any(|s| *s == ".." || s.starts_with('.') || s.eq_ignore_ascii_case("node_modules")) {
        return true;
    }
    if is_protected_credential_path(rel_path, ProtectedPathFinalKind::Directory) {
        return true;
    }
    for end in 1..segments.len() {
        let prefix = segments[..end].join("/");
        if is_protected_credential_path(&prefix, ProtectedPathFinalKind::Directory) {
            return true;
        }
    }
    false
}

/// Whether a string fails the template's workspace-relative path shape rule.
pub fn alias_path_shape_refused(value: Option<&str>) -> bool {
    let Some(s) = value else { return true };
    let len = aiden_core::utf16_len(s);
    if len == 0 || len > 512 {
        return true;
    }
    let bytes = s.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if s.contains('\\') || s.starts_with('/') || has_drive {
        return true;
    }
    s.split('/').any(|seg| seg.is_empty() || seg == "..")
}

/// First UI candidate with JSX that an alias may name.
pub fn guess_ui_root(source_rel: &str, folder_has_jsx: &HashMap<String, bool>) -> Option<String> {
    for candidate in UI_ROOT_CANDIDATES {
        let rel = join_rel(source_rel, candidate);
        if folder_has_jsx.get(&rel) == Some(&true) && !alias_target_refused(&rel) {
            return Some(rel);
        }
    }
    None
}

const MAX_GLOBALS: usize = 20;
const RESERVED_GLOBALS: &[&str] = &[
    "window",
    "document",
    "globalThis",
    "self",
    "location",
    "history",
    "navigator",
    "__proto__",
    "constructor",
    "prototype",
    "eval",
];

/// Whether `name` is a valid JS identifier (up to 64 ASCII chars) not in `RESERVED_GLOBALS`.
pub fn is_stubbable_global(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_' || bytes[0] == b'$') {
        return false;
    }
    if !bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$') {
        return false;
    }
    !RESERVED_GLOBALS.contains(&name)
}

/// First string argument of each `exposeInMainWorld(...)` call.
pub fn exposed_globals(tokens: &[TsToken]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for idx in 0..tokens.len().saturating_sub(2) {
        if out.len() >= MAX_GLOBALS {
            break;
        }
        let tok = &tokens[idx];
        if tok.kind != TsTokenKind::Id || tok.value != "exposeInMainWorld" {
            continue;
        }
        let open = &tokens[idx + 1];
        let name = &tokens[idx + 2];
        if open.kind != TsTokenKind::Punct || open.value != "(" || name.kind != TsTokenKind::Str {
            continue;
        }
        if let Some(after) = tokens.get(idx + 3)
            && !(after.kind == TsTokenKind::Punct && (after.value == "," || after.value == ")"))
        {
            continue;
        }
        if is_stubbable_global(&name.value) && seen.insert(name.value.clone()) {
            out.push(name.value.clone());
        }
    }
    out
}

/// `aiden.mock.json` file schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockConfigFile {
    /// Always 1.
    pub version: u64,
    /// `"starter"` or `"react-nonweb"`.
    pub kind: DesignMockKind,
    /// Source root or `None`.
    pub source: Option<String>,
    /// Workspace-relative aliases (`@app` -> `src/renderer`).
    pub aliases: IndexMap<String, String>,
    /// Package stub mappings (`electron` -> `src/stubs/electron.ts`).
    pub stubs: IndexMap<String, String>,
    /// Window globals exposed by preload.
    pub globals: Vec<String>,
}

/// Input to [`mock_config`].
#[derive(Debug, Clone)]
pub struct MockConfigInput<'a> {
    /// Mock kind.
    pub kind: DesignMockKind,
    /// Source root, if any.
    pub source: Option<&'a str>,
    /// Resolved UI root alias target, if any.
    pub ui_root: Option<&'a str>,
    /// Optional desktop shell.
    pub shell: Option<DesktopShell>,
    /// Candidate preload globals.
    pub globals: &'a [String],
}

/// Build `aiden.mock.json` as main first writes it.
pub fn mock_config(input: MockConfigInput<'_>) -> MockConfigFile {
    let mut aliases = IndexMap::new();
    if let Some(ui) = input.ui_root {
        aliases.insert("@app".to_owned(), ui.to_owned());
    }
    let mut stubs = IndexMap::new();
    match input.shell {
        Some(DesktopShell::Electron) => {
            stubs.insert("electron".to_owned(), "src/stubs/electron.ts".to_owned());
            stubs.insert("@electron/remote".to_owned(), "src/stubs/electron.ts".to_owned());
        }
        Some(DesktopShell::Tauri) => {
            stubs.insert("@tauri-apps/api".to_owned(), "src/stubs/tauri.ts".to_owned());
        }
        None => {}
    }
    let mut globals = Vec::new();
    let mut seen = HashSet::new();
    for name in input.globals {
        if globals.len() >= MAX_GLOBALS {
            break;
        }
        if is_stubbable_global(name) && seen.insert(name.clone()) {
            globals.push(name.clone());
        }
    }
    MockConfigFile { version: 1, kind: input.kind, source: input.source.map(str::to_owned), aliases, stubs, globals }
}

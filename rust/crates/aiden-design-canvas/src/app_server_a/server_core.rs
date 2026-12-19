//! Shared pure rules from `app-server-core.ts`, `mock-app-core.ts`,
//! `agent-command-environment.ts`, `node-toolchain.ts`, and POSIX path utilities
//! used across the `app_server_a` modules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use aiden_design_core::design_app::{FrameworkId, PackageManagerName};
use indexmap::{IndexMap, IndexSet};
use saphyr_parser::{Event, Parser, ScalarStyle, Tag};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Maximum length of a command string (`MAX_JOB_COMMAND_CHARS` from `background-jobs.ts`).
pub const MAX_JOB_COMMAND_CHARS: usize = 4_000;

/// Environment variable marker placed on background jobs (`BACKGROUND_JOB_MARKER`).
pub const BACKGROUND_JOB_MARKER: &str = "AIDEN_BACKGROUND_JOB";

/// Where a design app may go, in order (S104). Never `design/`.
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

/// Whether `root` is one of the reserved `design-app` folder names.
pub fn is_mock_folder(root: &str) -> bool {
    MOCK_FOLDERS.contains(&root)
}

/// A parsed `package.json`: a plain JSON object.
pub type PackageJson = Map<String, Value>;

/// A `package.json` carries the design app marker: `"aiden": {"designApp": 1}`, exactly.
pub fn is_mock_package(pkg: Option<&PackageJson>) -> bool {
    let Some(pkg) = pkg else {
        return false;
    };
    let Some(aiden) = pkg.get("aiden").and_then(Value::as_object) else {
        return false;
    };
    match aiden.get("designApp") {
        Some(Value::Number(n)) => n.as_i64() == Some(1) || n.as_u64() == Some(1) || n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// Classification kind of a candidate package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppKind {
    /// Supported web app.
    Web,
    /// Non-web React app (Electron, Tauri, React Native, library).
    ReactNonweb,
    /// Not a web or React app.
    None,
}

/// Classification reason for a candidate package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppReason {
    /// Valid web app with dev script.
    Ok,
    /// Desktop shell (Electron/Tauri).
    Desktop,
    /// Workspace runner (turbo/nx/lerna/etc.).
    WorkspaceRunner,
    /// React Native or Expo.
    ReactNative,
    /// Known framework but no dev/start/serve script.
    NoDevScript,
    /// Has dev script but unknown framework.
    UnknownFramework,
    /// No web framework detected.
    NoWebFramework,
    /// Missing/unreadable/invalid JSON `package.json`.
    InvalidPackageJson,
    /// Found by Deno markers alone.
    NoPackageJson,
}

/// Desktop shell marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopShell {
    /// Electron.
    Electron,
    /// Tauri.
    Tauri,
}

/// How the package manager was decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackageManagerSource {
    /// `packageManager` field in `package.json`.
    #[serde(rename = "packageManager")]
    PackageManager,
    /// Lockfile in install root.
    Lockfile,
    /// Install marker in `node_modules` settled a conflict.
    Installed,
    /// `pnpm-workspace.yaml` in install root.
    WorkspaceFile,
    /// Lockfile or workspace file in an enclosing repo root.
    Enclosing,
    /// Default fallback.
    None,
}

/// Yarn major flavour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YarnFlavour {
    /// Yarn 1.x.
    Classic,
    /// Yarn 2+.
    Berry,
}

/// Package manager decision for an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManagerInfo {
    /// `None` on an unresolved conflict or an unsupported manager.
    pub name: Option<PackageManagerName>,
    /// Signal source.
    pub source: PackageManagerSource,
    /// Chosen lockfile name, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lockfile: Option<String>,
    /// 0 inside the workspace; 1+ for a signal from an enclosing folder.
    pub lockfile_levels_up: usize,
    /// Conflicting managers, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Vec<PackageManagerName>>,
    /// The `packageManager` field's manager when part of a conflict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<PackageManagerName>,
    /// Unsupported manager name (`"deno"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
    /// Yarn classic vs berry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yarn: Option<YarnFlavour>,
}

/// One detected app candidate in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedApp {
    /// POSIX relative path (`"."` or `"apps/web"`).
    pub root: String,
    /// Sanitized package name, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Classification kind.
    pub kind: AppKind,
    /// Classification reason.
    pub reason: AppReason,
    /// Desktop shell, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_shell: Option<DesktopShell>,
    /// Detected framework, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<FrameworkId>,
    /// Selected dev script name, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Safe script names, at most 50.
    pub scripts: Vec<String>,
    /// Whether `react` or `react-dom` is in dependencies.
    pub uses_react: bool,
    /// Package manager info.
    pub package_manager: PackageManagerInfo,
    /// Install root (POSIX relative).
    pub install_root: String,
    /// Whether dependencies appear installed.
    pub installed: bool,
    /// True when marked as a scaffolded design app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mock: Option<bool>,
}

/// Detection result for a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebAppDetection {
    /// Detected candidate apps.
    pub apps: Vec<DetectedApp>,
    /// True when candidate list hit the cap.
    pub truncated: bool,
}

/// Framework specification (R2).
struct FrameworkSpec {
    id: FrameworkId,
    label: &'static str,
    default_port: u16,
    packages: &'static [&'static str],
    dev_commands: &'static [&'static [&'static str]],
    min_major: Option<u64>,
}

const FRAMEWORKS: &[FrameworkSpec] = &[
    FrameworkSpec {
        id: FrameworkId::Next,
        label: "Next.js",
        default_port: 3000,
        packages: &["next"],
        dev_commands: &[&["next", "dev"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::ReactRouter,
        label: "React Router",
        default_port: 5173,
        packages: &["@react-router/dev"],
        dev_commands: &[&["react-router", "dev"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Remix,
        label: "Remix",
        default_port: 5173,
        packages: &["@remix-run/dev"],
        dev_commands: &[&["remix", "vite:dev"], &["remix", "dev"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Remix3,
        label: "Remix",
        default_port: 44100,
        packages: &["remix"],
        dev_commands: &[&["node", "--watch"]],
        min_major: Some(3),
    },
    FrameworkSpec {
        id: FrameworkId::TanstackStart,
        label: "TanStack Start",
        default_port: 3000,
        packages: &["@tanstack/react-start"],
        dev_commands: &[&["vite"], &["vinxi", "dev"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::TanstackStart,
        label: "TanStack Start",
        default_port: 3000,
        packages: &["@tanstack/start"],
        dev_commands: &[&["vinxi", "dev"], &["vite"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Nuxt,
        label: "Nuxt",
        default_port: 3000,
        packages: &["nuxt"],
        dev_commands: &[&["nuxt", "dev"], &["nuxi", "dev"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Angular,
        label: "Angular",
        default_port: 4200,
        packages: &["@angular/build", "@angular-devkit/build-angular"],
        dev_commands: &[&["ng", "serve"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Astro,
        label: "Astro",
        default_port: 4321,
        packages: &["astro"],
        dev_commands: &[&["astro", "dev"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Gatsby,
        label: "Gatsby",
        default_port: 8000,
        packages: &["gatsby"],
        dev_commands: &[&["gatsby", "develop"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::CreateReactApp,
        label: "Create React App",
        default_port: 3000,
        packages: &["react-scripts"],
        dev_commands: &[&["react-scripts", "start"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::TanstackRouter,
        label: "Vite",
        default_port: 5173,
        packages: &["@tanstack/router-plugin"],
        dev_commands: &[&["vite"]],
        min_major: None,
    },
    FrameworkSpec {
        id: FrameworkId::Vite,
        label: "Vite",
        default_port: 5173,
        packages: &["vite"],
        dev_commands: &[&["vite"]],
        min_major: None,
    },
];

/// Human-readable display label for a detected framework (matching `FRAMEWORKS` in `app-server-core.ts`).
pub fn framework_label(framework: Option<FrameworkId>) -> &'static str {
    let Some(id) = framework else {
        return "App";
    };
    FRAMEWORKS.iter().find(|spec| spec.id == id).map_or("App", |spec| spec.label)
}

/// Default dev-server port for a detected framework (matching `FRAMEWORKS` in `app-server-core.ts`).
pub fn framework_default_port(framework: Option<FrameworkId>) -> u16 {
    let Some(id) = framework else {
        return 5173;
    };
    FRAMEWORKS.iter().find(|spec| spec.id == id).map_or(5173, |spec| spec.default_port)
}

fn range_major(range: &str) -> Option<u64> {
    let mut s = range.trim_start();
    if let Some(rest) = s.strip_prefix(">=") {
        s = rest;
    } else if let Some(rest) = s.strip_prefix(['^', '~', '>', '=', 'v']) {
        s = rest;
    }
    let s = s.trim_start();
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() { None } else { digits.parse::<u64>().ok() }
}

/// Parse a `package.json` string (stripping any leading UTF-8 BOM).
pub fn parse_package_json(text: &str) -> Option<PackageJson> {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn dependencies(pkg: &PackageJson) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    for field in ["dependencies", "devDependencies"] {
        let Some(group) = pkg.get(field).and_then(Value::as_object) else {
            continue;
        };
        for (name, range) in group {
            if let Some(s) = range.as_str() {
                result.entry(name.clone()).or_insert_with(|| s.to_owned());
            }
        }
    }
    result
}

fn framework_spec(deps: &BTreeMap<String, String>) -> Option<&'static FrameworkSpec> {
    FRAMEWORKS.iter().find(|spec| {
        spec.packages.iter().any(|name| {
            deps.get(*name).is_some_and(|range| spec.min_major.is_none_or(|min| range_major(range).unwrap_or(0) >= min))
        })
    })
}

/// Detect framework from a parsed `package.json`.
pub fn detect_framework(pkg: &PackageJson) -> Option<FrameworkId> {
    framework_spec(&dependencies(pkg)).map(|s| s.id)
}

const MAX_SCRIPT_NAME: usize = 100;
const MAX_LISTED_SCRIPTS: usize = 50;
const DEV_SCRIPT_NAMES: [&str; 3] = ["dev", "start", "serve"];

/// Whether `c` is a C0/C1 control character (`\u{0000}-\u{001f}` or `\u{007f}-\u{009f}`).
pub fn is_control_char(c: char) -> bool {
    let code = c as u32;
    code <= 0x1f || (0x7f..=0x9f).contains(&code)
}

/// A name that can never be read as a manager option or break a terminal line.
pub fn is_safe_script_name(name: &str) -> bool {
    let utf16_len = aiden_core::utf16_len(name);
    utf16_len > 0 && utf16_len <= MAX_SCRIPT_NAME && !name.chars().any(is_control_char) && !name.starts_with('-')
}

fn string_scripts(pkg: &PackageJson) -> Vec<(String, String)> {
    let Some(scripts) = pkg.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    scripts
        .iter()
        .filter(|(k, v)| v.is_string() && is_safe_script_name(k))
        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned()))
        .collect()
}

/// Safe script names from `package.json`, at most 50.
pub fn safe_script_names(pkg: &PackageJson) -> Vec<String> {
    string_scripts(pkg).into_iter().take(MAX_LISTED_SCRIPTS).map(|(name, _)| name).collect()
}

fn is_script_word_sep(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ';' | '&' | '|' | '(' | ')')
}

/// Script text as shell words: quotes and operators become separators.
pub fn script_text_words(text: &str) -> Vec<String> {
    text.split(is_script_word_sep).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn has_sequence(words: &[String], sequence: &[&str]) -> bool {
    if sequence.is_empty() || words.len() < sequence.len() {
        return false;
    }
    words.windows(sequence.len()).any(|w| w.iter().zip(sequence.iter()).all(|(a, b)| a == b))
}

fn runs_vite_dev(words: &[String]) -> bool {
    words.iter().enumerate().any(|(i, word)| {
        word == "vite" && !matches!(words.get(i + 1).map(String::as_str), Some("build" | "preview" | "optimize"))
    })
}

fn matching_dev_command(words: &[String], spec: &FrameworkSpec) -> Option<&'static [&'static str]> {
    spec.dev_commands.iter().copied().find(|command| {
        if command.len() == 1 && command[0] == "vite" { runs_vite_dev(words) } else { has_sequence(words, command) }
    })
}

fn runs_dev_command(words: &[String], spec: &FrameworkSpec) -> bool {
    matching_dev_command(words, spec).is_some()
}

/// The framework dev command a script's text runs (e.g. `["next", "dev"]`).
pub fn script_dev_command(text: &str, framework: FrameworkId) -> Option<&'static [&'static str]> {
    let words = script_text_words(text);
    for spec in FRAMEWORKS {
        if spec.id != framework {
            continue;
        }
        if let Some(cmd) = matching_dev_command(&words, spec) {
            return Some(cmd);
        }
    }
    None
}

const BUILD_SEQUENCES: &[&[&str]] = &[&["vite", "build"], &["tsc"], &["tsup"], &["rollup"]];
const PRODUCTION_SEQUENCES: &[&[&str]] = &[
    &["next", "start"],
    &["vite", "preview"],
    &["astro", "preview"],
    &["gatsby", "serve"],
    &["remix-serve"],
    &["react-router-serve"],
    &["NODE_ENV=production"],
    &["serve", "-s"],
];
const RUNNER_SEQUENCES: &[&[&str]] = &[
    &["turbo"],
    &["nx"],
    &["lerna"],
    &["pnpm", "-r"],
    &["pnpm", "--recursive"],
    &["pnpm", "-C"],
    &["yarn", "workspaces"],
    &["yarn", "workspace"],
    &["concurrently"],
    &["npm-run-all"],
    &["run-p"],
];
const PACKAGE_MANAGER_WORDS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const MEMBER_FLAGS: &[&str] = &["-w", "--workspace", "--prefix", "--dir"];

fn flag_in(words: &[String], flags: &[&str]) -> bool {
    words.iter().any(|word| {
        flags
            .iter()
            .any(|flag| word == flag || (word.starts_with(flag) && word.as_bytes().get(flag.len()) == Some(&b'=')))
    })
}

fn is_runner(words: &[String]) -> bool {
    RUNNER_SEQUENCES.iter().any(|seq| has_sequence(words, seq))
        || flag_in(words, &["--filter", "--workspaces"])
        || (words.iter().any(|w| PACKAGE_MANAGER_WORDS.contains(&w.as_str())) && flag_in(words, MEMBER_FLAGS))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkipKind {
    Runner,
    Storybook,
    Production,
    Build,
}

fn skip_kind(words: &[String]) -> Option<SkipKind> {
    if is_runner(words) {
        return Some(SkipKind::Runner);
    }
    if words.iter().any(|w| w == "storybook") {
        return Some(SkipKind::Storybook);
    }
    if PRODUCTION_SEQUENCES.iter().any(|seq| has_sequence(words, seq)) {
        return Some(SkipKind::Production);
    }
    if BUILD_SEQUENCES.iter().any(|seq| has_sequence(words, seq))
        || (has_sequence(words, &["next", "build"]) && !has_sequence(words, &["next", "dev"]))
    {
        return Some(SkipKind::Build);
    }
    None
}

struct DevScriptScan {
    script: Option<String>,
    had_dev_script: bool,
    skipped_runner: bool,
    only_production_runs: bool,
}

fn scan_dev_scripts(pkg: &PackageJson, framework: Option<FrameworkId>, workspace_root: bool) -> DevScriptScan {
    let scripts: HashMap<String, String> = string_scripts(pkg).into_iter().collect();
    let mut present: Vec<(&'static str, Option<SkipKind>, Vec<String>)> = Vec::new();
    for name in DEV_SCRIPT_NAMES {
        if let Some(text) = scripts.get(name) {
            let words = script_text_words(text);
            let skip = skip_kind(&words);
            present.push((name, skip, words));
        }
    }
    let specs: Vec<&FrameworkSpec> =
        framework.map(|fw| FRAMEWORKS.iter().filter(|s| s.id == fw).collect()).unwrap_or_default();
    let preferred = present.iter().find(|(_, _, words)| specs.iter().any(|spec| runs_dev_command(words, spec)));
    let fallback = present.iter().find(|(_, skip, _)| skip.is_none());
    let hands_off = workspace_root && preferred.is_none() && fallback.is_some();
    let chosen = preferred.or(if workspace_root { None } else { fallback });
    DevScriptScan {
        script: chosen.map(|(name, _, _)| (*name).to_owned()),
        had_dev_script: !present.is_empty(),
        skipped_runner: hands_off || present.iter().any(|(_, skip, _)| *skip == Some(SkipKind::Runner)),
        only_production_runs: !present.is_empty()
            && present.iter().all(|(_, skip, _)| *skip == Some(SkipKind::Production)),
    }
}

/// Classification of one `package.json` (R4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageClassification {
    /// Classification kind.
    pub kind: AppKind,
    /// Classification reason.
    pub reason: AppReason,
    /// Desktop shell, if any.
    pub desktop_shell: Option<DesktopShell>,
    /// Detected framework, if any.
    pub framework: Option<FrameworkId>,
    /// Selected dev script, if any.
    pub script: Option<String>,
    /// Whether React is in dependencies.
    pub uses_react: bool,
}

fn desktop_shell_of(deps: &BTreeMap<String, String>) -> Option<DesktopShell> {
    if deps.contains_key("electron") {
        Some(DesktopShell::Electron)
    } else if deps.contains_key("@tauri-apps/api") || deps.contains_key("@tauri-apps/cli") {
        Some(DesktopShell::Tauri)
    } else {
        None
    }
}

fn uses_storybook(deps: &BTreeMap<String, String>) -> bool {
    deps.keys().any(|name| name == "storybook" || name.starts_with("@storybook/"))
}

/// R4 classification in order.
pub fn classify_package(
    pkg: Option<&PackageJson>,
    workspace_runner_file: bool,
    workspace_root: bool,
) -> PackageClassification {
    let Some(pkg) = pkg else {
        return PackageClassification {
            kind: AppKind::None,
            reason: AppReason::InvalidPackageJson,
            desktop_shell: None,
            framework: None,
            script: None,
            uses_react: false,
        };
    };
    let deps = dependencies(pkg);
    let uses_react = deps.contains_key("react") || deps.contains_key("react-dom");
    let framework = framework_spec(&deps).map(|s| s.id);
    let choice = scan_dev_scripts(pkg, framework, workspace_root);
    let make = |kind: AppKind, reason: AppReason, desktop_shell: Option<DesktopShell>| PackageClassification {
        kind,
        reason,
        desktop_shell,
        framework,
        script: choice.script.clone(),
        uses_react,
    };

    if let Some(shell) = desktop_shell_of(&deps) {
        return make(if uses_react { AppKind::ReactNonweb } else { AppKind::None }, AppReason::Desktop, Some(shell));
    }
    if framework.is_some() && choice.script.is_some() {
        return make(AppKind::Web, AppReason::Ok, None);
    }
    if choice.skipped_runner || workspace_runner_file {
        return make(AppKind::None, AppReason::WorkspaceRunner, None);
    }
    if deps.contains_key("react-native") || deps.contains_key("expo") {
        return make(AppKind::ReactNonweb, AppReason::ReactNative, None);
    }
    if framework.is_some()
        && choice.script.is_none()
        && (!choice.had_dev_script || choice.only_production_runs)
        && !uses_storybook(&deps)
    {
        return make(AppKind::None, AppReason::NoDevScript, None);
    }
    if choice.script.is_some() && framework.is_none() {
        return make(AppKind::None, AppReason::UnknownFramework, None);
    }
    if uses_react {
        return make(AppKind::ReactNonweb, AppReason::NoWebFramework, None);
    }
    make(AppKind::None, AppReason::NoWebFramework, None)
}

/// Lockfile names in precedence order.
pub const LOCKFILES: &[(&str, PackageManagerName)] = &[
    ("pnpm-lock.yaml", PackageManagerName::Pnpm),
    ("yarn.lock", PackageManagerName::Yarn),
    ("bun.lock", PackageManagerName::Bun),
    ("bun.lockb", PackageManagerName::Bun),
    ("npm-shrinkwrap.json", PackageManagerName::Npm),
    ("package-lock.json", PackageManagerName::Npm),
];

/// Install markers inside `node_modules`.
pub const INSTALL_MARKERS: &[(&str, PackageManagerName)] = &[
    (".package-lock.json", PackageManagerName::Npm),
    (".modules.yaml", PackageManagerName::Pnpm),
    (".yarn-integrity", PackageManagerName::Yarn),
    (".yarn-state.yml", PackageManagerName::Yarn),
];

/// Deno marker files.
pub const DENO_MARKERS: &[&str] = &["deno.lock", "deno.json", "deno.jsonc"];

fn parse_pm_name(name: &str) -> Option<PackageManagerName> {
    match name {
        "npm" => Some(PackageManagerName::Npm),
        "pnpm" => Some(PackageManagerName::Pnpm),
        "yarn" => Some(PackageManagerName::Yarn),
        "bun" => Some(PackageManagerName::Bun),
        _ => None,
    }
}

fn is_semver_num(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s.len() == 1 || !s.starts_with('0')
}

fn is_prerelease_id(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return is_semver_num(s);
    }
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_build_id(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_corepack_hash(s: &str) -> bool {
    let Some(rest) = s
        .strip_prefix("sha1")
        .or_else(|| s.strip_prefix("sha224"))
        .or_else(|| s.strip_prefix("sha256"))
        .or_else(|| s.strip_prefix("sha384"))
        .or_else(|| s.strip_prefix("sha512"))
    else {
        return false;
    };
    if let Some(hex) = rest.strip_prefix('.') {
        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
    } else if let Some(b64) = rest.strip_prefix('-') {
        let stripped = b64.strip_suffix("==").or_else(|| b64.strip_suffix('=')).unwrap_or(b64);
        !stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    } else {
        false
    }
}

/// Parsed `packageManager` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedPackageManager {
    /// Manager name.
    pub name: PackageManagerName,
    /// Optional major version.
    pub major: Option<u64>,
}

/// Parse `"pnpm@9.15.0+sha512..."` -> `ParsedPackageManager`.
pub fn parse_package_manager_field(value: Option<&Value>) -> Option<ParsedPackageManager> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let (name_part, version_part) = match raw.split_once('@') {
        Some((n, v)) => (n, Some(v)),
        None => (raw, None),
    };
    if !name_part.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let name = parse_pm_name(name_part)?;
    let Some(ver) = version_part else {
        return Some(ParsedPackageManager { name, major: None });
    };
    let (ver_no_build, build) = match ver.split_once('+') {
        Some((v, b)) => (v, Some(b)),
        None => (ver, None),
    };
    if let Some(build_str) = build
        && !is_corepack_hash(build_str)
        && !build_str.split('.').all(is_build_id)
    {
        return None;
    }
    let (core, pre) = match ver_no_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (ver_no_build, None),
    };
    if let Some(pre_str) = pre
        && !pre_str.split('.').all(is_prerelease_id)
    {
        return None;
    }
    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() || !is_semver_num(major_s) || !is_semver_num(minor_s) || !is_semver_num(patch_s) {
        return None;
    }
    let major = major_s.parse::<u64>().ok()?;
    Some(ParsedPackageManager { name, major: Some(major) })
}

/// Map present lockfiles to their package manager.
pub fn lockfile_managers(file_names: &[String]) -> HashMap<PackageManagerName, String> {
    let present: HashSet<&str> = file_names.iter().map(String::as_str).collect();
    let mut result = HashMap::new();
    for &(file, manager) in LOCKFILES {
        if present.contains(file) {
            result.entry(manager).or_insert_with(|| file.to_owned());
        }
    }
    result
}

/// Map present install markers to their package managers.
pub fn installed_marker_managers(file_names: &[String]) -> HashSet<PackageManagerName> {
    let present: HashSet<&str> = file_names.iter().map(String::as_str).collect();
    INSTALL_MARKERS.iter().filter(|(file, _)| present.contains(*file)).map(|(_, manager)| *manager).collect()
}

/// Hints for determining Yarn classic vs berry.
#[derive(Debug, Clone, Default)]
pub struct YarnFlavourHints {
    /// Whether `.yarnrc.yml` exists.
    pub yarnrc: bool,
    /// Whether `.pnp.cjs` exists.
    pub pnp: bool,
    /// Up to first 512 bytes of `yarn.lock`.
    pub lock_head: Option<String>,
}

/// Signals gathered for package manager resolution (R5).
#[derive(Debug, Clone)]
pub struct PackageManagerSignals {
    /// Parsed `packageManager` field.
    pub field: Option<ParsedPackageManager>,
    /// Lockfiles present in the folder.
    pub lockfiles: HashMap<PackageManagerName, String>,
    /// Managers with install markers in `node_modules`.
    pub installed_markers: HashSet<PackageManagerName>,
    /// Whether `pnpm-workspace.yaml` exists.
    pub pnpm_workspace_file: bool,
    /// Whether any Deno marker exists.
    pub deno_marker: bool,
    /// Yarn flavour hints.
    pub yarn_flavour_hints: YarnFlavourHints,
    /// 0 for install root; 1+ for enclosing folder.
    pub levels_up: usize,
}

fn yarn_flavour(signals: &PackageManagerSignals) -> YarnFlavour {
    if let Some(field) = signals.field
        && field.name == PackageManagerName::Yarn
        && let Some(major) = field.major
    {
        return if major >= 2 { YarnFlavour::Berry } else { YarnFlavour::Classic };
    }
    if signals.yarn_flavour_hints.yarnrc
        || signals.yarn_flavour_hints.pnp
        || signals.yarn_flavour_hints.lock_head.as_deref().unwrap_or("").contains("__metadata:")
    {
        YarnFlavour::Berry
    } else {
        YarnFlavour::Classic
    }
}

fn sort_managers(mut list: Vec<PackageManagerName>) -> Vec<PackageManagerName> {
    list.sort_by_key(|m| m.as_str());
    list.dedup();
    list
}

/// R5 package manager decision.
pub fn decide_package_manager(signals: &PackageManagerSignals) -> PackageManagerInfo {
    let enclosing = signals.levels_up > 0;
    let levels_up = signals.levels_up;
    let pick = |name: PackageManagerName, source: PackageManagerSource, conflict: Option<Vec<PackageManagerName>>| {
        let lockfile = signals.lockfiles.get(&name).cloned();
        let yarn = (name == PackageManagerName::Yarn).then(|| yarn_flavour(signals));
        PackageManagerInfo {
            name: Some(name),
            source,
            lockfile,
            lockfile_levels_up: levels_up,
            conflict,
            field: None,
            unsupported: None,
            yarn,
        }
    };
    let settle =
        |conflict: Vec<PackageManagerName>, source: PackageManagerSource, field: Option<PackageManagerName>| {
            let installed: Vec<PackageManagerName> =
                conflict.iter().copied().filter(|name| signals.installed_markers.contains(name)).collect();
            if installed.len() == 1 {
                return pick(installed[0], PackageManagerSource::Installed, Some(conflict));
            }
            PackageManagerInfo {
                name: None,
                source,
                lockfile: None,
                lockfile_levels_up: levels_up,
                conflict: Some(conflict),
                field,
                unsupported: None,
                yarn: None,
            }
        };
    let locked = sort_managers(signals.lockfiles.keys().copied().collect());
    let lock_source = if enclosing { PackageManagerSource::Enclosing } else { PackageManagerSource::Lockfile };

    if let Some(field) = signals.field {
        if locked.iter().all(|name| *name == field.name) {
            return pick(field.name, PackageManagerSource::PackageManager, None);
        }
        let mut combined = locked;
        combined.push(field.name);
        return settle(sort_managers(combined), PackageManagerSource::PackageManager, Some(field.name));
    }
    if locked.len() == 1 {
        return pick(locked[0], lock_source, None);
    }
    if locked.len() > 1 {
        return settle(locked, lock_source, None);
    }
    if signals.pnpm_workspace_file {
        return pick(
            PackageManagerName::Pnpm,
            if enclosing { PackageManagerSource::Enclosing } else { PackageManagerSource::WorkspaceFile },
            None,
        );
    }
    if signals.deno_marker {
        return PackageManagerInfo {
            name: None,
            source: PackageManagerSource::None,
            lockfile: None,
            lockfile_levels_up: 0,
            conflict: None,
            field: None,
            unsupported: Some("deno".to_owned()),
            yarn: None,
        };
    }
    PackageManagerInfo {
        name: Some(PackageManagerName::Npm),
        source: PackageManagerSource::None,
        lockfile: None,
        lockfile_levels_up: 0,
        conflict: None,
        field: None,
        unsupported: None,
        yarn: None,
    }
}

/// Command and arguments for a package manager invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerCommand {
    /// Package manager executable name.
    pub command: PackageManagerName,
    /// Arguments.
    pub args: Vec<String>,
}

/// The frozen install when R5 chose a lockfile, else a plain install.
pub fn install_command(info: &PackageManagerInfo) -> Result<ManagerCommand, String> {
    let Some(name) = info.name else {
        return Err("This app has no package manager to run.".to_owned());
    };
    if info.lockfile.is_none() {
        return Ok(ManagerCommand { command: name, args: vec!["install".to_owned()] });
    }
    if name == PackageManagerName::Npm {
        return Ok(ManagerCommand { command: name, args: vec!["ci".to_owned()] });
    }
    if name == PackageManagerName::Yarn && info.yarn == Some(YarnFlavour::Berry) {
        return Ok(ManagerCommand { command: name, args: vec!["install".to_owned(), "--immutable".to_owned()] });
    }
    Ok(ManagerCommand { command: name, args: vec!["install".to_owned(), "--frozen-lockfile".to_owned()] })
}

/// `<manager> run <script> [--] <extra...>`.
pub fn run_script_command(
    info: &PackageManagerInfo,
    script: &str,
    extra_args: &[String],
) -> Result<ManagerCommand, String> {
    let Some(name) = info.name else {
        return Err("This app has no package manager to run.".to_owned());
    };
    if !is_safe_script_name(script) {
        return Err("That script name can't be run.".to_owned());
    }
    if extra_args.iter().any(|arg| arg.chars().any(is_control_char)) {
        return Err("A script argument has a control character.".to_owned());
    }
    let mut args = vec!["run".to_owned(), script.to_owned()];
    if name == PackageManagerName::Npm && !extra_args.is_empty() {
        args.push("--".to_owned());
    }
    args.extend(extra_args.iter().cloned());
    Ok(ManagerCommand { command: name, args })
}

/// Workspace include/exclude patterns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspacePatterns {
    /// Included patterns.
    pub include: Vec<String>,
    /// Excluded patterns.
    pub exclude: Vec<String>,
}

fn pattern_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(arr)) => arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Value::Object(map)) => pattern_list(map.get("packages")),
        _ => Vec::new(),
    }
}

fn normalise_pattern(raw: &str) -> Option<String> {
    let mut pattern = raw.trim();
    while let Some(rest) = pattern.strip_prefix("./") {
        pattern = rest;
    }
    pattern = pattern.trim_end_matches('/');
    if pattern.is_empty() || pattern.starts_with('/') || pattern.contains('\\') {
        return None;
    }
    let bytes = pattern.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    if pattern.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return None;
    }
    Some(pattern.to_owned())
}

/// Extract declared workspace patterns from `package.json` and `pnpm-workspace.yaml` packages.
pub fn workspace_patterns(root_pkg: Option<&PackageJson>, pnpm_packages: Option<&[String]>) -> WorkspacePatterns {
    let mut include = IndexSet::new();
    let mut exclude = IndexSet::new();
    let mut raw = Vec::new();
    if let Some(pkg) = root_pkg {
        raw.extend(pattern_list(pkg.get("workspaces")));
    }
    if let Some(pkgs) = pnpm_packages {
        raw.extend(pkgs.iter().cloned());
    }
    for entry in raw {
        let trimmed = entry.trim();
        let (negated, rest) = match trimmed.strip_prefix('!') {
            Some(r) => (true, r),
            None => (false, trimmed),
        };
        if let Some(pattern) = normalise_pattern(rest) {
            if negated {
                exclude.insert(pattern);
            } else {
                include.insert(pattern);
            }
        }
    }
    WorkspacePatterns { include: include.into_iter().collect(), exclude: exclude.into_iter().collect() }
}

/// Parsed workspace pattern shape (R1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePatternShape {
    /// Literal parent segments.
    pub parent: Vec<String>,
    /// Final segment (may contain `*`).
    pub last: String,
    /// True if `last` contains `*`.
    pub wildcard: bool,
}

/// Parse supported workspace pattern forms (up to 3 segments, wildcard only in last).
pub fn parse_workspace_pattern(pattern: &str) -> Option<WorkspacePatternShape> {
    if pattern.contains('{') || pattern.contains('}') {
        return None;
    }
    let segments: Vec<&str> = pattern.split('/').collect();
    if segments.is_empty() || segments.len() > 3 {
        return None;
    }
    let parent_slice = &segments[..segments.len() - 1];
    if parent_slice.iter().any(|seg| seg.is_empty() || seg.contains('*')) {
        return None;
    }
    let raw_last = segments[segments.len() - 1];
    let mut last = String::with_capacity(raw_last.len());
    let mut prev_star = false;
    for ch in raw_last.chars() {
        if ch == '*' {
            if !prev_star {
                last.push('*');
                prev_star = true;
            }
        } else {
            last.push(ch);
            prev_star = false;
        }
    }
    if last.is_empty() {
        return None;
    }
    let wildcard = last.contains('*');
    Some(WorkspacePatternShape { parent: parent_slice.iter().map(|s| (*s).to_owned()).collect(), last, wildcard })
}

fn matches_segment(name: &str, glob: &str) -> bool {
    let pieces: Vec<&str> = glob.split('*').collect();
    if pieces.len() == 1 {
        return name == glob;
    }
    let first = pieces[0];
    if !name.starts_with(first) {
        return false;
    }
    let mut at = first.len();
    let rest = &pieces[1..];
    for (i, piece) in rest.iter().enumerate() {
        if i + 1 == rest.len() {
            return name.len() >= at + piece.len() && name.ends_with(piece);
        }
        let Some(offset) = name[at..].find(piece) else {
            return false;
        };
        at += offset + piece.len();
    }
    true
}

/// Whether `rel_path` matches workspace `pattern`.
pub fn matches_workspace_pattern(rel_path: &str, pattern: &str) -> bool {
    let Some(shape) = parse_workspace_pattern(pattern) else {
        return false;
    };
    let segments: Vec<&str> = rel_path.split('/').collect();
    if segments.len() != shape.parent.len() + 1 {
        return false;
    }
    if !shape.parent.iter().zip(segments.iter()).all(|(a, b)| a == b) {
        return false;
    }
    matches_segment(segments[segments.len() - 1], &shape.last)
}

/// Design target decision (R8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignTarget {
    /// Single web app.
    Single(DetectedApp),
    /// Multiple web apps to choose from.
    Choose(Vec<DetectedApp>),
    /// Non-web React apps only.
    ReactNonweb(Vec<DetectedApp>),
    /// No web or React apps.
    None(Vec<DetectedApp>),
}

/// What design mode does with a detection (R8).
pub fn design_target(detection: &WebAppDetection) -> DesignTarget {
    let web: Vec<DetectedApp> = detection.apps.iter().filter(|a| a.kind == AppKind::Web).cloned().collect();
    if web.len() == 1 {
        if let Some(only) = web.into_iter().next() {
            return DesignTarget::Single(only);
        }
    } else if web.len() > 1 {
        return DesignTarget::Choose(web);
    }
    let non_web: Vec<DetectedApp> = detection.apps.iter().filter(|a| a.kind == AppKind::ReactNonweb).cloned().collect();
    if !non_web.is_empty() {
        return DesignTarget::ReactNonweb(non_web);
    }
    DesignTarget::None(detection.apps.clone())
}

// ── YAML 1.2 readers (`saphyr-parser`) for `pnpm-workspace.yaml` and `.yarnrc.yml` ──

const MAX_YAML_DEPTH: usize = 32;
const MAX_YAML_NODES: usize = 4_096;

#[derive(Debug, Clone)]
enum YamlValue {
    Null,
    Str(String),
    Seq(Vec<YamlValue>),
    Map(IndexMap<String, YamlValue>),
    Other,
}

enum YamlFrame {
    Seq { items: Vec<YamlValue>, anchor: usize },
    Map { entries: IndexMap<String, YamlValue>, pending_key: Option<YamlValue>, anchor: usize },
}

fn yaml_node_count(value: &YamlValue) -> usize {
    match value {
        YamlValue::Seq(items) => 1usize.saturating_add(items.iter().map(yaml_node_count).sum()),
        YamlValue::Map(entries) => {
            1usize.saturating_add(entries.values().map(|v| 1usize.saturating_add(yaml_node_count(v))).sum())
        }
        YamlValue::Null | YamlValue::Str(_) | YamlValue::Other => 1,
    }
}

fn is_yaml_core_null(s: &str) -> bool {
    matches!(s, "" | "null" | "Null" | "NULL" | "~")
}

fn is_yaml_core_bool(s: &str) -> bool {
    matches!(s, "true" | "True" | "TRUE" | "false" | "False" | "FALSE")
}

fn is_yaml_core_int(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix("0o") {
        return !rest.is_empty() && rest.bytes().all(|b| matches!(b, b'0'..=b'7'));
    }
    if let Some(rest) = s.strip_prefix("0x") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

fn is_yaml_core_float(s: &str) -> bool {
    if matches!(s, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    if matches!(rest, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    let (mantissa, exponent) = match rest.find(['e', 'E']) {
        Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
        None => (rest, None),
    };
    if !mantissa.contains('.') && exponent.is_none() {
        return false;
    }
    if let Some(exp) = exponent {
        let digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    if let Some(after_dot) = mantissa.strip_prefix('.') {
        !after_dot.is_empty() && after_dot.bytes().all(|b| b.is_ascii_digit())
    } else if let Some(dot) = mantissa.find('.') {
        let int_part = &mantissa[..dot];
        let frac_part = &mantissa[dot + 1..];
        !int_part.is_empty()
            && int_part.bytes().all(|b| b.is_ascii_digit())
            && frac_part.bytes().all(|b| b.is_ascii_digit())
    } else {
        !mantissa.is_empty() && mantissa.bytes().all(|b| b.is_ascii_digit())
    }
}

fn yaml_scalar_value(raw: &str, style: ScalarStyle, tag: Option<&Tag>) -> YamlValue {
    if let Some(t) = tag {
        if t.is_yaml_core_schema() {
            return match t.suffix.as_str() {
                "str" => YamlValue::Str(raw.to_owned()),
                "null" => YamlValue::Null,
                _ => YamlValue::Other,
            };
        }
        return YamlValue::Other;
    }
    if style != ScalarStyle::Plain {
        return YamlValue::Str(raw.to_owned());
    }
    if is_yaml_core_null(raw) {
        YamlValue::Null
    } else if is_yaml_core_bool(raw) || is_yaml_core_int(raw) || is_yaml_core_float(raw) {
        YamlValue::Other
    } else {
        YamlValue::Str(raw.to_owned())
    }
}

fn push_yaml_value(stack: &mut [YamlFrame], root: &mut Option<YamlValue>, value: YamlValue) -> bool {
    let Some(top) = stack.last_mut() else {
        if root.is_some() {
            return false;
        }
        *root = Some(value);
        return true;
    };
    match top {
        YamlFrame::Seq { items, .. } => {
            items.push(value);
            true
        }
        YamlFrame::Map { entries, pending_key, .. } => {
            if pending_key.is_none() {
                *pending_key = Some(value);
            } else if let Some(YamlValue::Str(key)) = pending_key.take() {
                entries.insert(key, value);
            }
            true
        }
    }
}

fn parse_yaml_document(text: &str) -> Option<YamlValue> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut docs_started = 0usize;
    let mut root: Option<YamlValue> = None;
    let mut stack: Vec<YamlFrame> = Vec::new();
    let mut anchors: HashMap<usize, YamlValue> = HashMap::new();
    let mut nodes = 0usize;

    for item in Parser::new_from_str(text) {
        let Ok((event, _span)) = item else {
            return None;
        };
        match event {
            Event::StreamStart | Event::StreamEnd | Event::DocumentEnd | Event::Nothing => {}
            Event::DocumentStart(_) => {
                docs_started += 1;
                if docs_started > 1 {
                    return None;
                }
            }
            Event::Scalar(raw, style, anchor, tag) => {
                nodes += 1;
                if nodes > MAX_YAML_NODES {
                    return None;
                }
                let val = yaml_scalar_value(&raw, style, tag.as_deref());
                if anchor != 0 {
                    anchors.insert(anchor, val.clone());
                }
                if !push_yaml_value(&mut stack, &mut root, val) {
                    return None;
                }
            }
            Event::Alias(anchor_id) => {
                let target = anchors.get(&anchor_id)?;
                nodes = nodes.saturating_add(yaml_node_count(target));
                if nodes > MAX_YAML_NODES {
                    return None;
                }
                if !push_yaml_value(&mut stack, &mut root, target.clone()) {
                    return None;
                }
            }
            Event::SequenceStart(anchor, _tag) => {
                if stack.len() >= MAX_YAML_DEPTH {
                    return None;
                }
                nodes += 1;
                if nodes > MAX_YAML_NODES {
                    return None;
                }
                stack.push(YamlFrame::Seq { items: Vec::new(), anchor });
            }
            Event::SequenceEnd => {
                let Some(YamlFrame::Seq { items, anchor }) = stack.pop() else {
                    return None;
                };
                let val = YamlValue::Seq(items);
                if anchor != 0 {
                    anchors.insert(anchor, val.clone());
                }
                if !push_yaml_value(&mut stack, &mut root, val) {
                    return None;
                }
            }
            Event::MappingStart(anchor, _tag) => {
                if stack.len() >= MAX_YAML_DEPTH {
                    return None;
                }
                nodes += 1;
                if nodes > MAX_YAML_NODES {
                    return None;
                }
                stack.push(YamlFrame::Map { entries: IndexMap::new(), pending_key: None, anchor });
            }
            Event::MappingEnd => {
                let Some(YamlFrame::Map { entries, pending_key, anchor }) = stack.pop() else {
                    return None;
                };
                if pending_key.is_some() {
                    return None;
                }
                let val = YamlValue::Map(entries);
                if anchor != 0 {
                    anchors.insert(anchor, val.clone());
                }
                if !push_yaml_value(&mut stack, &mut root, val) {
                    return None;
                }
            }
        }
    }

    if !stack.is_empty() {
        return None;
    }
    root
}

/// Extract top-level `packages` string entries from `pnpm-workspace.yaml` using YAML 1.2 parsing.
pub fn parse_pnpm_workspace_packages(text: &str) -> Option<Vec<String>> {
    let YamlValue::Map(map) = parse_yaml_document(text)? else {
        return None;
    };
    let YamlValue::Seq(items) = map.get("packages")? else {
        return None;
    };
    Some(
        items
            .iter()
            .filter_map(|item| match item {
                YamlValue::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
    )
}

/// Extract top-level `yarnPath` string value from `.yarnrc.yml` using YAML 1.2 parsing.
pub fn parse_yarnrc_yarn_path(text: &str) -> Option<String> {
    let YamlValue::Map(map) = parse_yaml_document(text)? else {
        return None;
    };
    match map.get("yarnPath") {
        Some(YamlValue::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

// ── Agent command environment & Node command environment ──

/// GUI launches on macOS often inherit launchd's short PATH rather than the user's shell PATH.
pub fn agent_command_environment(parent: &BTreeMap<String, String>, platform: &str) -> BTreeMap<String, String> {
    let mut env = parent.clone();
    if platform != "darwin" {
        return env;
    }
    let mut candidates = Vec::new();
    if let Some(home) = parent.get("HOME")
        && Path::new(home).is_absolute()
    {
        candidates.push(Path::new(home).join(".local").join("bin").to_string_lossy().into_owned());
    }
    candidates.push("/opt/homebrew/bin".to_owned());
    candidates.push("/usr/local/bin".to_owned());
    candidates.push("/opt/local/bin".to_owned());
    let path_str = parent.get("PATH").map(String::as_str).unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin");
    let mut inherited: Vec<String> = path_str.split(':').map(str::to_owned).collect();
    for candidate in candidates {
        if !inherited.contains(&candidate) {
            inherited.push(candidate);
        }
    }
    env.insert("PATH".to_owned(), inherited.join(":"));
    env
}

fn is_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.contains("KEY")
        || upper.contains("SECRET")
        || upper.contains("TOKEN")
        || upper.contains("PASSWORD")
        || upper.contains("CREDENTIAL")
}

/// Environment for shell commands the agent runs (`agentShellCommandEnvironment`).
pub fn agent_shell_command_environment(parent: &BTreeMap<String, String>, platform: &str) -> BTreeMap<String, String> {
    let mut env = agent_command_environment(parent, platform);
    env.retain(|name, _| !(name.to_ascii_uppercase().starts_with("AIDEN_") && is_secret_env_name(name)));
    env
}

/// `dirs` first, then inherited PATH, dropping every empty entry (`prependPathEntries`).
pub fn prepend_path_entries(dirs: &[String], path_value: Option<&str>, platform: &str) -> String {
    let sep = if platform == "win32" { ';' } else { ':' };
    let mut entries: Vec<&str> = Vec::new();
    for d in dirs {
        if !d.is_empty() {
            entries.push(d.as_str());
        }
    }
    if let Some(pv) = path_value {
        for entry in pv.split(sep) {
            if !entry.is_empty() {
                entries.push(entry);
            }
        }
    }
    entries.join(&sep.to_string())
}

/// A copy of `env` with `bin_dirs` first on PATH and `ELECTRON_RUN_AS_NODE` cleared.
pub fn node_command_environment(
    env: &BTreeMap<String, String>,
    bin_dirs: &[String],
    platform: &str,
) -> BTreeMap<String, String> {
    let mut clean = env.clone();
    let new_path = prepend_path_entries(bin_dirs, env.get("PATH").map(String::as_str), platform);
    clean.insert("PATH".to_owned(), new_path);
    clean.remove("ELECTRON_RUN_AS_NODE");
    clean
}

// ── POSIX & OS Path Utilities ──

/// Node's `path.posix.dirname`.
pub fn posix_dirname(p: &str) -> &str {
    if p.is_empty() {
        return ".";
    }
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rfind('/') {
        None => ".",
        Some(0) => "/",
        Some(idx) => {
            let head = trimmed[..idx].trim_end_matches('/');
            if head.is_empty() { "/" } else { head }
        }
    }
}

/// Node's `path.posix.basename`.
pub fn posix_basename(p: &str) -> &str {
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return "";
    }
    match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

/// Node's `path.posix.normalize`.
pub fn posix_normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let is_abs = p.starts_with('/');
    let trailing_slash = p.ends_with('/') && p.len() > 1;
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if let Some(&last) = parts.last()
                && last != ".."
            {
                parts.pop();
            } else if !is_abs {
                parts.push("..");
            }
        } else {
            parts.push(seg);
        }
    }
    let mut out = if is_abs { format!("/{}", parts.join("/")) } else { parts.join("/") };
    if out.is_empty() {
        return if is_abs { "/".to_owned() } else { ".".to_owned() };
    }
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// Node's `path.posix.join(a, b)`.
pub fn posix_join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return posix_normalize(b);
    }
    if b.is_empty() {
        return posix_normalize(a);
    }
    posix_normalize(&format!("{a}/{b}"))
}

/// Normalize an absolute/relative `Path` lexically (matching Node's `path.resolve` / `path.normalize` without touching disk).
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut stack: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match stack.last() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => stack.push(comp),
            },
            _ => stack.push(comp),
        }
    }
    if stack.is_empty() { PathBuf::from(".") } else { stack.iter().collect() }
}

/// Compute relative path from `from` to `to` (both normalized; matching Node's `path.relative`).
pub fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from_norm = normalize_path(from);
    let to_norm = normalize_path(to);
    let from_comps: Vec<Component<'_>> = from_norm.components().collect();
    let to_comps: Vec<Component<'_>> = to_norm.components().collect();
    let mut common = 0;
    while common < from_comps.len() && common < to_comps.len() && from_comps[common] == to_comps[common] {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..from_comps.len() {
        out.push("..");
    }
    for comp in &to_comps[common..] {
        out.push(comp.as_os_str());
    }
    out
}

/// Whether `child` is `parent` or strictly inside `parent` (`isPathInside`).
pub fn is_path_inside(parent: &Path, child: &Path) -> bool {
    let rel = relative_path(parent, child);
    if rel.as_os_str().is_empty() {
        return true;
    }
    !rel.is_absolute() && !matches!(rel.components().next(), Some(Component::ParentDir))
}

/// `folder` relative to `root` as POSIX string (`"."` when equal), or `None` if outside.
pub fn relative_inside_posix(root: &Path, folder: &Path) -> Option<String> {
    let rel = relative_path(root, folder);
    if rel.as_os_str().is_empty() {
        return Some(".".to_owned());
    }
    if rel.is_absolute() || matches!(rel.components().next(), Some(Component::ParentDir)) {
        return None;
    }
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    Some(parts.join("/"))
}

/// Format a path relative to `root` using POSIX `/` separators (including `../` when above `root`).
pub fn relative_posix(root: &Path, target: &Path) -> String {
    let rel = relative_path(root, target);
    if rel.as_os_str().is_empty() {
        return ".".to_owned();
    }
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.join("/")
}

//! `.aiden/canvas.json`: a workspace's notes for design mode (`main/services/design-canvas/canvas-config.ts`).
//!
//! Reads and validates `apps[].root`, `script`, `designMd`, `url`, `routes`, and `params`; merges
//! monorepo app choices back into the raw JSON object preserving unknown keys and formatting, using
//! confined non-symlink writes with SHA-256 compare-and-swap.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use aiden_core::utf16_len;
use aiden_design_core::app_routes::{is_concrete_route, is_param_value, is_route_pattern, pattern_params};
use aiden_fs::read_regular_file;
use aiden_json::{Object, Value};
use aiden_tools::coding::{ConfinedWriteOptions, write_confined_workspace_text};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::canvas_store::store::BoxFuture;

/// Workspace-relative path of the canvas config file.
pub const CANVAS_CONFIG_PATH: &str = ".aiden/canvas.json";

/// Maximum accepted byte size of `.aiden/canvas.json` (64 KiB).
pub const CANVAS_CONFIG_MAX_BYTES: usize = 65_536;

/// Supported schema version.
pub const CANVAS_CONFIG_VERSION: u32 = 1;

const MAX_APPS: usize = 32;
const MAX_PATH_LENGTH: usize = 200;
const MAX_SCRIPT_NAME: usize = 100;
const ATTACH_URL_MAX: usize = 256;

/// Limits for `routes` and `params` in `.aiden/canvas.json`.
pub struct CanvasConfigRouteLimits;

impl CanvasConfigRouteLimits {
    /// Maximum route entries scanned per app.
    pub const ROUTES: usize = 200;
    /// Maximum parameter pattern keys kept per app.
    pub const PARAM_KEYS: usize = 50;
    /// Maximum parameter values scanned per pattern.
    pub const PARAM_VALUES: usize = 20;
}

/// Classification of a detected workspace app (matches `app-server-core.ts` `AppKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppKind {
    /// Supported web app.
    Web,
    /// React non-web app (e.g. React Native).
    ReactNonweb,
    /// Not a web app.
    None,
}

/// Minimal detected app entry needed by [`configured_roots`] and [`described_roots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedApp {
    /// POSIX workspace-relative root (`"."` or `"apps/web"`).
    pub root: String,
    /// App classification.
    pub kind: AppKind,
}

/// Result of detecting web apps in a workspace (`WebAppDetection`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebAppDetection {
    /// Detected app entries.
    pub apps: Vec<DetectedApp>,
    /// Whether the workspace scan hit its cap.
    pub truncated: bool,
}

/// Target decision from detection (`designTarget` in `app-server-core.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignTarget {
    /// Exactly one web app detected.
    Single(DetectedApp),
    /// Multiple web apps detected.
    Choose(Vec<DetectedApp>),
    /// Only React non-web apps detected.
    ReactNonweb(Vec<DetectedApp>),
    /// No web apps detected.
    None(Vec<DetectedApp>),
}

/// Classifies detection results into single/choose/react-nonweb/none (`designTarget`).
pub fn design_target(detection: &WebAppDetection) -> DesignTarget {
    let web: Vec<DetectedApp> = detection.apps.iter().filter(|a| a.kind == AppKind::Web).cloned().collect();
    if web.len() == 1 {
        return DesignTarget::Single(
            web.into_iter().next().unwrap_or_else(|| DetectedApp { root: ".".to_owned(), kind: AppKind::Web }),
        );
    }
    if web.len() > 1 {
        return DesignTarget::Choose(web);
    }
    let non_web: Vec<DetectedApp> = detection.apps.iter().filter(|a| a.kind == AppKind::ReactNonweb).cloned().collect();
    if !non_web.is_empty() {
        return DesignTarget::ReactNonweb(non_web);
    }
    DesignTarget::None(detection.apps.clone())
}

/// One parsed app entry in `.aiden/canvas.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasConfigApp {
    /// Workspace-relative POSIX root (`"."` or `"apps/web"`).
    pub root: String,
    /// Optional package.json script name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Optional workspace-relative `.md` path to `DESIGN.md`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub design_md: Option<String>,
    /// Validated loopback attach URL (display text without trailing slash).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Set when an `url` was present in config but refused (not a loopback origin).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url_refused: Option<bool>,
    /// Configured routes/patterns replacing discovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<String>>,
    /// Configured parameter values for single-parameter patterns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<IndexMap<String, Vec<String>>>,
}

/// Parsed `.aiden/canvas.json` v1 configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasConfig {
    /// Always `1`.
    pub version: u32,
    /// Validated app entries.
    pub apps: Vec<CanvasConfigApp>,
}

/// Inspection result of raw `.aiden/canvas.json` text.
#[derive(Debug, Clone, PartialEq)]
pub enum CanvasConfigInspection {
    /// Valid version 1 (or unversioned) config plus the untouched raw JSON object.
    Ok {
        /// Parsed known fields.
        config: CanvasConfig,
        /// Raw JSON object preserving unknown fields.
        raw: Object,
    },
    /// Not valid JSON or not a JSON object.
    Invalid,
    /// JSON object carrying an unrecognized `version` field.
    UnsupportedVersion {
        /// Raw JSON object.
        raw: Object,
    },
}

/// Attach-only root entry returned by [`attach_roots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachRoot {
    /// App root.
    pub root: String,
    /// Accepted loopback URL, when not refused.
    pub url: Option<String>,
    /// True when the entry carried an invalid/non-loopback `url`.
    pub refused: bool,
}

/// Result of reading `.aiden/canvas.json` safely from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasConfigText {
    /// File text read safely.
    Ok {
        /// UTF-8 contents.
        text: String,
    },
    /// `.aiden` or `.aiden/canvas.json` does not exist.
    Missing,
    /// `.aiden` or `.aiden/canvas.json` is a symlink.
    Link,
    /// File exceeds [`CANVAS_CONFIG_MAX_BYTES`].
    TooLarge,
    /// Wrong file type (directory, FIFO), outside workspace, or unreadable.
    Unreadable,
}

/// Outcome of [`save_canvas_config_app`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveCanvasConfigOutcome {
    /// Choice saved.
    Saved,
    /// Existing config has an unsupported `version` and was left untouched.
    UnknownVersion,
}

/// Choice passed to [`save_canvas_config_app`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveCanvasConfigChoice {
    /// Workspace-relative app root.
    pub root: String,
    /// Safe package.json script name.
    pub script: String,
}

/// Result of parsing `apps[].url` (`parseAttachUrl` in `app-attach.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachUrl {
    /// Display URL without trailing slash.
    pub url: String,
    /// Loopback port in `1024..=65535`.
    pub port: u16,
}

/// Validates a loopback attach URL: `http://(localhost|127.0.0.1|[::1]):<1024..=65535>/?`.
pub fn parse_attach_url(text: &str) -> Option<ParsedAttachUrl> {
    if text.len() > ATTACH_URL_MAX {
        return None;
    }
    let rest = text.strip_prefix("http://")?;
    let trimmed = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port_str) = if let Some(after) = trimmed.strip_prefix("[::1]:") {
        ("[::1]", after)
    } else if let Some(after) = trimmed.strip_prefix("localhost:") {
        ("localhost", after)
    } else {
        let after = trimmed.strip_prefix("127.0.0.1:")?;
        ("127.0.0.1", after)
    };
    if port_str.is_empty() || port_str.len() > 5 || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port < 1024 {
        return None;
    }
    Some(ParsedAttachUrl { url: format!("http://{host}:{port_str}"), port })
}

/// Safe package.json script name: 1..=100 UTF-16 units, no C0/C1 control chars, not starting with `-`.
pub fn is_safe_script_name(name: &str) -> bool {
    let len = utf16_len(name);
    len > 0
        && len <= MAX_SCRIPT_NAME
        && !name.starts_with('-')
        && !name.chars().any(|c| matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}'))
}

/// Workspace-relative POSIX path: `"."` (unless `extension` is required) or `/`-separated segments
/// of `[A-Za-z0-9._@+-]`, never `.`, `..`, or empty, at most 200 characters.
pub fn is_safe_workspace_relative_path(value: &str, extension: Option<&str>) -> bool {
    if value.is_empty() || utf16_len(value) > MAX_PATH_LENGTH {
        return false;
    }
    if let Some(ext) = extension {
        if !value.ends_with(ext) {
            return false;
        }
    } else if value == "." {
        return true;
    }
    value.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'+' | b'-'))
    })
}

/// Parses `.aiden/canvas.json` into its raw JSON object (stripping leading UTF-8 BOM).
pub fn parse_canvas_config_object(text: &str) -> Option<Object> {
    let stripped = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let value = aiden_json::parse(stripped).ok()?;
    match value {
        Value::Object(obj) => Some(obj),
        _ => None,
    }
}

fn parse_routes(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let mut routes = Vec::new();
    for entry in arr.iter().take(CanvasConfigRouteLimits::ROUTES) {
        let Some(s) = entry.as_str() else {
            continue;
        };
        if routes.iter().any(|existing: &String| existing == s) {
            continue;
        }
        if is_concrete_route(s) || is_route_pattern(s) {
            routes.push(s.to_owned());
        }
    }
    if routes.is_empty() { None } else { Some(routes) }
}

fn parse_params(value: Option<&Value>) -> Option<IndexMap<String, Vec<String>>> {
    let obj = value?.as_object()?;
    let mut params = IndexMap::new();
    let mut keys = 0usize;
    for (pattern, values) in obj.iter() {
        if keys >= CanvasConfigRouteLimits::PARAM_KEYS {
            break;
        }
        let Some(arr) = values.as_array() else {
            continue;
        };
        if !is_route_pattern(pattern) {
            continue;
        }
        let names = pattern_params(pattern);
        if names.len() != 1 {
            continue;
        }
        let catch_all = names[0].catch_all;
        let mut kept = Vec::new();
        for candidate in arr.iter().take(CanvasConfigRouteLimits::PARAM_VALUES) {
            if let Some(s) = candidate.as_str()
                && is_param_value(s, catch_all)
                && !kept.iter().any(|existing: &String| existing == s)
            {
                kept.push(s.to_owned());
            }
        }
        if kept.is_empty() {
            continue;
        }
        params.insert(pattern.clone(), kept);
        keys += 1;
    }
    if keys > 0 { Some(params) } else { None }
}

fn parse_apps(value: Option<&Value>) -> Vec<CanvasConfigApp> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for entry in arr.iter().take(MAX_APPS) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(root) = obj.get("root").and_then(Value::as_str) else {
            continue;
        };
        if !is_safe_workspace_relative_path(root, None) {
            continue;
        }
        let script = obj.get("script").and_then(Value::as_str).filter(|s| is_safe_script_name(s)).map(str::to_owned);
        let design_md = obj
            .get("designMd")
            .and_then(Value::as_str)
            .filter(|s| is_safe_workspace_relative_path(s, Some(".md")))
            .map(str::to_owned);
        let (url, url_refused) = match obj.get("url") {
            None => (None, None),
            Some(val) => match val.as_str().and_then(parse_attach_url) {
                Some(parsed) => (Some(parsed.url), None),
                None => (None, Some(true)),
            },
        };
        let routes = parse_routes(obj.get("routes"));
        let params = parse_params(obj.get("params"));
        apps.push(CanvasConfigApp { root: root.to_owned(), script, design_md, url, url_refused, routes, params });
    }
    apps
}

/// Inspects raw `.aiden/canvas.json` text: missing `version` or `version: 1` is ok; any other
/// `version` is `UnsupportedVersion`; invalid JSON or non-object is `Invalid`.
pub fn inspect_canvas_config(text: &str) -> CanvasConfigInspection {
    let Some(raw) = parse_canvas_config_object(text) else {
        return CanvasConfigInspection::Invalid;
    };
    if let Some(ver) = raw.get("version") {
        let is_v1 = matches!(ver, Value::Number(n) if *n == CANVAS_CONFIG_VERSION as f64);
        if !is_v1 {
            return CanvasConfigInspection::UnsupportedVersion { raw };
        }
    }
    let apps = parse_apps(raw.get("apps"));
    CanvasConfigInspection::Ok { config: CanvasConfig { version: CANVAS_CONFIG_VERSION, apps }, raw }
}

/// Parses `.aiden/canvas.json` text into known fields, or `None` when invalid/unsupported.
pub fn parse_canvas_config(text: &str) -> Option<CanvasConfig> {
    match inspect_canvas_config(text) {
        CanvasConfigInspection::Ok { config, .. } => Some(config),
        CanvasConfigInspection::Invalid | CanvasConfigInspection::UnsupportedVersion { .. } => None,
    }
}

/// Scripted config entries whose root detection also sees as a web app, in file order, deduplicated.
pub fn configured_roots(config: Option<&CanvasConfig>, detected: &WebAppDetection) -> Vec<String> {
    let web: HashSet<&str> = detected.apps.iter().filter(|a| a.kind == AppKind::Web).map(|a| a.root.as_str()).collect();
    let mut scripted = Vec::new();
    if let Some(cfg) = config {
        for entry in &cfg.apps {
            if entry.script.is_some() && web.contains(entry.root.as_str()) && !scripted.iter().any(|r| r == &entry.root)
            {
                scripted.push(entry.root.clone());
            }
        }
    }
    scripted
}

/// App roots design mode describes: configured scripted web roots, otherwise what detection decides.
pub fn described_roots(config: Option<&CanvasConfig>, detected: &WebAppDetection) -> Vec<String> {
    let configured = configured_roots(config, detected);
    if !configured.is_empty() {
        return configured;
    }
    match design_target(detected) {
        DesignTarget::Single(app) => vec![app.root],
        DesignTarget::Choose(apps) => apps.into_iter().map(|a| a.root).collect(),
        DesignTarget::ReactNonweb(_) | DesignTarget::None(_) => vec![".".to_owned()],
    }
}

/// Attach-only roots (`apps[].url` present, valid or refused), each once in file order.
pub fn attach_roots(config: Option<&CanvasConfig>) -> Vec<AttachRoot> {
    let mut roots = Vec::new();
    if let Some(cfg) = config {
        for entry in &cfg.apps {
            if entry.url.is_none() && entry.url_refused != Some(true) {
                continue;
            }
            if roots.iter().any(|r: &AttachRoot| r.root == entry.root) {
                continue;
            }
            if let Some(ref url) = entry.url {
                roots.push(AttachRoot { root: entry.root.clone(), url: Some(url.clone()), refused: false });
            } else {
                roots.push(AttachRoot { root: entry.root.clone(), url: None, refused: true });
            }
        }
    }
    roots
}

/// Safely reads `.aiden/canvas.json` without following symlinks or blocking on FIFOs.
pub fn read_canvas_config_text(workspace_root: &Path) -> CanvasConfigText {
    let real_root = match std::fs::canonicalize(workspace_root) {
        Ok(p) => p,
        Err(e) if e.kind() == ErrorKind::NotFound => return CanvasConfigText::Missing,
        Err(_) => return CanvasConfigText::Unreadable,
    };
    let folder = real_root.join(".aiden");
    let file = real_root.join(CANVAS_CONFIG_PATH);
    if !file.starts_with(&real_root) {
        return CanvasConfigText::Unreadable;
    }
    for (entry, is_folder) in [(&folder, true), (&file, false)] {
        let info = match std::fs::symlink_metadata(entry) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return CanvasConfigText::Missing,
            Err(_) => return CanvasConfigText::Unreadable,
        };
        if info.file_type().is_symlink() {
            return CanvasConfigText::Link;
        }
        if is_folder {
            if !info.is_dir() {
                return CanvasConfigText::Unreadable;
            }
        } else {
            if !info.is_file() {
                return CanvasConfigText::Unreadable;
            }
            if info.len() > CANVAS_CONFIG_MAX_BYTES as u64 {
                return CanvasConfigText::TooLarge;
            }
        }
    }
    let bytes = match read_regular_file(&file, Some(CANVAS_CONFIG_MAX_BYTES as u64), None) {
        Ok(b) => b,
        Err(_) => return CanvasConfigText::Unreadable,
    };
    CanvasConfigText::Ok { text: String::from_utf8_lossy(&bytes).into_owned() }
}

/// Reads and parses `.aiden/canvas.json`, returning `None` when missing, unsafe, or invalid.
pub fn read_canvas_config(workspace_root: &Path) -> Option<CanvasConfig> {
    match read_canvas_config_text(workspace_root) {
        CanvasConfigText::Ok { text } => parse_canvas_config(&text),
        _ => None,
    }
}

/// Saves a monorepo choice into `.aiden/canvas.json`, merging into the existing raw object and
/// preserving all unknown fields, entries, and formatting.
pub async fn save_canvas_config_app<'a>(
    workspace_root: &Path,
    choice: &SaveCanvasConfigChoice,
    before_write: Option<Box<dyn FnOnce() -> BoxFuture<'a, ()> + Send + 'a>>,
) -> Result<SaveCanvasConfigOutcome, String> {
    if !is_safe_workspace_relative_path(&choice.root, None) || !is_safe_script_name(&choice.script) {
        return Err("That app root or script can't be saved.".to_owned());
    }
    let read = read_canvas_config_text(workspace_root);
    let (mut raw, expected_sha256): (Object, Option<String>) = match read {
        CanvasConfigText::Missing => {
            let mut obj = Object::new();
            obj.insert("version", Value::from(CANVAS_CONFIG_VERSION));
            obj.insert("apps", Value::Array(Vec::new()));
            (obj, None)
        }
        CanvasConfigText::Link => {
            return Err(format!("{CANVAS_CONFIG_PATH} can't be read safely (link), so the choice wasn't saved."));
        }
        CanvasConfigText::TooLarge => {
            return Err(format!("{CANVAS_CONFIG_PATH} can't be read safely (too-large), so the choice wasn't saved."));
        }
        CanvasConfigText::Unreadable => {
            return Err(format!("{CANVAS_CONFIG_PATH} can't be read safely (unreadable), so the choice wasn't saved."));
        }
        CanvasConfigText::Ok { text } => match inspect_canvas_config(&text) {
            CanvasConfigInspection::UnsupportedVersion { .. } => {
                return Ok(SaveCanvasConfigOutcome::UnknownVersion);
            }
            CanvasConfigInspection::Invalid => {
                return Err(format!("{CANVAS_CONFIG_PATH} isn't valid JSON, so the choice wasn't saved."));
            }
            CanvasConfigInspection::Ok { raw, .. } => {
                if let Some(apps_val) = raw.get("apps")
                    && !apps_val.is_array()
                {
                    return Err(format!(
                        "{CANVAS_CONFIG_PATH} has an apps field that isn't a list, so the choice wasn't saved."
                    ));
                }
                let hash = sha256_hex(text.as_bytes());
                (raw, Some(hash))
            }
        },
    };

    let mut apps = match raw.get("apps").and_then(Value::as_array) {
        Some(list) => list.clone(),
        None => Vec::new(),
    };
    let mut updated_existing = false;
    for candidate in &mut apps {
        if let Some(obj) = candidate.as_object_mut()
            && obj.get("root").and_then(Value::as_str) == Some(choice.root.as_str())
        {
            obj.insert("script", Value::from(choice.script.as_str()));
            updated_existing = true;
            break;
        }
    }
    if !updated_existing {
        let mut entry = Object::new();
        entry.insert("root", Value::from(choice.root.as_str()));
        entry.insert("script", Value::from(choice.script.as_str()));
        apps.push(Value::Object(entry));
    }
    raw.insert("apps", Value::Array(apps));

    if let Some(hook) = before_write {
        hook().await;
    }

    let serialized = format!("{}\n", aiden_json::to_string_indent(&Value::Object(raw), "  "));
    let expected = Some(expected_sha256.as_deref());
    let options = ConfinedWriteOptions { expected_sha256: expected, follow_links: false, signal: None, observer: None };
    write_confined_workspace_text(workspace_root, CANVAS_CONFIG_PATH, &serialized, options)
        .map_err(|e| e.to_string())?;
    Ok(SaveCanvasConfigOutcome::Saved)
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

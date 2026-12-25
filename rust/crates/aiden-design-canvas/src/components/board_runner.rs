//! Board Vite dev-server runner core & CLI config parsing
//! (`main/services/design-canvas/components/board-runner-core.ts` & `board-runner.ts`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::Child;
use tokio::sync::Mutex as AsyncMutex;

use super::common::{
    is_path_inside, normalize_lexical, relative_path, resolve_path, sha256_hex, to_posix_string, write_file_0600,
    write_file_atomic_0600,
};

/// Exact esbuild bundle of `main/services/design-canvas/components/board-runner.ts`
/// matching `scripts/build-electron.mjs`.
pub const DESIGN_BOARD_RUNNER_MJS: &str = include_str!("../../resources/design-board-runner.mjs");

/// Materializes the embedded `design-board-runner.mjs` bundle into `dir` under a
/// content-addressed filename with `0600` permissions (idempotent and atomic).
pub fn materialize_board_runner_script(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let hash = sha256_hex(DESIGN_BOARD_RUNNER_MJS.as_bytes());
    let path = dir.join(format!("design-board-runner-{}.mjs", &hash[..16]));
    let already_valid = match std::fs::symlink_metadata(&path) {
        Ok(meta)
            if meta.is_file()
                && !meta.file_type().is_symlink()
                && meta.len() == DESIGN_BOARD_RUNNER_MJS.len() as u64 =>
        {
            std::fs::read(&path).ok().as_deref() == Some(DESIGN_BOARD_RUNNER_MJS.as_bytes())
        }
        _ => false,
    };
    if !already_valid {
        write_file_atomic_0600(&path, DESIGN_BOARD_RUNNER_MJS.as_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Mandatory `server.fs.deny` patterns enforced on every board Vite server.
pub const BOARD_FS_DENY: [&str; 9] = [
    ".env",
    ".env.*",
    "*.{crt,pem}",
    "**/.git/**",
    "**/.ssh/**",
    "**/.aws/**",
    "**/.gnupg/**",
    "**/.npmrc",
    "**/.netrc",
];

const CONFLICTING_PLUGIN_PREFIXES: [&str; 12] = [
    "tanstack-router",
    "tanstack-start",
    "react-router",
    "remix",
    "vike",
    "nitro",
    "astro",
    "sveltekit",
    "nuxt",
    "vite-plugin-ssr",
    "vite-plugin-pwa",
    "vite:legacy",
];

const REACT_PLUGIN_NAMES: [&str; 4] = ["vite:react-babel", "vite:react-swc", "vite:react-oxc", "vite:react-refresh"];

const DISABLED_ENV_PREFIX: &str = "__AIDEN_DISABLED_ENV_PREFIX__";
const BUNDLED_PROCESS_ENV_DEFINE: &str = r#"{"NODE_ENV":"development"}"#;

/// Minimal representation of a Vite plugin entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VitePluginLike {
    /// Plugin name.
    pub name: Option<String>,
}

/// Nested Vite plugin input supporting arrays and falsy/null entries (`flattenVitePlugins`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VitePluginInput {
    /// One plugin object.
    Plugin(VitePluginLike),
    /// Nested list of plugin inputs.
    List(Vec<VitePluginInput>),
    /// Falsy/null/ignored entry.
    Falsy,
}

/// Recursively flattens nested arrays and falsy entries in Vite `config.plugins`.
pub fn flatten_vite_plugins(raw: &[VitePluginInput]) -> Vec<VitePluginLike> {
    fn visit(item: &VitePluginInput, out: &mut Vec<VitePluginLike>) {
        match item {
            VitePluginInput::Falsy => {}
            VitePluginInput::Plugin(p) => out.push(p.clone()),
            VitePluginInput::List(children) => {
                for child in children {
                    visit(child, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    for item in raw {
        visit(item, &mut out);
    }
    out
}

/// Strips router/SSR/PWA/legacy plugins while keeping React, Tailwind, CSS, and Aiden plugins.
pub fn strip_conflicting_plugins(plugins: &[VitePluginLike]) -> Vec<VitePluginLike> {
    plugins
        .iter()
        .filter(|plugin| {
            let Some(ref name) = plugin.name else {
                return true;
            };
            if name.is_empty() {
                return true;
            }
            let lower = name.to_ascii_lowercase();
            !CONFLICTING_PLUGIN_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
        })
        .cloned()
        .collect()
}

/// Whether the flattened plugin list includes any React transform / Fast Refresh plugin.
pub fn has_react_vite_plugin(plugins: &[VitePluginLike]) -> bool {
    plugins.iter().any(|plugin| {
        let Some(ref name) = plugin.name else {
            return false;
        };
        REACT_PLUGIN_NAMES.iter().any(|m| name == m || name.starts_with(&format!("{m}:")))
    })
}

/// Configuration for [`create_board_serve_guard`].
#[derive(Debug, Clone)]
pub struct BoardServeGuardInput {
    /// Workspace root realpaths subjected to credential rules.
    pub workspaces: Vec<PathBuf>,
    /// Allowed served realpaths.
    pub served: Vec<PathBuf>,
    /// Allowed realpaths exempt from credential checks (e.g. cacheDir, node_modules, vite client, shims).
    pub unruled: Vec<PathBuf>,
    /// `.aiden/canvas` directories exempt from hidden-dir refusal (still checking nested `.env*` credentials).
    pub canvas_exempt_dirs: Vec<PathBuf>,
}

/// Guard matching 3d's `servedFileGuard`: checks BOTH `normalize_lexical(file)` and `canonicalize(file)`.
#[derive(Debug, Clone)]
pub struct BoardServeGuard {
    workspaces: Vec<PathBuf>,
    served: Vec<PathBuf>,
    unruled: Vec<PathBuf>,
    canvas_exempt_dirs: Vec<PathBuf>,
}

impl BoardServeGuard {
    fn within(dirs: &[PathBuf], file: &Path) -> bool {
        dirs.iter().any(|dir| is_path_inside(dir, file))
    }

    fn ruled_away(&self, file: &Path, kind: ProtectedPathFinalKind) -> bool {
        if Self::within(&self.unruled, file) {
            return false;
        }
        if let Some(exempt) = self.canvas_exempt_dirs.iter().find(|dir| is_path_inside(dir, file)) {
            let sub = to_posix_string(&relative_path(exempt, file));
            if sub.is_empty() {
                return false;
            }
            return is_protected_credential_path(&sub, kind);
        }
        if let Some(base) = self.workspaces.iter().find(|dir| is_path_inside(dir, file)) {
            let rel = to_posix_string(&relative_path(base, file));
            return is_protected_credential_path(&rel, kind);
        }
        false
    }

    /// Returns `true` when `file` MUST be refused (403 / load error).
    pub fn is_refused(&self, file: &Path) -> bool {
        let Ok(real) = std::fs::canonicalize(file) else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(&real) else {
            return false;
        };
        let kind = if meta.is_dir() { ProtectedPathFinalKind::Directory } else { ProtectedPathFinalKind::File };
        if !Self::within(&self.served, &real) && !Self::within(&self.unruled, &real) {
            return true;
        }
        let lexical = normalize_lexical(file);
        self.ruled_away(&lexical, kind) || self.ruled_away(&real, kind)
    }
}

/// Creates a board serve guard (`createBoardServeGuard`).
pub fn create_board_serve_guard(input: BoardServeGuardInput) -> BoardServeGuard {
    BoardServeGuard {
        workspaces: input.workspaces,
        served: input.served,
        unruled: input.unruled,
        canvas_exempt_dirs: input.canvas_exempt_dirs,
    }
}

/// Expected invariants for [`assert_resolved_board_config`].
pub struct BoardConfigExpected<'a> {
    /// Expected `cacheDir` path.
    pub cache_dir: &'a Path,
    /// Optional app root realpath (also default `envDir`).
    pub app_real: Option<&'a Path>,
    /// Optional workspace root realpath.
    pub workspace_real: Option<&'a Path>,
    /// Optional expected `publicDir` (`Some(None)` = `false`, `Some(Some(p))` = path `p`).
    pub public_dir: Option<Option<&'a Path>>,
    /// Optional expected `envDir` (`Some(None)` = `false`, `Some(Some(p))` = path `p`).
    pub env_dir: Option<Option<&'a Path>>,
    /// True when validating `bundled-vite` mode (`envPrefix` + `define["process.env"]`).
    pub bundled_vite: bool,
    /// Optional expected `server.fs.allow` parent directories.
    pub fs_allow: Option<&'a [PathBuf]>,
    /// Optional serve guard for `resolve.alias` checks.
    pub guard: Option<&'a BoardServeGuard>,
}

fn is_candidate_allowed(candidate: &Path, allowed_dirs: &[PathBuf], guard: &BoardServeGuard) -> bool {
    if !allowed_dirs.iter().any(|dir| is_path_inside(dir, candidate)) {
        return false;
    }
    if guard.is_refused(candidate) {
        return false;
    }
    match std::fs::canonicalize(candidate) {
        Ok(real) => {
            if !allowed_dirs.iter().any(|dir| is_path_inside(dir, &real)) {
                return false;
            }
            if guard.is_refused(&real) {
                return false;
            }
        }
        Err(_) => {
            let mut ancestor = candidate.parent().map(Path::to_path_buf);
            while let Some(anc) = ancestor {
                if let Ok(anc_real) = std::fs::canonicalize(&anc) {
                    if !allowed_dirs.iter().any(|dir| is_path_inside(dir, &anc_real)) {
                        return false;
                    }
                    break;
                }
                let next = anc.parent().map(Path::to_path_buf);
                if next.as_deref() == Some(anc.as_path()) {
                    break;
                }
                ancestor = next;
            }
        }
    }
    true
}

fn is_alias_replacement_safe(
    replacement: &serde_json::Value,
    app_real: &Path,
    workspace_real: &Path,
    fs_allow: &[PathBuf],
    guard: &BoardServeGuard,
    is_regex: bool,
) -> bool {
    let Some(raw) = replacement.as_str() else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let probe = if is_regex { trimmed.replace("$$", "$") } else { trimmed.to_owned() };
    if probe.starts_with("file:") {
        let Ok(url) = url::Url::parse(&probe) else {
            return false;
        };
        let Ok(candidate) = url.to_file_path() else {
            return false;
        };
        return is_candidate_allowed(&candidate, fs_allow, guard);
    }
    if let Some(rest) = probe.strip_prefix("/@fs/") {
        let candidate = resolve_path(Path::new("/"), rest);
        return is_candidate_allowed(&candidate, fs_allow, guard);
    }
    if probe.starts_with('.') {
        let candidate = resolve_path(app_real, &probe);
        return is_candidate_allowed(&candidate, fs_allow, guard);
    }
    let probe_path = Path::new(&probe);
    if probe_path.is_absolute() {
        let direct = normalize_lexical(probe_path);
        if is_candidate_allowed(&direct, fs_allow, guard) {
            return true;
        }
        let stripped = probe.trim_start_matches('/');
        let root_rel = resolve_path(app_real, stripped);
        if is_path_inside(workspace_real, &root_rel)
            && root_rel.exists()
            && is_candidate_allowed(&root_rel, &[workspace_real.to_path_buf()], guard)
        {
            return true;
        }
        return false;
    }
    true
}

/// Verifies resolved Vite config matches all required board safety invariants (`assertResolvedBoardConfig`).
pub fn assert_resolved_board_config(cfg: &serde_json::Value, expected: &BoardConfigExpected<'_>) -> Result<(), String> {
    let server = cfg.get("server").and_then(serde_json::Value::as_object);
    if cfg.get("base").and_then(serde_json::Value::as_str) != Some("/") {
        return Err(format!("board-config-refused: base={}", cfg.get("base").unwrap_or(&serde_json::Value::Null)));
    }
    let cache_dir_ok = cfg
        .get("cacheDir")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|c| normalize_lexical(Path::new(c)) == normalize_lexical(expected.cache_dir));
    if !cache_dir_ok {
        return Err(format!(
            "board-config-refused: cacheDir={}",
            cfg.get("cacheDir").unwrap_or(&serde_json::Value::Null)
        ));
    }

    if let Some(expected_pub) = expected.public_dir {
        let pub_val = cfg.get("publicDir");
        let is_off =
            pub_val == Some(&serde_json::Value::Bool(false)) || pub_val.and_then(serde_json::Value::as_str) == Some("");
        match expected_pub {
            None => {
                if !is_off {
                    return Err(format!(
                        "board-config-refused: publicDir={}",
                        pub_val.unwrap_or(&serde_json::Value::Null)
                    ));
                }
            }
            Some(expected_path) => {
                if !is_off {
                    let ok = pub_val
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|p| normalize_lexical(Path::new(p)) == normalize_lexical(expected_path));
                    if !ok {
                        return Err(format!(
                            "board-config-refused: publicDir={}",
                            pub_val.unwrap_or(&serde_json::Value::Null)
                        ));
                    }
                }
            }
        }
    }

    let expected_env_dir = expected.env_dir.or_else(|| expected.app_real.map(Some));
    if let Some(env_expect) = expected_env_dir {
        let env_val = cfg.get("envDir");
        match env_expect {
            None => {
                if env_val != Some(&serde_json::Value::Bool(false)) {
                    return Err(format!(
                        "board-config-refused: envDir={}",
                        env_val.unwrap_or(&serde_json::Value::Null)
                    ));
                }
            }
            Some(expected_path) => {
                let ok = env_val
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|p| normalize_lexical(Path::new(p)) == normalize_lexical(expected_path));
                if !ok {
                    return Err(format!(
                        "board-config-refused: envDir={}",
                        env_val.unwrap_or(&serde_json::Value::Null)
                    ));
                }
            }
        }
    }

    if expected.bundled_vite {
        let define_val = cfg
            .get("define")
            .and_then(serde_json::Value::as_object)
            .and_then(|d| d.get("process.env"))
            .and_then(serde_json::Value::as_str);
        if define_val != Some(BUNDLED_PROCESS_ENV_DEFINE) {
            return Err(format!("board-config-refused: define.process.env={define_val:?}"));
        }
        if cfg.get("envPrefix").and_then(serde_json::Value::as_str) != Some(DISABLED_ENV_PREFIX) {
            return Err(format!(
                "board-config-refused: envPrefix={}",
                cfg.get("envPrefix").unwrap_or(&serde_json::Value::Null)
            ));
        }
    }

    let host = server.and_then(|s| s.get("host")).and_then(serde_json::Value::as_str);
    if host != Some("127.0.0.1") {
        return Err(format!("board-config-refused: host={host:?}"));
    }
    if server.and_then(|s| s.get("https")).is_some_and(|v| !v.is_null() && v != &serde_json::Value::Bool(false)) {
        return Err("board-config-refused: https".to_owned());
    }
    if server.and_then(|s| s.get("proxy")).and_then(serde_json::Value::as_object).is_some_and(|p| !p.is_empty()) {
        return Err("board-config-refused: proxy".to_owned());
    }
    if server.and_then(|s| s.get("open")).is_some_and(|v| !v.is_null() && v != &serde_json::Value::Bool(false)) {
        return Err("board-config-refused: open".to_owned());
    }
    if server.and_then(|s| s.get("cors")).is_some_and(|v| !v.is_null() && v != &serde_json::Value::Bool(false)) {
        return Err("board-config-refused: cors".to_owned());
    }
    if let Some(allowed) = server.and_then(|s| s.get("allowedHosts")) {
        if allowed == &serde_json::Value::Bool(true) {
            return Err("board-config-refused: allowedHosts".to_owned());
        }
        if let Some(arr) = allowed.as_array() {
            for item in arr {
                let valid = item.as_str().is_some_and(|h| {
                    matches!(h.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
                });
                if !valid {
                    return Err(format!("board-config-refused: allowedHosts={item}"));
                }
            }
        }
    }
    if server.and_then(|s| s.get("headers")).and_then(serde_json::Value::as_object).is_some_and(|h| !h.is_empty()) {
        return Err("board-config-refused: headers".to_owned());
    }
    if server.and_then(|s| s.get("origin")).is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.is_empty())) {
        return Err(format!("board-config-refused: origin={:?}", server.and_then(|s| s.get("origin"))));
    }
    if let Some(ws) = server.and_then(|s| s.get("ws"))
        && !ws.is_null()
        && ws != &serde_json::Value::Bool(false)
        && ws.as_object().and_then(|o| o.get("host")).and_then(serde_json::Value::as_str) != Some("127.0.0.1")
    {
        return Err("board-config-refused: ws".to_owned());
    }
    let hmr = server.and_then(|s| s.get("hmr"));
    if hmr != Some(&serde_json::Value::Bool(false))
        && hmr.and_then(serde_json::Value::as_object).and_then(|o| o.get("host")).and_then(serde_json::Value::as_str)
            != Some("127.0.0.1")
    {
        return Err("board-config-refused: hmr".to_owned());
    }

    if let Some(fs_allow) = expected.fs_allow {
        let Some(fs_cfg) = server.and_then(|s| s.get("fs")).and_then(serde_json::Value::as_object) else {
            return Err("board-config-refused: fs.strict".to_owned());
        };
        if fs_cfg.get("strict") != Some(&serde_json::Value::Bool(true)) {
            return Err("board-config-refused: fs.strict".to_owned());
        }
        let Some(allow_arr) = fs_cfg.get("allow").and_then(serde_json::Value::as_array) else {
            return Err("board-config-refused: fs.allow".to_owned());
        };
        for entry in allow_arr {
            let Some(s) = entry.as_str() else {
                return Err("board-config-refused: fs.allow".to_owned());
            };
            let resolved_entry = normalize_lexical(Path::new(s));
            if !fs_allow.iter().any(|dir| is_path_inside(dir, &resolved_entry)) {
                return Err(format!("board-config-refused: fs.allow={}", resolved_entry.display()));
            }
        }
        let Some(deny_arr) = fs_cfg.get("deny").and_then(serde_json::Value::as_array) else {
            return Err("board-config-refused: fs.deny".to_owned());
        };
        let deny_set: HashSet<&str> = deny_arr.iter().filter_map(serde_json::Value::as_str).collect();
        for req in BOARD_FS_DENY {
            if !deny_set.contains(req) {
                return Err(format!("board-config-refused: fs.deny missing {req}"));
            }
        }
    }

    if let (Some(app_real), Some(fs_allow), Some(guard)) = (expected.app_real, expected.fs_allow, expected.guard)
        && let Some(raw_alias) = cfg.get("resolve").and_then(|r| r.get("alias"))
    {
        let ws_real = expected.workspace_real.unwrap_or(app_real);
        if let Some(arr) = raw_alias.as_array() {
            for entry in arr {
                if let Some(obj) = entry.as_object()
                    && let Some(rep) = obj.get("replacement")
                {
                    let is_re = obj.get("isRegex").and_then(serde_json::Value::as_bool).unwrap_or(false);
                    if !is_alias_replacement_safe(rep, app_real, ws_real, fs_allow, guard, is_re) {
                        return Err(format!("board-config-refused: resolve.alias={rep}"));
                    }
                }
            }
        } else if let Some(obj) = raw_alias.as_object() {
            for val in obj.values() {
                if !is_alias_replacement_safe(val, app_real, ws_real, fs_allow, guard, false) {
                    return Err(format!("board-config-refused: resolve.alias={val}"));
                }
            }
        }
    }

    Ok(())
}

/// TCP listening address descriptor for [`assert_listening_loopback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningAddress {
    /// Bound host/IP string.
    pub address: String,
    /// Bound TCP port.
    pub port: u16,
}

/// Server descriptor inspected by [`assert_listening_loopback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningServerInfo {
    /// True if the server is TLS (`tls.Server`).
    pub is_tls: bool,
    /// Bound TCP address, or `None` for non-TCP / unbound sockets.
    pub address: Option<ListeningAddress>,
}

/// Verified `127.0.0.1` loopback binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackBinding {
    /// Always `"127.0.0.1"`.
    pub host: String,
    /// Bound TCP port.
    pub port: u16,
}

/// Verifies `server` is NOT TLS and is bound strictly to `127.0.0.1` (and `expected_port` when > 0).
pub fn assert_listening_loopback(
    server: Option<&ListeningServerInfo>,
    expected_port: u16,
) -> Result<LoopbackBinding, String> {
    let Some(srv) = server else {
        return Err("board-config-refused: missing httpServer".to_owned());
    };
    if srv.is_tls {
        return Err("board-config-refused: tls server".to_owned());
    }
    let Some(ref addr) = srv.address else {
        return Err("board-config-refused: non-tcp address".to_owned());
    };
    if addr.address != "127.0.0.1" {
        return Err(format!("board-config-refused: non-loopback {}", addr.address));
    }
    if expected_port > 0 && addr.port != expected_port {
        return Err(format!("board-config-refused: port {} !== {expected_port}", addr.port));
    }
    Ok(LoopbackBinding { host: "127.0.0.1".to_owned(), port: addr.port })
}

// ---------------------------------------------------------------------------
// Strictly O(n) single-pass `next/font/google` import rewriter
// ---------------------------------------------------------------------------

fn is_js_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_js_ident_part(b: u8) -> bool {
    is_js_ident_start(b) || b.is_ascii_digit()
}

fn is_js_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 11 | 12)
}

fn next_char_end(s: &str, byte_idx: usize) -> usize {
    if byte_idx >= s.len() {
        return s.len();
    }
    s[byte_idx..].chars().next().map(|c| byte_idx + c.len_utf8()).unwrap_or(s.len())
}

fn skip_ws_and_comments(code: &str, start: usize) -> usize {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut i = start;
    while i < len {
        let b = bytes[i];
        if is_js_ws(b) {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            if let Some(rel) = code[i..].find("*/") {
                i += rel + 2;
            } else {
                i = len;
            }
            continue;
        }
        break;
    }
    i
}

fn read_ident(code: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = code.as_bytes();
    if start >= bytes.len() || !is_js_ident_start(bytes[start]) {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() && is_js_ident_part(bytes[i]) {
        i += 1;
    }
    Some((&code[start..i], i))
}

fn read_quoted_string(code: &str, start: usize) -> Option<(String, usize)> {
    let bytes = code.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    let quote = bytes[start];
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut i = start + 1;
    let mut value = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            if i + 1 < bytes.len() {
                let next_end = next_char_end(code, i + 1);
                value.push_str(&code[i + 1..next_end]);
                i = next_end;
                continue;
            }
            return None;
        }
        if b == quote {
            return Some((value, i + 1));
        }
        if b == b'\n' || b == b'\r' {
            return None;
        }
        let next_end = next_char_end(code, i);
        value.push_str(&code[i..next_end]);
        i = next_end;
    }
    None
}

/// Strictly O(n) single-pass rewriter for `next/font/google` imports (`rewriteNextFontGoogleImports`).
pub fn rewrite_next_font_google_imports(code: &str) -> String {
    if !code.contains("next/font/google") {
        return code.to_owned();
    }
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 64);
    let mut changed = false;
    let mut helper_counter = 0usize;
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];

        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            out.push_str(&code[start..i]);
            continue;
        }

        // Block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            if let Some(rel) = code[i..].find("*/") {
                i += rel + 2;
            } else {
                i = len;
            }
            out.push_str(&code[start..i]);
            continue;
        }

        // Quoted string literal
        if b == b'"' || b == b'\'' {
            let start = i;
            let quote = b;
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' {
                    i = next_char_end(code, i + 1);
                    continue;
                }
                i = next_char_end(code, i);
                if c == quote {
                    break;
                }
            }
            out.push_str(&code[start..i]);
            continue;
        }

        // Template literal
        if b == b'`' {
            let start = i;
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' {
                    i = next_char_end(code, i + 1);
                    continue;
                }
                i = next_char_end(code, i);
                if c == b'`' {
                    break;
                }
            }
            out.push_str(&code[start..i]);
            continue;
        }

        // Candidate `import` keyword
        if b == b'i'
            && code[i..].starts_with("import")
            && (i == 0 || (!is_js_ident_part(bytes[i - 1]) && bytes[i - 1] != b'.'))
            && (i + 6 >= len || !is_js_ident_part(bytes[i + 6]))
        {
            let stmt_start = i;
            let mut pos = skip_ws_and_comments(code, i + 6);

            // Skip `import type { ... }` / `import type * ...`
            if let Some((word, end)) = read_ident(code, pos)
                && word == "type"
            {
                let after_type = skip_ws_and_comments(code, end);
                if after_type < len && (bytes[after_type] == b'{' || bytes[after_type] == b'*') {
                    out.push_str(&code[stmt_start..end]);
                    i = end;
                    continue;
                }
            }

            // Case A: `import { ... } from "next/font/google"`
            if pos < len && bytes[pos] == b'{' {
                pos += 1;
                let mut specifiers: Vec<(String, String)> = Vec::new();
                let mut ok = true;
                while pos < len {
                    pos = skip_ws_and_comments(code, pos);
                    if pos < len && bytes[pos] == b'}' {
                        pos += 1;
                        break;
                    }
                    let Some((first_val, first_end)) = read_ident(code, pos) else {
                        ok = false;
                        break;
                    };
                    pos = skip_ws_and_comments(code, first_end);
                    let mut is_type_spec = false;
                    let mut imported = first_val.to_owned();
                    if first_val == "type"
                        && pos < len
                        && is_js_ident_start(bytes[pos])
                        && let Some((actual_val, actual_end)) = read_ident(code, pos)
                        && actual_val != "as"
                    {
                        is_type_spec = true;
                        imported = actual_val.to_owned();
                        pos = skip_ws_and_comments(code, actual_end);
                    }
                    let mut local = imported.clone();
                    if let Some((maybe_as, as_end)) = read_ident(code, pos)
                        && maybe_as == "as"
                    {
                        pos = skip_ws_and_comments(code, as_end);
                        let Some((alias_val, alias_end)) = read_ident(code, pos) else {
                            ok = false;
                            break;
                        };
                        local = alias_val.to_owned();
                        pos = skip_ws_and_comments(code, alias_end);
                    }
                    if !is_type_spec {
                        specifiers.push((imported, local));
                    }
                    if pos < len && bytes[pos] == b',' {
                        pos += 1;
                        continue;
                    }
                    if pos < len && bytes[pos] == b'}' {
                        pos += 1;
                        break;
                    }
                    ok = false;
                    break;
                }

                if ok && !specifiers.is_empty() {
                    pos = skip_ws_and_comments(code, pos);
                    if let Some((from_kw, from_end)) = read_ident(code, pos)
                        && from_kw == "from"
                    {
                        pos = skip_ws_and_comments(code, from_end);
                        if let Some((mod_val, mod_end)) = read_quoted_string(code, pos)
                            && (mod_val == "next/font/google" || mod_val == "next/font/google.js")
                        {
                            pos = mod_end;
                            let after_semi = skip_ws_and_comments(code, pos);
                            if after_semi < len && bytes[after_semi] == b';' {
                                pos = after_semi + 1;
                            }
                            let fn_alias = format!("__aidenGF_{helper_counter}");
                            helper_counter += 1;
                            let decls: Vec<String> = specifiers
                                .into_iter()
                                .map(|(imp, loc)| {
                                    let imp_json = serde_json::to_string(&imp).unwrap_or_else(|_| format!("\"{imp}\""));
                                    format!("const {loc} = {fn_alias}({imp_json});")
                                })
                                .collect();
                            out.push_str(&format!(
                                "import {{ __aidenCreateGoogleFont as {fn_alias} }} from \"next/font/google\"; {}",
                                decls.join(" ")
                            ));
                            changed = true;
                            i = pos;
                            continue;
                        }
                    }
                }

                let advance = pos.max(stmt_start + 6);
                out.push_str(&code[stmt_start..advance]);
                i = advance;
                continue;
            }

            // Case B: `import * as fonts from "next/font/google"`
            if pos < len && bytes[pos] == b'*' {
                pos = skip_ws_and_comments(code, pos + 1);
                if let Some((as_kw, as_end)) = read_ident(code, pos)
                    && as_kw == "as"
                {
                    pos = skip_ws_and_comments(code, as_end);
                    if let Some((ns_val, ns_end)) = read_ident(code, pos) {
                        pos = skip_ws_and_comments(code, ns_end);
                        if let Some((from_kw, from_end)) = read_ident(code, pos)
                            && from_kw == "from"
                        {
                            pos = skip_ws_and_comments(code, from_end);
                            if let Some((mod_val, mod_end)) = read_quoted_string(code, pos)
                                && (mod_val == "next/font/google" || mod_val == "next/font/google.js")
                            {
                                pos = mod_end;
                                let after_semi = skip_ws_and_comments(code, pos);
                                if after_semi < len && bytes[after_semi] == b';' {
                                    pos = after_semi + 1;
                                }
                                out.push_str(&format!(
                                    "import {{ __aidenGoogleFontNamespace as {ns_val} }} from \"next/font/google\";"
                                ));
                                changed = true;
                                i = pos;
                                continue;
                            }
                        }
                    }
                }
                let advance = pos.max(stmt_start + 6);
                out.push_str(&code[stmt_start..advance]);
                i = advance;
                continue;
            }

            out.push_str("import");
            i += 6;
            continue;
        }

        let next_end = next_char_end(code, i);
        out.push_str(&code[i..next_end]);
        i = next_end;
    }

    if changed { out } else { code.to_owned() }
}

/// Parses `--config <path>` from CLI argv (`board-runner.ts`).
pub fn parse_config_arg(argv: &[String]) -> Result<PathBuf, String> {
    let idx =
        argv.iter().position(|a| a == "--config").ok_or_else(|| "Missing --config <path> argument.".to_owned())?;
    let file = argv.get(idx + 1).ok_or_else(|| "Missing --config <path> argument.".to_owned())?;
    if file.is_empty() {
        return Err("Missing --config <path> argument.".to_owned());
    }
    Ok(PathBuf::from(file))
}

// ---------------------------------------------------------------------------
// Real Vite dev-server launcher via standalone `node`
// ---------------------------------------------------------------------------

/// Mode for [`BoardRunnerOptions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoardRunnerMode {
    /// Use the app's own Vite and `vite.config.*`.
    #[default]
    AppVite,
    /// Use Aiden's bundled Vite + `@vitejs/plugin-react` + Next.js shims + confined `tsconfig.json` paths.
    BundledVite,
}

/// Options for [`start_board_vite_server`].
#[derive(Debug, Clone)]
pub struct BoardRunnerOptions {
    /// Runner mode (`app-vite` default).
    pub mode: BoardRunnerMode,
    /// Workspace root path.
    pub workspace_root: PathBuf,
    /// App root path.
    pub app_root: PathBuf,
    /// Dedicated userData cache directory.
    pub cache_dir: PathBuf,
    /// Resolved `vite` Node entrypoint path.
    pub vite_entry: PathBuf,
    /// Vite major version (5..=8).
    pub vite_major: u32,
    /// Desired loopback port (`0` for ephemeral).
    pub port: u16,
    /// Optional absolute path to `.aiden/canvas/setup.*`.
    pub setup_file: Option<PathBuf>,
    /// Optional `optimizeDeps.entries` list.
    pub entries: Vec<String>,
    /// Bundled-vite `shims/next` directory.
    pub shims_dir: Option<PathBuf>,
    /// Bundled-vite `@vitejs/plugin-react` entrypoint.
    pub react_plugin_entry: Option<PathBuf>,
    /// Bundled-vite `node_modules` directory.
    pub runtime_node_modules_dir: Option<PathBuf>,
    /// Optional standalone `node` binary override (defaults to `"node"`).
    pub node_binary: Option<PathBuf>,
    /// Optional test flag to spy on `.env*` `fs.statSync` / `fs.readFileSync` calls during startup.
    pub spy_env_touches: bool,
}

/// Result of `StartedBoardServer::transform_request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformedModule {
    /// Transformed JavaScript code.
    pub code: String,
    /// Source map `sources` entries (if present).
    pub sources: Vec<String>,
}

/// Live handle to a started loopback Vite component board server running the real
/// bundled `design-board-runner.mjs`.
pub struct StartedBoardServer {
    /// Always `"127.0.0.1"`.
    pub host: String,
    /// Bound TCP port.
    pub port: u16,
    /// Canonical origin (`http://127.0.0.1:<port>`).
    pub origin: String,
    /// Path to the materialized real `design-board-runner.mjs` executed by this server.
    pub runner_script: PathBuf,
    warnings: Arc<Mutex<Vec<String>>>,
    env_touches: Arc<Mutex<Vec<String>>>,
    child: AsyncMutex<Option<Child>>,
    temp_files: Vec<PathBuf>,
}

fn decode_http_chunked(mut raw: &str) -> String {
    let mut out = String::new();
    while let Some((size_hex, rest)) = raw.split_once("\r\n") {
        let size_clean = size_hex.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_clean, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        if rest.len() < size {
            out.push_str(rest);
            break;
        }
        out.push_str(&rest[..size]);
        raw = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

fn extract_inline_sourcemap_sources(code: &str) -> Vec<String> {
    const PREFIX: &str = "sourceMappingURL=data:application/json;base64,";
    let Some(idx) = code.rfind(PREFIX) else {
        return Vec::new();
    };
    let b64 = code[idx + PREFIX.len()..].lines().next().unwrap_or("").trim();
    let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&decoded) else {
        return Vec::new();
    };
    val.get("sources")
        .and_then(serde_json::Value::as_array)
        .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

const ENV_SPY_PRELOAD_MJS: &str = r#"import fs from "node:fs";
import path from "node:path";
const report = (p) => {
  try {
    const s = String(p);
    if (path.basename(s).startsWith(".env")) {
      process.stderr.write(`AIDEN_TEST_ENV_TOUCH ${s}\n`);
    }
  } catch {}
};
const origStatSync = fs.statSync;
fs.statSync = function patchedStatSync(p, ...rest) {
  report(p);
  return origStatSync.call(this, p, ...rest);
};
const origReadFileSync = fs.readFileSync;
fs.readFileSync = function patchedReadFileSync(p, ...rest) {
  report(p);
  return origReadFileSync.call(this, p, ...rest);
};
"#;

impl StartedBoardServer {
    /// Returns all `AIDEN_BOARD_WARN ...` lines emitted by the runner so far.
    pub fn warnings(&self) -> Vec<String> {
        self.warnings.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Returns any `.env*` files touched during startup/requests when `spy_env_touches` is enabled.
    pub fn env_touches(&self) -> Vec<String> {
        self.env_touches.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Fetches a transformed module over HTTP from the running Vite dev server.
    pub async fn transform_request(&self, url: &str) -> Result<Option<TransformedModule>, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.map_err(|e| e.to_string())?;
        let encoded = url.replace(' ', "%20");
        let req = format!("GET {encoded} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", self.port);
        stream.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
        let raw = String::from_utf8_lossy(&buf);
        let (head, raw_body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_ref(), ""));
        let mut lines = head.lines();
        let status_line = lines.next().unwrap_or("");
        let status = status_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        let body = if headers.get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
            decode_http_chunked(raw_body)
        } else {
            raw_body.to_owned()
        };
        match status {
            200 => {
                let sources = extract_inline_sourcemap_sources(&body);
                Ok(Some(TransformedModule { code: body, sources }))
            }
            404 => Ok(None),
            _ => Err(body),
        }
    }

    /// Gracefully shut down the Vite dev server via `SIGTERM`, returning its exit code,
    /// and clean up temporary runner files.
    pub async fn close_with_status(mut self) -> Result<Option<i32>, String> {
        let exit_code = if let Some(mut child) = self.child.lock().await.take() {
            if let Some(raw_pid) = child.id().and_then(|p| i32::try_from(p).ok())
                && let Some(pid) = rustix::process::Pid::from_raw(raw_pid)
            {
                let _ignored = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            }
            match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
                Ok(Ok(status)) => status.code(),
                _ => {
                    drop(child.kill().await);
                    child.wait().await.ok().and_then(|s| s.code())
                }
            }
        } else {
            None
        };
        for f in self.temp_files.drain(..) {
            drop(std::fs::remove_file(f));
        }
        Ok(exit_code)
    }

    /// Gracefully shut down the Vite dev server via `SIGTERM` and clean up temporary runner files.
    pub async fn close(self) -> Result<(), String> {
        let _ = self.close_with_status().await?;
        Ok(())
    }
}

impl Drop for StartedBoardServer {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.try_lock()
            && let Some(ref mut child) = *guard
        {
            drop(child.start_kill());
        }
        for f in &self.temp_files {
            drop(std::fs::remove_file(f));
        }
    }
}

/// Starts a confined, loopback-only Vite component board server via standalone `node`
/// executing the real bundled `design-board-runner.mjs`.
pub async fn start_board_vite_server(options: BoardRunnerOptions) -> Result<StartedBoardServer, String> {
    let cache_real = std::fs::canonicalize(&options.cache_dir).map_err(|e| e.to_string())?;
    let runner_script = materialize_board_runner_script(&cache_real)?;

    let run_id = uuid::Uuid::new_v4();
    let config_path = cache_real.join(format!("aiden-board-cfg-{run_id}.json"));
    let mut temp_files = vec![config_path.clone()];

    let mut cfg_map = serde_json::Map::new();
    cfg_map.insert(
        "mode".to_owned(),
        serde_json::json!(match options.mode {
            BoardRunnerMode::AppVite => "app-vite",
            BoardRunnerMode::BundledVite => "bundled-vite",
        }),
    );
    cfg_map.insert("workspaceRoot".to_owned(), serde_json::json!(options.workspace_root.to_string_lossy()));
    cfg_map.insert("appRoot".to_owned(), serde_json::json!(options.app_root.to_string_lossy()));
    cfg_map.insert("cacheDir".to_owned(), serde_json::json!(cache_real.to_string_lossy()));
    cfg_map.insert("viteEntry".to_owned(), serde_json::json!(options.vite_entry.to_string_lossy()));
    cfg_map.insert("viteMajor".to_owned(), serde_json::json!(options.vite_major));
    cfg_map.insert("port".to_owned(), serde_json::json!(options.port));
    if let Some(ref sf) = options.setup_file {
        cfg_map.insert("setupFile".to_owned(), serde_json::json!(sf.to_string_lossy()));
    }
    if !options.entries.is_empty() {
        cfg_map.insert("entries".to_owned(), serde_json::json!(options.entries));
    }
    if let Some(ref shims) = options.shims_dir {
        cfg_map.insert("shimsDir".to_owned(), serde_json::json!(shims.to_string_lossy()));
    }
    if let Some(ref rp) = options.react_plugin_entry {
        cfg_map.insert("reactPluginEntry".to_owned(), serde_json::json!(rp.to_string_lossy()));
    }
    if let Some(ref nm) = options.runtime_node_modules_dir {
        cfg_map.insert("runtimeNodeModulesDir".to_owned(), serde_json::json!(nm.to_string_lossy()));
    }
    let cfg_bytes = serde_json::to_vec(&serde_json::Value::Object(cfg_map)).map_err(|e| e.to_string())?;
    write_file_0600(&config_path, &cfg_bytes).map_err(|e| e.to_string())?;

    let spy_preload_url = if options.spy_env_touches {
        let preload_path = cache_real.join(format!("aiden-board-spy-{run_id}.mjs"));
        write_file_0600(&preload_path, ENV_SPY_PRELOAD_MJS.as_bytes()).map_err(|e| {
            drop(std::fs::remove_file(&config_path));
            e.to_string()
        })?;
        temp_files.push(preload_path.clone());
        let url = url::Url::from_file_path(&preload_path).map_err(|()| "invalid spy preload path".to_owned())?;
        Some(url.to_string())
    } else {
        None
    };

    let node_bin = options.node_binary.unwrap_or_else(|| PathBuf::from("node"));
    let mut cmd = tokio::process::Command::new(&node_bin);
    if let Some(ref preload_url) = spy_preload_url {
        cmd.arg("--import").arg(preload_url);
    }
    let cwd = std::fs::canonicalize(&options.app_root).unwrap_or_else(|_| options.app_root.clone());
    cmd.arg(&runner_script)
        .arg("--config")
        .arg(&config_path)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn()).map_err(|e| {
        for f in &temp_files {
            drop(std::fs::remove_file(f));
        }
        format!("failed to spawn node board runner: {e}")
    })?;

    let Some(stdout) = child.stdout.take() else {
        drop(child.kill().await);
        for f in &temp_files {
            drop(std::fs::remove_file(f));
        }
        return Err("missing child stdout".to_owned());
    };
    let Some(stderr) = child.stderr.take() else {
        drop(child.kill().await);
        for f in &temp_files {
            drop(std::fs::remove_file(f));
        }
        return Err("missing child stderr".to_owned());
    };

    let mut out_reader = BufReader::new(stdout);
    let mut err_reader = BufReader::new(stderr);
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let env_touches = Arc::new(Mutex::new(Vec::new()));

    let mut out_line = String::new();
    let mut err_line = String::new();
    let mut stderr_accum = String::new();

    let cleanup_temp = |files: &[PathBuf]| {
        for f in files {
            drop(std::fs::remove_file(f));
        }
    };

    let ready_payload: serde_json::Value = loop {
        out_line.clear();
        err_line.clear();
        tokio::select! {
            res = out_reader.read_line(&mut out_line) => {
                match res {
                    Ok(0) => {
                        // Drain remaining stderr lines to capture AIDEN_BOARD_ERROR emitted before exit.
                        while let Ok(n) = err_reader.read_line(&mut err_line).await {
                            if n == 0 {
                                break;
                            }
                            if let Some(rest) = err_line.trim_end().strip_prefix("AIDEN_BOARD_ERROR ")
                                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(rest)
                                && let Some(reason) = parsed.get("reason").and_then(serde_json::Value::as_str)
                            {
                                drop(child.wait().await);
                                cleanup_temp(&temp_files);
                                return Err(reason.to_owned());
                            }
                            stderr_accum.push_str(&err_line);
                            err_line.clear();
                        }
                        drop(child.wait().await);
                        cleanup_temp(&temp_files);
                        if !stderr_accum.is_empty() {
                            return Err(stderr_accum);
                        }
                        return Err("board runner exited before ready".to_owned());
                    }
                    Ok(_) => {
                        if let Some(rest) = out_line.trim_end().strip_prefix("AIDEN_BOARD_READY ") {
                            let parsed: serde_json::Value = serde_json::from_str(rest).map_err(|e| e.to_string())?;
                            break parsed;
                        }
                    }
                    Err(e) => {
                        drop(child.kill().await);
                        cleanup_temp(&temp_files);
                        return Err(e.to_string());
                    }
                }
            }
            res = err_reader.read_line(&mut err_line) => {
                if let Ok(n) = res && n > 0 {
                    let trimmed = err_line.trim_end();
                    if let Some(rest) = trimmed.strip_prefix("AIDEN_BOARD_ERROR ")
                        && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(rest)
                        && let Some(reason) = parsed.get("reason").and_then(serde_json::Value::as_str)
                    {
                        drop(child.wait().await);
                        cleanup_temp(&temp_files);
                        return Err(reason.to_owned());
                    }
                    if let Some(warn) = trimmed.strip_prefix("AIDEN_BOARD_WARN ")
                        && let Ok(mut g) = warnings.lock()
                    {
                        g.push(warn.to_owned());
                    } else if let Some(touch) = trimmed.strip_prefix("AIDEN_TEST_ENV_TOUCH ")
                        && let Ok(mut g) = env_touches.lock()
                    {
                        g.push(touch.to_owned());
                    }
                    stderr_accum.push_str(&err_line);
                }
            }
        }
    };

    // Drain stdout and stderr in background so the child never blocks on pipes,
    // continuing to record warnings and env touches.
    tokio::spawn(async move {
        let mut sink = String::new();
        while let Ok(n) = out_reader.read_line(&mut sink).await {
            if n == 0 {
                break;
            }
            sink.clear();
        }
    });
    let warns_bg = Arc::clone(&warnings);
    let touches_bg = Arc::clone(&env_touches);
    tokio::spawn(async move {
        let mut sink = String::new();
        while let Ok(n) = err_reader.read_line(&mut sink).await {
            if n == 0 {
                break;
            }
            let trimmed = sink.trim_end();
            if let Some(warn) = trimmed.strip_prefix("AIDEN_BOARD_WARN ")
                && let Ok(mut g) = warns_bg.lock()
            {
                g.push(warn.to_owned());
            } else if let Some(touch) = trimmed.strip_prefix("AIDEN_TEST_ENV_TOUCH ")
                && let Ok(mut g) = touches_bg.lock()
            {
                g.push(touch.to_owned());
            }
            sink.clear();
        }
    });

    let port = ready_payload
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| "invalid port from board runner".to_owned())?;
    let origin = ready_payload
        .get("origin")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));

    Ok(StartedBoardServer {
        host: "127.0.0.1".to_owned(),
        port,
        origin,
        runner_script,
        warnings,
        env_touches,
        child: AsyncMutex::new(Some(child)),
        temp_files,
    })
}

//! Confined JSONC `tsconfig.json` / `jsconfig.json` `paths` loader
//! (`main/services/design-canvas/components/tsconfig-paths-core.ts`).

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use aiden_core::utf16_len;
use aiden_shared::js::locale_compare;
use indexmap::IndexMap;
use regex::Regex;

use super::common::{is_path_inside, relative_path, resolve_path};

/// Maximum tsconfig/jsconfig file size in bytes (512 KiB).
pub const TSCONFIG_MAX_BYTES: u64 = 512 * 1024;
/// Maximum confined relative `extends` chain depth.
pub const TSCONFIG_MAX_EXTENDS_DEPTH: usize = 5;

const RESERVED_ALIAS_SPECIFIERS: [&str; 8] =
    ["react", "react/jsx-dev-runtime", "react-dom", "react-dom/client", "next", "next/link", "/@vite/client", "/@fs/a"];

/// Merged confined tsconfig/jsconfig chain.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfinedTsconfigChain {
    /// Resolved `baseUrl` anchor directory (defaults to `paths` anchor dir or `app_real`).
    pub base_url_dir: PathBuf,
    /// Merged `compilerOptions.paths` entries (preserving JSON insertion order).
    pub paths: IndexMap<String, serde_json::Value>,
    /// Ordered list of realpaths read along the confined extends chain (entry config first).
    pub config_files: Vec<PathBuf>,
}

/// One confined RegExp alias entry.
#[derive(Debug, Clone)]
pub struct ConfinedTsconfigAlias {
    /// Compiled pattern matching the import specifier.
    pub find: Regex,
    /// Replacement template (JS-style `$1` capture and `$$` escaped literal `$`).
    pub replacement: String,
}

/// Result of [`load_confined_tsconfig_paths`].
#[derive(Debug, Clone)]
pub struct ConfinedTsconfigPathsResult {
    /// Confined aliases sorted longest-prefix-first, exact before wildcard, lexicographically.
    pub aliases: Vec<ConfinedTsconfigAlias>,
    /// Dropped patterns (catches, reserved specifiers, escapes, symlinks, credentials).
    pub dropped: Vec<String>,
    /// Ordered list of realpaths read along the confined extends chain.
    pub config_files: Vec<PathBuf>,
}

fn escape_replacement(value: &str) -> String {
    value.replace('$', "$$")
}

/// Apply JS-style `specifier.replace(alias.find, alias.replacement)` across `aliases`.
/// Returns the first match replacement, or `None` if no alias matched.
pub fn apply_confined_aliases(specifier: &str, aliases: &[ConfinedTsconfigAlias]) -> Option<String> {
    for alias in aliases {
        if let Some(caps) = alias.find.captures(specifier) {
            let captured = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let mut out = String::with_capacity(alias.replacement.len() + captured.len());
            let mut chars = alias.replacement.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch == '$' {
                    match chars.peek().copied() {
                        Some('$') => {
                            chars.next();
                            out.push('$');
                        }
                        Some('1') => {
                            chars.next();
                            out.push_str(captured);
                        }
                        _ => out.push('$'),
                    }
                } else {
                    out.push(ch);
                }
            }
            return Some(out);
        }
    }
    None
}

/// Two-pass strictly O(n) JSONC normalizer:
/// 1. Strips `//` line comments and `/* ... */` block comments outside JSON strings.
/// 2. Strips trailing commas before `}` or `]` outside JSON strings.
pub fn strip_jsonc(raw: &str) -> String {
    // Pass 1: strip comments outside strings (operating on UTF-8 bytes safely since
    // `"`, `\`, `/`, `*`, `\n`, `\r` are all single-byte ASCII < 0x80).
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut pass1: Vec<u8> = Vec::with_capacity(len);
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if in_string {
            pass1.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if b == b'"' {
            in_string = true;
            pass1.push(b);
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            if i < len {
                pass1.push(bytes[i]);
                i += 1;
            }
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i < len && !(bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            pass1.push(b' ');
            continue;
        }

        pass1.push(b);
        i += 1;
    }

    // Pass 2: strip trailing commas before `}` or `]` outside strings.
    strip_trailing_commas_exact(&pass1)
}

fn strip_trailing_commas_exact(pass1: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(pass1.len());
    let mut removed: Vec<usize> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut pending_comma_idx: Option<usize> = None;

    for &b in pass1 {
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }

        if b == b'"' {
            in_string = true;
            pending_comma_idx = None;
            out.push(b);
            continue;
        }

        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            out.push(b);
            continue;
        }

        if b == b',' {
            pending_comma_idx = Some(out.len());
            out.push(b);
            continue;
        }

        if b == b'}' || b == b']' {
            if let Some(idx) = pending_comma_idx.take() {
                removed.push(idx);
            }
            out.push(b);
            continue;
        }

        pending_comma_idx = None;
        out.push(b);
    }

    if removed.is_empty() {
        return String::from_utf8_lossy(&out).into_owned();
    }

    let mut final_bytes = Vec::with_capacity(out.len() - removed.len());
    let mut rem_cursor = 0usize;
    for (idx, &b) in out.iter().enumerate() {
        if rem_cursor < removed.len() && removed[rem_cursor] == idx {
            rem_cursor += 1;
            continue;
        }
        final_bytes.push(b);
    }
    String::from_utf8_lossy(&final_bytes).into_owned()
}

struct ParsedTsconfigLayer {
    real_path: PathBuf,
    dir: PathBuf,
    base_url: Option<String>,
    paths: Option<IndexMap<String, serde_json::Value>>,
    extends_list: Vec<String>,
}

fn read_confined_jsonc_file(
    candidate: &Path,
    workspace_real: &Path,
    refused: &dyn Fn(&Path) -> bool,
) -> Option<ParsedTsconfigLayer> {
    let meta = std::fs::symlink_metadata(candidate).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > TSCONFIG_MAX_BYTES {
        return None;
    }

    let real_path = std::fs::canonicalize(candidate).ok()?;
    if !is_path_inside(workspace_real, &real_path) || refused(&real_path) {
        return None;
    }

    let raw_bytes = std::fs::read(&real_path).ok()?;
    if raw_bytes.len() as u64 > TSCONFIG_MAX_BYTES {
        return None;
    }
    let raw = String::from_utf8_lossy(&raw_bytes);
    let stripped = strip_jsonc(&raw);
    let parsed: serde_json::Value = serde_json::from_str(&stripped).ok()?;
    let obj = parsed.as_object()?;

    let mut extends_list = Vec::new();
    match obj.get("extends") {
        Some(serde_json::Value::String(s)) => extends_list.push(s.clone()),
        Some(serde_json::Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    extends_list.push(s.to_owned());
                }
            }
        }
        _ => {}
    }

    let co = obj.get("compilerOptions").and_then(serde_json::Value::as_object);
    let base_url = co
        .and_then(|c| c.get("baseUrl"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let paths = co.and_then(|c| c.get("paths")).and_then(serde_json::Value::as_object).map(|map| {
        let mut out = IndexMap::with_capacity(map.len());
        for (k, v) in map {
            out.insert(k.clone(), v.clone());
        }
        out
    });

    let dir = real_path.parent()?.to_path_buf();
    Some(ParsedTsconfigLayer { real_path, dir, base_url, paths, extends_list })
}

fn is_relative_extends(spec: &str) -> bool {
    spec.starts_with("./") || spec.starts_with("../")
}

fn resolve_relative_extends(from_dir: &Path, spec: &str) -> Vec<PathBuf> {
    let exact = resolve_path(from_dir, spec);
    if spec.ends_with(".json") {
        vec![exact]
    } else {
        let with_json = PathBuf::from(format!("{}.json", exact.to_string_lossy()));
        vec![exact, with_json]
    }
}

fn collect_layers(
    file_path: &Path,
    depth: usize,
    workspace_real: &Path,
    refused: &dyn Fn(&Path) -> bool,
    visited: &mut HashSet<PathBuf>,
    config_files: &mut Vec<PathBuf>,
) -> Vec<ParsedTsconfigLayer> {
    if depth > TSCONFIG_MAX_EXTENDS_DEPTH {
        return Vec::new();
    }
    let Some(layer) = read_confined_jsonc_file(file_path, workspace_real, refused) else {
        return Vec::new();
    };
    if visited.contains(&layer.real_path) {
        return Vec::new();
    }
    visited.insert(layer.real_path.clone());
    config_files.push(layer.real_path.clone());

    let mut base_layers = Vec::new();
    if depth < TSCONFIG_MAX_EXTENDS_DEPTH {
        for ext in &layer.extends_list {
            if !is_relative_extends(ext) || ext.contains('\0') {
                continue;
            }
            for candidate in resolve_relative_extends(&layer.dir, ext) {
                if !is_path_inside(workspace_real, &candidate) {
                    continue;
                }
                let loaded = collect_layers(&candidate, depth + 1, workspace_real, refused, visited, config_files);
                if !loaded.is_empty() {
                    base_layers.extend(loaded);
                    break;
                }
            }
        }
    }

    base_layers.push(layer);
    base_layers
}

/// Reads `tsconfig.json` (else `jsconfig.json`) in `app_real` and follows only
/// confined relative `extends` chains up to depth 5 with cycle detection.
pub fn read_confined_tsconfig_chain(
    workspace_real: &Path,
    app_real: &Path,
    refused: impl Fn(&Path) -> bool,
) -> ConfinedTsconfigChain {
    let empty = ConfinedTsconfigChain {
        base_url_dir: app_real.to_path_buf(),
        paths: IndexMap::new(),
        config_files: Vec::new(),
    };

    let candidates = [app_real.join("tsconfig.json"), app_real.join("jsconfig.json")];
    let entry_path = candidates.into_iter().find(|c| std::fs::symlink_metadata(c).is_ok());
    let Some(entry_path) = entry_path else {
        return empty;
    };

    let mut visited = HashSet::new();
    let mut config_files = Vec::new();
    let layers = collect_layers(&entry_path, 0, workspace_real, &refused, &mut visited, &mut config_files);
    if layers.is_empty() {
        return empty;
    }

    let mut merged_base_url_dir: Option<PathBuf> = None;
    let mut paths_anchor_dir: Option<PathBuf> = None;
    let mut merged_paths = IndexMap::new();

    for layer in layers {
        if let Some(base_url) = layer.base_url {
            merged_base_url_dir = Some(resolve_path(&layer.dir, &base_url));
        }
        if let Some(paths) = layer.paths {
            merged_paths = paths;
            paths_anchor_dir = Some(layer.dir);
        }
    }

    ConfinedTsconfigChain {
        base_url_dir: merged_base_url_dir.or(paths_anchor_dir).unwrap_or_else(|| app_real.to_path_buf()),
        paths: merged_paths,
        config_files,
    }
}

fn is_confined_target_path(resolved_target: &Path, workspace_real: &Path, refused: &dyn Fn(&Path) -> bool) -> bool {
    if !is_path_inside(workspace_real, resolved_target) || refused(resolved_target) {
        return false;
    }

    let mut probe = resolved_target.to_path_buf();
    loop {
        match std::fs::canonicalize(&probe) {
            Ok(existing_real) => {
                if !is_path_inside(workspace_real, &existing_real) || refused(&existing_real) {
                    return false;
                }
                let tail = relative_path(&probe, resolved_target);
                let effective_real = if tail.as_os_str().is_empty() { existing_real } else { existing_real.join(tail) };
                return is_path_inside(workspace_real, &effective_real) && !refused(&effective_real);
            }
            Err(err) => {
                if err.kind() != ErrorKind::NotFound && err.kind() != ErrorKind::NotADirectory {
                    return false;
                }
                let Some(parent) = probe.parent() else {
                    return false;
                };
                if parent == probe {
                    return false;
                }
                probe = parent.to_path_buf();
            }
        }
    }
}

fn matches_reserved_specifier(find: &Regex) -> bool {
    RESERVED_ALIAS_SPECIFIERS.iter().any(|spec| find.is_match(spec))
}

/// Loads confined `Regex` Vite aliases from `tsconfig.json` / `jsconfig.json` `paths`.
/// Drops empty-prefix catch-alls (`"*"`, `"*.ts"`), patterns matching reserved
/// framework/Vite specifiers (`react`, `react-dom`, `next`, `/@*`), escapes,
/// symlinks outside `workspace_real`, or credential targets, reporting dropped
/// patterns in `dropped`.
pub fn load_confined_tsconfig_paths(
    workspace_real: &Path,
    app_real: &Path,
    refused: impl Fn(&Path) -> bool,
) -> ConfinedTsconfigPathsResult {
    let chain = read_confined_tsconfig_chain(workspace_real, app_real, &refused);
    let mut dropped = Vec::new();

    struct PendingAlias {
        find: Regex,
        replacement: String,
        sort_length: usize,
        exact: bool,
        pattern: String,
    }
    let mut pending: Vec<PendingAlias> = Vec::new();

    for (pattern, raw_targets) in &chain.paths {
        if pattern.is_empty() || pattern.contains('\0') {
            dropped.push(pattern.clone());
            continue;
        }
        let Some(first_target) = raw_targets.as_array().and_then(|arr| arr.first()).and_then(serde_json::Value::as_str)
        else {
            dropped.push(pattern.clone());
            continue;
        };
        let target = first_target.trim();
        if target.is_empty() || target.contains('\0') {
            dropped.push(pattern.clone());
            continue;
        }

        let pattern_star = pattern.find('*');
        if let Some(idx) = pattern_star
            && pattern[idx + 1..].contains('*')
        {
            dropped.push(pattern.clone());
            continue;
        }

        let target_star = target.find('*');
        if let Some(idx) = target_star
            && target[idx + 1..].contains('*')
        {
            dropped.push(pattern.clone());
            continue;
        }

        let Some(pattern_star_idx) = pattern_star else {
            if target_star.is_some() {
                dropped.push(pattern.clone());
                continue;
            }
            let resolved = resolve_path(&chain.base_url_dir, target);
            if !is_confined_target_path(&resolved, workspace_real, &refused) {
                dropped.push(pattern.clone());
                continue;
            }
            let Ok(find) = Regex::new(&format!("^{}$", regex::escape(pattern))) else {
                dropped.push(pattern.clone());
                continue;
            };
            if matches_reserved_specifier(&find) {
                dropped.push(pattern.clone());
                continue;
            }
            pending.push(PendingAlias {
                find,
                replacement: escape_replacement(&resolved.to_string_lossy()),
                sort_length: utf16_len(pattern),
                exact: true,
                pattern: pattern.clone(),
            });
            continue;
        };

        let prefix = &pattern[..pattern_star_idx];
        let suffix = &pattern[pattern_star_idx + 1..];
        if prefix.is_empty() {
            dropped.push(pattern.clone());
            continue;
        }

        let (target_prefix, target_suffix) = match target_star {
            None => (target, ""),
            Some(ts) => (&target[..ts], &target[ts + 1..]),
        };

        if target_suffix.split(['\\', '/']).any(|seg| seg == "..") {
            dropped.push(pattern.clone());
            continue;
        }

        let resolved_base =
            resolve_path(&chain.base_url_dir, if target_prefix.is_empty() { "." } else { target_prefix });
        if !is_confined_target_path(&resolved_base, workspace_real, &refused) {
            dropped.push(pattern.clone());
            continue;
        }

        let Ok(find) = Regex::new(&format!("^{}(.*){}$", regex::escape(prefix), regex::escape(suffix))) else {
            dropped.push(pattern.clone());
            continue;
        };
        if matches_reserved_specifier(&find) {
            dropped.push(pattern.clone());
            continue;
        }

        let needs_slash = target_prefix.is_empty()
            || target_prefix == "."
            || target_prefix == ".."
            || target_prefix.ends_with('/')
            || target_prefix.ends_with(std::path::MAIN_SEPARATOR);
        let escaped_base = escape_replacement(&resolved_base.to_string_lossy());
        let escaped_suffix = escape_replacement(target_suffix);
        let replacement = if target_star.is_none() {
            escaped_base
        } else {
            let sep = if needs_slash { std::path::MAIN_SEPARATOR_STR } else { "" };
            format!("{escaped_base}{sep}$1{escaped_suffix}")
        };

        pending.push(PendingAlias {
            find,
            replacement,
            sort_length: utf16_len(prefix),
            exact: false,
            pattern: pattern.clone(),
        });
    }

    pending.sort_by(|a, b| {
        b.sort_length
            .cmp(&a.sort_length)
            .then_with(|| match (a.exact, b.exact) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| locale_compare(&a.pattern, &b.pattern))
    });

    ConfinedTsconfigPathsResult {
        aliases: pending
            .into_iter()
            .map(|p| ConfinedTsconfigAlias { find: p.find, replacement: p.replacement })
            .collect(),
        dropped,
        config_files: chain.config_files,
    }
}

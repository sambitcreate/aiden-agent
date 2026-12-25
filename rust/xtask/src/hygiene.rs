//! `cargo xtask hygiene`: fast, non-compiling down-only static ratchets and source hygiene checks.
//!
//! Covers:
//! - `file-size`: errors on `.rs` files `> 1,500` lines unless ratcheted at `<= baseline`; warns `> 800`.
//! - `folder-shape`: errors on dirs `> 60` `.rs` files (warns `> 40`) and new prefix families
//!   (`x.rs` + `>= 2` `x_*.rs` anchored, or `>= 3` `x_*.rs` unanchored).
//! - `desktop-ceilings`: `rust/apps/aiden-desktop/src` root `.rs <= baseline` and `struct App`
//!   effective fields `<= baseline` (expanding plain cluster wrappers).
//! - `private-strings`: blocks `*.ts.net` (except `*.example.ts.net`), CGNAT `100.64.0.0/10`
//!   (except Tailscale MagicDNS `100.100.100.200`), and personal `/Users/<name>` or `C:\Users\<name>`.
//! - `net-trust`: ensures `ureq` agents and `rustls` client configs outside `aiden-net-trust` route
//!   through `aiden-net-trust` OS roots + shared `ring` provider.
//! - `spawn-lock`: ensures shipped code starts programs and makes listeners, socket pairs and pipes
//!   under `aiden_core::spawn_lock`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use walkdir::WalkDir;

use crate::paths::Repo;
use crate::rust_scan::{SCAN_ROOTS, mask_cfg_test_items, mask_rust_source, parse_named_structs};

/// Warning threshold for `.rs` file length.
pub const FILE_SIZE_WARN: usize = 800;
/// Hard error threshold for `.rs` file length unless ratcheted down-only.
pub const FILE_SIZE_ERROR: usize = 1500;
/// Warning threshold for direct `.rs` files in a single directory.
pub const DIR_RS_WARN: usize = 40;
/// Hard error threshold for direct `.rs` files in a single directory unless ratcheted down-only.
pub const DIR_RS_ERROR: usize = 60;

/// Directory containing down-only baseline files (relative to `rust/`).
pub const BASELINES_DIR: &str = "xtask/baselines";

/// Findings from `cargo xtask hygiene`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HygieneReport {
    /// Hard failures (non-zero exit).
    pub errors: Vec<String>,
    /// Non-fatal warnings (e.g. files in `801..=1500`, dirs in `41..=60`, or lowerable baselines).
    pub warnings: Vec<String>,
}

fn baselines_dir(repo: &Repo) -> PathBuf {
    repo.rust().join(BASELINES_DIR)
}

fn skipped_dir(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(name, "target" | "node_modules" | ".git") {
        return true;
    }
    if name == "fixtures"
        && path.parent().and_then(Path::file_name).is_some_and(|p| p == "tests")
        && path.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|p| p == "xtask")
    {
        return true;
    }
    if matches!(name, "fixtures" | "reference")
        && path.parent().and_then(Path::file_name).is_some_and(|p| p == "parity")
    {
        return true;
    }
    false
}

fn read_baseline_lines(path: &Path) -> Result<Vec<(usize, String)>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        out.push((idx + 1, trimmed.to_owned()));
    }
    Ok(out)
}

fn parse_path_count_baseline(path: &Path) -> Result<BTreeMap<String, usize>, String> {
    let mut map = BTreeMap::new();
    for (line_no, line) in read_baseline_lines(path)? {
        let mut parts = line.split_whitespace();
        let (Some(key), Some(count_str), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!("{}:{line_no}: expected `<path> <count>`", path.display()));
        };
        let count: usize =
            count_str.parse().map_err(|_| format!("{}:{line_no}: invalid count `{count_str}`", path.display()))?;
        if map.insert(key.to_owned(), count).is_some() {
            return Err(format!("{}:{line_no}: duplicate baseline entry `{key}`", path.display()));
        }
    }
    Ok(map)
}

fn walk_workspace_rs_files(repo: &Repo) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    for root in SCAN_ROOTS {
        let dir = repo.rust().join(root);
        if !dir.is_dir() {
            continue;
        }
        let walker = WalkDir::new(&dir).sort_by_file_name().into_iter().filter_entry(|e| !skipped_dir(e.path()));
        for entry in walker.flatten() {
            let path = entry.path();
            if entry.file_type().is_file() && path.extension().is_some_and(|x| x == "rs") {
                files.push((repo.relative(path), path.to_path_buf()));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

// ---------------------------------------------------------------------------------------------
// 1. file-size

/// Check `.rs` file line counts against `rust/xtask/baselines/file-size-exceptions.txt`.
pub fn check_file_size(repo: &Repo, report: &mut HygieneReport) -> Result<(), String> {
    let baseline_path = baselines_dir(repo).join("file-size-exceptions.txt");
    let baseline = parse_path_count_baseline(&baseline_path)?;
    let mut seen = BTreeSet::new();

    for (rel, path) in walk_workspace_rs_files(repo) {
        let bytes = std::fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
        let lines = count_lines(&bytes);
        seen.insert(rel.clone());

        if lines > FILE_SIZE_ERROR {
            match baseline.get(&rel) {
                None => report.errors.push(format!(
                    "file-size: {rel} has {lines} lines (limit {FILE_SIZE_ERROR}; split the file instead of adding an exception)"
                )),
                Some(&max) if lines > max => report.errors.push(format!(
                    "file-size: {rel} grew to {lines} lines (down-only baseline is {max})"
                )),
                Some(&max) if lines < max => report.warnings.push(format!(
                    "file-size: {rel} shrank to {lines} lines (baseline can be lowered from {max} to {lines})"
                )),
                Some(_) => {}
            }
        } else {
            if baseline.contains_key(&rel) {
                report.errors.push(format!(
                    "file-size: stale baseline entry for {rel} ({lines} lines <= {FILE_SIZE_ERROR}) — remove it"
                ));
            }
            if lines > FILE_SIZE_WARN {
                report
                    .warnings
                    .push(format!("file-size: {rel} has {lines} lines (warning threshold {FILE_SIZE_WARN})"));
            }
        }
    }

    for rel in baseline.keys() {
        if !seen.contains(rel) {
            report.errors.push(format!("file-size: stale baseline entry for missing file {rel} — remove it"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 2. folder-shape

/// Check directory `.rs` breadth and prefix families against `rust/xtask/baselines/folder-shape-exceptions.txt`.
pub fn check_folder_shape(repo: &Repo, report: &mut HygieneReport) -> Result<(), String> {
    let baseline_path = baselines_dir(repo).join("folder-shape-exceptions.txt");
    let mut dir_baseline: BTreeMap<String, usize> = BTreeMap::new();
    let mut family_baseline: BTreeMap<(String, String), usize> = BTreeMap::new();

    for (line_no, line) in read_baseline_lines(&baseline_path)? {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["dir", dir, count_str] => {
                let count: usize = count_str
                    .parse()
                    .map_err(|_| format!("{}:{line_no}: invalid dir count `{count_str}`", baseline_path.display()))?;
                if dir_baseline.insert((*dir).to_owned(), count).is_some() {
                    return Err(format!("{}:{line_no}: duplicate dir baseline `{dir}`", baseline_path.display()));
                }
            }
            ["family", dir, prefix, count_str] => {
                let count: usize = count_str.parse().map_err(|_| {
                    format!("{}:{line_no}: invalid family count `{count_str}`", baseline_path.display())
                })?;
                if family_baseline.insert(((*dir).to_owned(), (*prefix).to_owned()), count).is_some() {
                    return Err(format!(
                        "{}:{line_no}: duplicate family baseline `{dir} {prefix}`",
                        baseline_path.display()
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "{}:{line_no}: expected `dir <path> <count>` or `family <path> <prefix> <count>`",
                    baseline_path.display()
                ));
            }
        }
    }

    let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (rel, path) in walk_workspace_rs_files(repo) {
        let Some(parent) = path.parent() else { continue };
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let dir_rel = repo.relative(parent);
        let _ = rel;
        by_dir.entry(dir_rel).or_default().push(file_name.to_owned());
    }

    let mut seen_dirs_over_error = BTreeSet::new();
    let mut seen_families = BTreeSet::new();

    for (dir, files) in &by_dir {
        let count = files.len();
        if count > DIR_RS_ERROR {
            seen_dirs_over_error.insert(dir.clone());
            match dir_baseline.get(dir) {
                None => report.errors.push(format!(
                    "folder-shape: {dir} has {count} .rs files (limit {DIR_RS_ERROR}; group files into subfolders)"
                )),
                Some(&max) if count > max => report
                    .errors
                    .push(format!("folder-shape: {dir} grew to {count} .rs files (down-only baseline is {max})")),
                Some(&max) if count < max => report.warnings.push(format!(
                    "folder-shape: {dir} shrank to {count} .rs files (baseline can be lowered from {max} to {count})"
                )),
                Some(_) => {}
            }
        } else if count > DIR_RS_WARN {
            report
                .warnings
                .push(format!("folder-shape: {dir} has {count} .rs files (warning threshold {DIR_RS_WARN})"));
        }

        // Compute prefix families in this directory.
        let stems: Vec<&str> = files
            .iter()
            .filter(|f| !matches!(f.as_str(), "mod.rs" | "lib.rs" | "main.rs"))
            .filter_map(|f| f.strip_suffix(".rs"))
            .collect();
        let stem_set: BTreeSet<&str> = stems.iter().copied().collect();

        let mut families: BTreeMap<String, usize> = BTreeMap::new();
        // Anchored families: `x.rs` + >= 2 `x_*.rs`.
        for &stem in &stems {
            let prefix = format!("{stem}_");
            let siblings = stems.iter().filter(|other| other.starts_with(&prefix)).count();
            if siblings >= 2 {
                families.insert(stem.to_owned(), 1 + siblings);
            }
        }
        // Unanchored families: no `x.rs`, and >= 3 `x_*.rs` sharing first `_` segment `x`.
        let mut unanchored: BTreeMap<&str, usize> = BTreeMap::new();
        for &stem in &stems {
            if let Some((first, _)) = stem.split_once('_')
                && !stem_set.contains(first)
            {
                *unanchored.entry(first).or_default() += 1;
            }
        }
        for (first, members) in unanchored {
            if members >= 3 {
                families.entry(first.to_owned()).or_insert(members);
            }
        }

        for (prefix, members) in families {
            let key = (dir.clone(), prefix.clone());
            seen_families.insert(key.clone());
            match family_baseline.get(&key) {
                None => report.errors.push(format!(
                    "folder-shape: {dir} has new `{prefix}_*` prefix family ({members} files); move into a `{prefix}/` subfolder"
                )),
                Some(&max) if members > max => report.errors.push(format!(
                    "folder-shape: {dir} `{prefix}_*` prefix family grew to {members} files (down-only baseline is {max})"
                )),
                Some(&max) if members < max => report.warnings.push(format!(
                    "folder-shape: {dir} `{prefix}_*` prefix family shrank to {members} files (baseline can be lowered from {max} to {members})"
                )),
                Some(_) => {}
            }
        }
    }

    for dir in dir_baseline.keys() {
        if !seen_dirs_over_error.contains(dir) {
            report.errors.push(format!(
                "folder-shape: stale dir baseline for {dir} (now <= {DIR_RS_ERROR} .rs files or removed) — remove it"
            ));
        }
    }
    for (dir, prefix) in family_baseline.keys() {
        if !seen_families.contains(&(dir.clone(), prefix.clone())) {
            report.errors.push(format!("folder-shape: stale family baseline for `{dir} {prefix}` — remove it"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 3. desktop-ceilings

/// Check `apps/aiden-desktop/src` root `.rs` count and `struct App` effective field count.
pub fn check_desktop_ceilings(repo: &Repo, report: &mut HygieneReport) -> Result<(), String> {
    let baseline_path = baselines_dir(repo).join("desktop-ceilings.txt");
    let ceilings = parse_path_count_baseline(&baseline_path)?;
    if ceilings.is_empty() {
        return Ok(());
    }

    let desktop_src = repo.rust().join("apps/aiden-desktop/src");

    if let Some(&max_root) = ceilings.get("desktop_root_rs") {
        let entries =
            std::fs::read_dir(&desktop_src).map_err(|e| format!("desktop-ceilings: {}: {e}", desktop_src.display()))?;
        let mut root_rs = 0usize;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().is_some_and(|x| x == "rs") {
                root_rs += 1;
            }
        }
        if root_rs > max_root {
            report.errors.push(format!(
                "desktop-ceilings: rust/apps/aiden-desktop/src has {root_rs} root .rs files (down-only ceiling is {max_root})"
            ));
        } else if root_rs < max_root {
            report.warnings.push(format!(
                "desktop-ceilings: rust/apps/aiden-desktop/src shrank to {root_rs} root .rs files (ceiling can be lowered from {max_root} to {root_rs})"
            ));
        }
    }

    if let Some(&max_fields) = ceilings.get("app_effective_fields") {
        let app_path = desktop_src.join("app.rs");
        let app_text =
            std::fs::read_to_string(&app_path).map_err(|e| format!("desktop-ceilings: {}: {e}", app_path.display()))?;
        let mut cluster_texts = Vec::new();
        for rel in ["app_state.rs", "shell/app_state.rs"] {
            let p = desktop_src.join(rel);
            if let Ok(text) = std::fs::read_to_string(&p) {
                cluster_texts.push(text);
            }
        }
        let cluster_refs: Vec<&str> = cluster_texts.iter().map(String::as_str).collect();
        let fields = count_app_effective_fields(&app_text, &cluster_refs)?;
        if fields > max_fields {
            report.errors.push(format!(
                "desktop-ceilings: struct App has {fields} effective fields (down-only ceiling is {max_fields})"
            ));
        } else if fields < max_fields {
            report.warnings.push(format!(
                "desktop-ceilings: struct App shrank to {fields} effective fields (ceiling can be lowered from {max_fields} to {fields})"
            ));
        }
    }

    for key in ceilings.keys() {
        if !matches!(key.as_str(), "desktop_root_rs" | "app_effective_fields") {
            report.errors.push(format!("desktop-ceilings: unknown ceiling key `{key}`"));
        }
    }
    Ok(())
}

/// Count effective fields on `struct App` in `app_rs`, expanding plain field-cluster wrapper
/// structs defined in `cluster_sources` (`app_state.rs` / `shell/app_state.rs`) as well as any
/// inline reactive cluster struct in `app_rs` whose own fields use `Tracked<...>`.
pub fn count_app_effective_fields(app_rs: &str, cluster_sources: &[&str]) -> Result<usize, String> {
    let app_structs = parse_named_structs(app_rs);
    let Some(app_fields) = app_structs.get("App") else {
        return Err("desktop-ceilings: could not find `struct App { ... }` in app.rs".to_owned());
    };

    let mut clusters: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for src in cluster_sources {
        for (name, fields) in parse_named_structs(src) {
            clusters.insert(name, fields);
        }
    }
    for (name, fields) in &app_structs {
        if name != "App" && fields.iter().any(|ty| ty.contains("Tracked<")) {
            clusters.insert(name.clone(), fields.clone());
        }
    }

    let mut visiting = BTreeSet::new();
    Ok(count_fields_recursive(app_fields, &clusters, &mut visiting))
}

fn count_fields_recursive(
    field_types: &[String],
    clusters: &BTreeMap<String, Vec<String>>,
    visiting: &mut BTreeSet<String>,
) -> usize {
    let mut total = 0usize;
    for ty in field_types {
        if let Some(struct_name) = resolve_cluster_type(ty, clusters)
            && visiting.insert(struct_name.clone())
        {
            if let Some(inner) = clusters.get(&struct_name) {
                total += count_fields_recursive(inner, clusters, visiting);
            }
            visiting.remove(&struct_name);
        } else {
            total += 1;
        }
    }
    total
}

fn resolve_cluster_type(ty: &str, clusters: &BTreeMap<String, Vec<String>>) -> Option<String> {
    const WRAPPERS: [&str; 7] = ["Box", "Tracked", "Option", "Rc", "Arc", "RefCell", "Cell"];
    let compact: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
    // Recursively unwrap thin container wrappers (bounded) so nested wrappers like
    // `Box<Tracked<ShellCluster>>` cannot bypass cluster field expansion.
    let mut current: &str = &compact;
    for _ in 0..8 {
        let mut unwrapped = None;
        for wrapper in WRAPPERS {
            if let Some(inner) = unwrap_single_generic(current, wrapper) {
                unwrapped = Some(inner);
                break;
            }
        }
        match unwrapped {
            Some(inner) if inner != current => current = inner,
            _ => break,
        }
    }
    let bare = current.split('<').next().unwrap_or(current);
    let ident = bare.rsplit("::").next().unwrap_or(bare);
    clusters.contains_key(ident).then(|| ident.to_owned())
}

fn unwrap_single_generic<'a>(ty: &'a str, wrapper: &str) -> Option<&'a str> {
    let rest = ty.strip_prefix(wrapper).or_else(|| {
        let marker = format!("::{wrapper}<");
        let idx = ty.find(&marker)?;
        Some(&ty[idx + 2 + wrapper.len()..])
    })?;
    let rest = rest.strip_prefix('<').unwrap_or(rest);
    let inner = rest.strip_suffix('>')?;
    Some(inner)
}

// ---------------------------------------------------------------------------------------------
// 4. private-strings

const PRIVATE_STRING_SCAN_ROOTS: [&str; 7] =
    ["rust/crates", "rust/features", "rust/apps", "rust/tools", "rust/xtask/src", "rust/.cargo", "scripts"];

const PRIVATE_STRING_EXTS: [&str; 13] =
    ["rs", "sh", "mjs", "js", "cjs", "ts", "tsx", "toml", "json", "py", "ps1", "yml", "yaml"];

/// Strictly generic placeholder usernames allowed in `/Users/<name>` or `C:\Users\<name>`.
/// Intentionally excludes real names and common ad-hoc names like `foo`/`bar` so personal leaks
/// and synthetic smoke probes fail immediately.
const GENERIC_USERNAMES: [&str; 32] = [
    "a",
    "a.txt",
    "aiden",
    "alice",
    "b",
    "bob",
    "bot",
    "dev",
    "example",
    "jane",
    "jane.doe",
    "john",
    "long",
    "me",
    "name",
    "other",
    "owner",
    "p",
    "person",
    "private",
    "private-name",
    "private.txt",
    "secret",
    "someone",
    "someone-else",
    "test",
    "tester",
    "user",
    "username",
    "x",
    "xyz",
    "you",
];

static PRIVATE_PREFILTER_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?i)\.ts\.net|100\.(?:6[4-9]|[7-9][0-9]|1[0-1][0-9]|12[0-7])\.|/Users/|Users\\"));

static TS_NET_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?i)\b([a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9-]+)*\.ts\.net)\b"));

static CGNAT_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"\b(100\.(?:6[4-9]|[7-9][0-9]|1[0-1][0-9]|12[0-7])\.(?:25[0-5]|2[0-4][0-9]|[01]?[0-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|[01]?[0-9]?[0-9]))\b",
    )
});

static UNIX_HOME_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| Regex::new(r"/Users/([A-Za-z0-9._-]+)"));

static WIN_HOME_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?i)C:\\\\?Users\\\\?([A-Za-z0-9._-]+)"));

/// Scan Rust, scripts, and configs for private tailnet hosts, CGNAT IPs, and personal home paths.
pub fn check_private_strings(repo: &Repo, report: &mut HygieneReport) -> Result<(), String> {
    let prefilter = PRIVATE_PREFILTER_RE.as_ref().map_err(|e| format!("private-strings regex: {e}"))?;
    let ts_net = TS_NET_RE.as_ref().map_err(|e| format!("private-strings regex: {e}"))?;
    let cgnat = CGNAT_RE.as_ref().map_err(|e| format!("private-strings regex: {e}"))?;
    let unix_home = UNIX_HOME_RE.as_ref().map_err(|e| format!("private-strings regex: {e}"))?;
    let win_home = WIN_HOME_RE.as_ref().map_err(|e| format!("private-strings regex: {e}"))?;

    let baseline_path = baselines_dir(repo).join("private-strings-exceptions.txt");
    let mut baseline: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (line_no, line) in read_baseline_lines(&baseline_path)? {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [rel, category, count_str] = parts.as_slice() else {
            return Err(format!("{}:{line_no}: expected `<path> <category> <count>`", baseline_path.display()));
        };
        if !matches!(*category, "tailnet" | "cgnat" | "home-path") {
            return Err(format!(
                "{}:{line_no}: unknown private-strings category `{category}`",
                baseline_path.display()
            ));
        }
        let count: usize = count_str
            .parse()
            .map_err(|_| format!("{}:{line_no}: invalid count `{count_str}`", baseline_path.display()))?;
        if baseline.insert(((*rel).to_owned(), (*category).to_owned()), count).is_some() {
            return Err(format!("{}:{line_no}: duplicate baseline `{rel} {category}`", baseline_path.display()));
        }
    }

    let mut files = Vec::new();
    for root in PRIVATE_STRING_SCAN_ROOTS {
        let dir = repo.root.join(root);
        if !dir.is_dir() {
            continue;
        }
        let walker = WalkDir::new(&dir).sort_by_file_name().into_iter().filter_entry(|e| !skipped_dir(e.path()));
        for entry in walker.flatten() {
            let path = entry.path();
            if entry.file_type().is_file()
                && path.extension().and_then(|e| e.to_str()).is_some_and(|e| PRIVATE_STRING_EXTS.contains(&e))
            {
                files.push((repo.relative(path), path.to_path_buf()));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut seen_keys = BTreeSet::new();
    for (rel, path) in files {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if !prefilter.is_match(&text) {
            continue;
        }
        let mut hits: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
        for (idx, line) in text.lines().enumerate() {
            if !prefilter.is_match(line) {
                continue;
            }
            let line_no = idx + 1;
            for caps in ts_net.captures_iter(line) {
                if let Some(m) = caps.get(1) {
                    let host = m.as_str().to_ascii_lowercase();
                    if host != "example.ts.net" && !host.ends_with(".example.ts.net") {
                        hits.entry("tailnet").or_default().push(line_no);
                    }
                }
            }
            for caps in cgnat.captures_iter(line) {
                if let Some(m) = caps.get(1) {
                    let ip = m.as_str();
                    let octets: Vec<&str> = ip.split('.').collect();
                    let is_magic_dns = octets.as_slice() == ["100", "100", "100", "200"];
                    let is_cidr_doc =
                        octets.as_slice() == ["100", "64", "0", "0"] && line[m.end()..].starts_with("/10");
                    if !is_magic_dns && !is_cidr_doc {
                        hits.entry("cgnat").or_default().push(line_no);
                    }
                }
            }
            for caps in unix_home.captures_iter(line).chain(win_home.captures_iter(line)) {
                if let Some(m) = caps.get(1) {
                    let user = m.as_str().to_ascii_lowercase();
                    if !GENERIC_USERNAMES.contains(&user.as_str()) {
                        hits.entry("home-path").or_default().push(line_no);
                    }
                }
            }
        }

        for (category, lines) in hits {
            let count = lines.len();
            let key = (rel.clone(), category.to_owned());
            seen_keys.insert(key.clone());
            match baseline.get(&key) {
                None => {
                    for line_no in lines {
                        report.errors.push(format!(
                            "private-strings: {rel}:{line_no} disallowed {category} literal (use a generic placeholder or *.example.ts.net)"
                        ));
                    }
                }
                Some(&max) if count > max => {
                    report.errors.push(format!(
                        "private-strings: {rel} has {count} {category} hits (down-only baseline is {max})"
                    ));
                }
                Some(&max) if count < max => {
                    report.warnings.push(format!(
                        "private-strings: {rel} {category} shrank to {count} hits (baseline can be lowered from {max} to {count})"
                    ));
                }
                Some(_) => {}
            }
        }
    }

    for (rel, category) in baseline.keys() {
        if !seen_keys.contains(&(rel.clone(), category.clone())) {
            report.errors.push(format!(
                "private-strings: stale baseline entry `{rel} {category}` (0 hits or file removed) — remove it"
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 5. net-trust

static NET_TRUST_BYPASS_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:ureq::(?:Agent::(?:config_builder|new_with_defaults|new)|config::Config::builder|get|post|put|delete|head|patch|call)|ClientConfig::builder)\s*\(",
    )
});

/// Check that production Rust code outside `aiden-net-trust` routes `ureq` agents and `rustls`
/// client configs through `aiden-net-trust` OS roots + shared `ring` provider.
pub fn check_net_trust(repo: &Repo, report: &mut HygieneReport) -> Result<(), String> {
    let bypass_re = NET_TRUST_BYPASS_RE.as_ref().map_err(|e| format!("net-trust regex: {e}"))?;
    let baseline_path = baselines_dir(repo).join("net-trust-exceptions.txt");
    let baseline = parse_path_count_baseline(&baseline_path)?;
    let mut seen = BTreeSet::new();

    for (rel, path) in walk_workspace_rs_files(repo) {
        if !rel.contains("/src/") || rel.starts_with("rust/crates/aiden-net-trust/") {
            continue;
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        if !text.contains("ureq::") && !text.contains("ClientConfig::builder") {
            continue;
        }
        let non_test = mask_cfg_test_items(&text);
        let code = mask_rust_source(&non_test, true);

        let mut hit_lines = Vec::new();
        for (idx, line) in code.lines().enumerate() {
            for _ in bypass_re.find_iter(line) {
                hit_lines.push(idx + 1);
            }
        }
        if hit_lines.is_empty() {
            continue;
        }
        let count = hit_lines.len();
        seen.insert(rel.clone());
        match baseline.get(&rel) {
            None => {
                for line_no in hit_lines {
                    report.errors.push(format!(
                        "net-trust: {rel}:{line_no} bypasses aiden-net-trust (use aiden_net_trust::agent_config / agent_config_for / rustls_client_config)"
                    ));
                }
            }
            Some(&max) if count > max => {
                report.errors.push(format!(
                    "net-trust: {rel} has {count} direct HTTP/TLS builder call(s) (down-only baseline is {max})"
                ));
            }
            Some(&max) if count < max => {
                report.warnings.push(format!(
                    "net-trust: {rel} shrank to {count} net-trust bypasses (baseline can be lowered from {max} to {count})"
                ));
            }
            Some(_) => {}
        }
    }

    for rel in baseline.keys() {
        if !seen.contains(rel) {
            report.errors.push(format!("net-trust: stale baseline entry for {rel} (0 hits or removed) — remove it"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 6. spawn-lock

/// Starts of a program (`spawn()` takes no argument only on a command) and calls that make a
/// listener, a socket pair or a pipe. macOS sets close-on-exec on those in a second step.
static SPAWN_LOCK_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"\.\s*(?P<start>spawn|output|status)\s*\(\s*\)|\b(?:(?:TcpListener|UnixListener|UnixDatagram|UdpSocket)::bind|UnixStream::pair|UnixDatagram::pair|io::pipe)\b",
    )
});

/// A function that returns a command, alone or in a `Result` or `Option`.
static COMMAND_FN_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(r"\bfn\s+(\w+)\b[^{};]*->\s*(?:(?:\w+::)*(?:Result|Option)\s*<\s*)?(?:\w+::)*Command\b")
});

/// The programs only tests run, besides [`DEV_CRATES`](crate::arch::DEV_CRATES).
const TEST_PROGRAMS: [&str; 2] =
    ["rust/crates/aiden-acp-fake-agent/", "rust/crates/aiden-mcp/src/bin/aiden-mcp-stdio-fixture.rs"];

/// Check that shipped Rust code starts programs and makes listeners, socket pairs and pipes under
/// `aiden_core::spawn_lock`: a long-lived program that inherits one keeps a port taken, or an output
/// open whose reader then never sees the end.
pub fn check_spawn_lock(repo: &Repo, report: &mut HygieneReport) -> Result<(), String> {
    let start_re = SPAWN_LOCK_RE.as_ref().map_err(|e| format!("spawn-lock regex: {e}"))?;
    let command_fn_re = COMMAND_FN_RE.as_ref().map_err(|e| format!("spawn-lock regex: {e}"))?;
    let baseline = parse_path_count_baseline(&baselines_dir(repo).join("spawn-lock-exceptions.txt"))?;
    let mut seen = BTreeSet::new();

    let mut files = Vec::new();
    for (rel, path) in walk_workspace_rs_files(repo) {
        if !rel.contains("/src/") || spawn_lock_exempt(&rel) {
            continue;
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        files.push((rel, mask_rust_source(&mask_cfg_test_items(&text), true)));
    }
    let command_fns: BTreeSet<String> = files
        .iter()
        .filter(|(_, code)| code.contains("Command"))
        .flat_map(|(_, code)| {
            command_fn_re.captures_iter(code).filter_map(|found| Some(found.get(1)?.as_str().to_owned()))
        })
        .collect();

    for (rel, code) in files {
        let locked = spawn_locked_ranges(&code);
        let starts_programs = code.contains("Command");
        let hit_lines: Vec<usize> = start_re
            .captures_iter(&code)
            .filter_map(|found| {
                let at = found.get(0)?.start();
                let unlocked = !locked.iter().any(|range| range.contains(&at));
                let counts = match found.name("start").map(|start| start.as_str()) {
                    None => true,
                    Some("spawn") => chain_before(&code, at) != "self",
                    // Answers of a server and the like have these too.
                    Some(_) => starts_programs && is_command_call(&code, at, &command_fns),
                };
                (unlocked && counts).then(|| code[..at].matches('\n').count() + 1)
            })
            .collect();
        if hit_lines.is_empty() {
            continue;
        }
        seen.insert(rel.clone());
        let count = hit_lines.len();
        match baseline.get(&rel) {
            None => report.errors.extend(hit_lines.into_iter().map(|line_no| {
                format!(
                    "spawn-lock: {rel}:{line_no} is not under aiden_core::spawn_lock (use spawn_locked / output_locked / status_locked, run_bounded_command, bind_nonblocking or with_spawn_lock)"
                )
            })),
            Some(&max) if count > max => report.errors.push(format!(
                "spawn-lock: {rel} has {count} start(s) or listener(s) outside aiden_core::spawn_lock (down-only baseline is {max})"
            )),
            Some(&max) if count < max => report.errors.push(format!(
                "spawn-lock: {rel} shrank to {count} start(s) or listener(s) outside aiden_core::spawn_lock — lower its baseline from {max}"
            )),
            Some(_) => {}
        }
    }

    for rel in baseline.keys().filter(|rel| !seen.contains(*rel)) {
        report.errors.push(format!("spawn-lock: stale baseline entry for {rel} (0 hits or removed) — remove it"));
    }
    Ok(())
}

fn spawn_lock_exempt(rel: &str) -> bool {
    rel == "rust/crates/aiden-core/src/spawn_lock.rs"
        || rel.starts_with("rust/xtask/")
        || rel.contains("/tests/")
        || rel.ends_with("/tests.rs")
        || rel.ends_with("_tests.rs")
        || TEST_PROGRAMS.iter().any(|program| rel.starts_with(program))
        || crate::arch::DEV_CRATES.iter().any(|name| rel.split('/').nth(2) == Some(name))
}

/// What the parentheses of each `with_spawn_lock(..)` hold.
fn spawn_locked_ranges(code: &str) -> Vec<std::ops::Range<usize>> {
    code.match_indices("with_spawn_lock(")
        .map(|(at, call)| {
            let open = at + call.len();
            let mut depth = 1_usize;
            let end = code[open..].char_indices().find_map(|(offset, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(open + offset)
            });
            open..end.unwrap_or(code.len())
        })
        .collect()
}

/// Whether the call at `at` is on a command: one built in the same chain, or a variable that this
/// file makes or takes as a `Command`, or names so. `command_fns` are the functions that return one.
fn is_command_call(code: &str, at: usize, command_fns: &BTreeSet<String>) -> bool {
    // Whether `callee`, all before a `(`, gives a command.
    let makes = |callee: &str| {
        let name = callee.trim_end().rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or_default();
        callee.ends_with("Command::new") || callee.ends_with("Command::from") || command_fns.contains(name)
    };
    let chain = chain_before(code, at);
    if chain.match_indices('(').any(|(open, _)| makes(&chain[..open])) {
        return true;
    }
    let root: String = chain.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    if root.is_empty() {
        return false;
    }
    if ["cmd", "command"].contains(&root.as_str()) {
        return true;
    }
    code.match_indices(root.as_str()).any(|(from, _)| {
        let rest = code[from + root.len()..].trim_start();
        let typed = rest.strip_prefix(':').is_some_and(|ty| {
            let ty = ty.trim_start().trim_start_matches("&mut ").trim_start_matches('&');
            ty.split(|c: char| !(c.is_alphanumeric() || c == ':' || c == '_'))
                .next()
                .is_some_and(|ty| ty.ends_with("Command"))
        });
        let made = rest.strip_prefix('=').is_some_and(|value| {
            value.split(';').next().unwrap_or_default().split_once('(').is_some_and(|(callee, _)| makes(callee))
        });
        typed || made
    })
}

/// The method chain that ends at `end`.
fn chain_before(source: &str, end: usize) -> &str {
    let code = source.as_bytes();
    let mut at = end;
    let mut depth = 0_usize;
    while at > 0 {
        let c = code[at - 1];
        match c {
            b')' | b']' => depth += 1,
            b'(' | b'[' if depth == 0 => break,
            b'(' | b'[' => depth -= 1,
            _ if depth > 0 => {}
            _ if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':' | b'?' | b'"') => {}
            // A line break inside a chain comes before the dot of the next call.
            _ if c.is_ascii_whitespace() && next_byte(code, at) == Some(b'.') => {}
            _ => break,
        }
        at -= 1;
    }
    source[at..end].trim()
}

fn next_byte(code: &[u8], from: usize) -> Option<u8> {
    code[from..].iter().copied().find(|c| !c.is_ascii_whitespace())
}

/// Run every hygiene check against `repo`.
pub fn run(repo: &Repo) -> Result<HygieneReport, String> {
    let mut report = HygieneReport::default();
    check_file_size(repo, &mut report)?;
    check_folder_shape(repo, &mut report)?;
    check_desktop_ceilings(repo, &mut report)?;
    check_private_strings(repo, &mut report)?;
    check_net_trust(repo, &mut report)?;
    check_spawn_lock(repo, &mut report)?;
    Ok(report)
}

fn count_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let text = String::from_utf8_lossy(bytes);
    let newlines = text.matches('\n').count();
    if bytes.last() == Some(&b'\n') { newlines } else { newlines + 1 }
}

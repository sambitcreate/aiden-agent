//! `cargo xtask arch-check`: master plan 2.1 dependency rules and source rules.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::paths::Repo;

/// Crates that may only appear in `[dev-dependencies]` of non-dev crates.
pub const DEV_CRATES: [&str; 5] =
    ["aiden-testkit", "aiden-agent-testkit", "aiden-fake-provider", "aiden-rune-test", "aiden-e2e"];

/// Rune foundation crates and the foundation crates each may depend on (master plan 2.1 rule 2:
/// `aiden-icons` < `aiden-ui` < {`aiden-markdown`, `aiden-shell`}; `aiden-kernel` depends on no
/// other foundation crate, and the others may build on it; `aiden-rune-test` may use `aiden-ui`).
pub const FOUNDATION_ORDER: [(&str, &[&str]); 6] = [
    ("aiden-icons", &[]),
    ("aiden-kernel", &[]),
    ("aiden-ui", &["aiden-icons", "aiden-kernel"]),
    ("aiden-markdown", &["aiden-icons", "aiden-ui", "aiden-kernel"]),
    ("aiden-shell", &["aiden-icons", "aiden-ui", "aiden-kernel"]),
    ("aiden-rune-test", &["aiden-icons", "aiden-ui", "aiden-kernel"]),
];

/// Files allowed to carry an allow attribute for clippy's disallowed-methods lint (master plan 7.4).
pub const DISALLOWED_METHOD_ALLOWLIST: [&str; 3] = [
    "rust/crates/aiden-core/src/clock.rs",
    "rust/crates/aiden-core/src/env.rs",
    "rust/crates/aiden-net-trust/src/lib.rs",
];

/// Files that read a response body themselves, because it streams to a consumer or to disk. Every
/// buffered body goes through `aiden_net_trust::read_bounded_body`.
pub const RESPONSE_READER_ALLOWLIST: [&str; 9] = [
    "rust/crates/aiden-acp/src/antigravity.rs",
    "rust/crates/aiden-bot-computers/src/restore_image_download.rs",
    "rust/crates/aiden-image-generation/src/http.rs",
    "rust/crates/aiden-mcp/src/fetch_policy.rs",
    "rust/crates/aiden-net-trust/src/bounded_body.rs",
    "rust/crates/aiden-pi-ai/src/transport.rs",
    "rust/crates/aiden-voice/src/local_speech/downloads.rs",
    "rust/crates/aiden-web/src/public_only.rs",
    "rust/crates/aiden-web/src/transport.rs",
];

/// Where a package lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// `crates/` without a Rune dependency.
    Headless,
    /// `crates/` with a Rune dependency.
    Foundation,
    /// `features/`.
    Feature,
    /// `apps/`.
    App,
    /// `xtask/`.
    Tool,
}

/// One dependency edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dep {
    /// Dependency name.
    pub name: String,
    /// `normal`, `dev` or `build`.
    pub kind: String,
}

/// A workspace member as arch-check sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Package name.
    pub name: String,
    /// Directory relative to `rust/`.
    pub dir: String,
    /// Dependencies.
    pub deps: Vec<Dep>,
}

fn is_rune(name: &str) -> bool {
    name == "rune" || name.starts_with("rune-") || name.starts_with("rune_")
}

/// The tier of a member.
pub fn tier(member: &Member) -> Tier {
    if member.dir.starts_with("features/") {
        Tier::Feature
    } else if member.dir.starts_with("apps/") {
        Tier::App
    } else if member.dir == "xtask" {
        Tier::Tool
    } else if member.deps.iter().any(|d| d.kind != "dev" && is_rune(&d.name)) {
        Tier::Foundation
    } else {
        Tier::Headless
    }
}

/// Read workspace members from `cargo metadata` JSON (`--no-deps` or resolved `--all-features`).
pub fn members_from_metadata(rust_dir: &Path, metadata: &serde_json::Value) -> Vec<Member> {
    let workspace_ids: Option<BTreeSet<&str>> = metadata
        .get("workspace_members")
        .and_then(|w| w.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect());
    let mut members = Vec::new();
    for package in metadata.get("packages").and_then(|p| p.as_array()).into_iter().flatten() {
        if let Some(ws) = &workspace_ids {
            let id = package.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            if !ws.contains(id) {
                continue;
            }
        }
        let name = package.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_owned();
        let manifest = PathBuf::from(package.get("manifest_path").and_then(|m| m.as_str()).unwrap_or_default());
        let dir = manifest
            .parent()
            .and_then(|d| d.strip_prefix(rust_dir).ok())
            .map(|d| d.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
            .unwrap_or_default();
        let deps = package
            .get("dependencies")
            .and_then(|d| d.as_array())
            .into_iter()
            .flatten()
            .map(|d| Dep {
                name: d.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_owned(),
                kind: d.get("kind").and_then(|k| k.as_str()).unwrap_or("normal").to_owned(),
            })
            .collect();
        members.push(Member { name, dir, deps });
    }
    members.sort_by(|a, b| a.name.cmp(&b.name));
    members
}

/// Check transitive layer rules and cycles over `cargo metadata --all-features` resolved graph.
///
/// Direct (depth-1) edges are checked by [`check_layers`]; this function checks indirect
/// (depth >= 2) normal/build paths across both workspace and external crates (catching indirect
/// `Headless -> Rune`, `Feature -> Feature`, `Foundation` order, `DEV_CRATES`, and `Tier::Tool`
/// leaks) as well as dependency cycles among workspace crates.
pub fn check_transitive_layers(rust_dir: &Path, metadata: &serde_json::Value) -> Vec<String> {
    let Some(nodes) = metadata.get("resolve").and_then(|r| r.get("nodes")).and_then(|n| n.as_array()) else {
        return Vec::new();
    };
    let members = members_from_metadata(rust_dir, metadata);
    let member_tiers: BTreeMap<&str, Tier> = members.iter().map(|m| (m.name.as_str(), tier(m))).collect();
    let foundation: BTreeMap<&str, &[&str]> = FOUNDATION_ORDER.iter().copied().collect();

    let workspace_ids: BTreeSet<&str> = metadata
        .get("workspace_members")
        .and_then(|w| w.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();

    let mut pkg_names: BTreeMap<&str, &str> = BTreeMap::new();
    for pkg in metadata.get("packages").and_then(|p| p.as_array()).into_iter().flatten() {
        if let (Some(id), Some(name)) =
            (pkg.get("id").and_then(|v| v.as_str()), pkg.get("name").and_then(|v| v.as_str()))
        {
            pkg_names.insert(id, name);
        }
    }

    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for node in nodes {
        let Some(id) = node.get("id").and_then(|v| v.as_str()) else { continue };
        let mut nexts = Vec::new();
        for dep in node.get("deps").and_then(|d| d.as_array()).into_iter().flatten() {
            let dep_kinds = dep.get("dep_kinds").and_then(|k| k.as_array());
            let non_dev = match dep_kinds {
                None => true,
                Some(kinds) if kinds.is_empty() => true,
                Some(kinds) => kinds.iter().any(|k| {
                    let kind = k.get("kind").and_then(|v| v.as_str());
                    matches!(kind, None | Some("build"))
                }),
            };
            if non_dev && let Some(pkg) = dep.get("pkg").and_then(|v| v.as_str()) {
                nexts.push(pkg);
            }
        }
        nexts.sort_unstable();
        nexts.dedup();
        adj.insert(id, nexts);
    }

    let mut errors = Vec::new();

    // 1. Cycle detection over workspace normal/build edges.
    let mut ws_sorted: Vec<&str> = workspace_ids.iter().copied().collect();
    ws_sorted.sort_by_key(|id| pkg_names.get(id).copied().unwrap_or(*id));
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut stack: Vec<&str> = Vec::new();
    for &start in &ws_sorted {
        if color.get(start).copied().unwrap_or(0) == 0 {
            detect_cycles(start, &workspace_ids, &adj, &pkg_names, &mut color, &mut stack, &mut errors);
        }
    }

    // 2. Transitive BFS over all resolved normal/build edges (workspace + external crates).
    for &start_id in &ws_sorted {
        let Some(&start_name) = pkg_names.get(start_id) else { continue };
        let Some(&own) = member_tiers.get(start_name) else { continue };
        let dev_crate = DEV_CRATES.contains(&start_name);
        let declared_foundation = foundation.contains_key(start_name);
        let harness = dev_crate && !declared_foundation;

        let mut visited: BTreeSet<&str> = BTreeSet::new();
        visited.insert(start_id);
        let mut queue: VecDeque<(&str, Vec<&str>)> = VecDeque::new();
        queue.push_back((start_id, vec![start_name]));

        while let Some((cur, path)) = queue.pop_front() {
            let Some(nexts) = adj.get(cur) else { continue };
            for &nxt in nexts {
                if !visited.insert(nxt) {
                    continue;
                }
                let nxt_name = pkg_names.get(nxt).copied().unwrap_or(nxt);
                let mut nxt_path = path.clone();
                nxt_path.push(nxt_name);

                // Depth >= 2 checks (depth 1 direct edges are reported by `check_layers`).
                if nxt_path.len() >= 3 {
                    let chain = nxt_path.join(" -> ");
                    let nxt_tier = workspace_ids.contains(nxt).then(|| member_tiers.get(nxt_name).copied()).flatten();
                    if DEV_CRATES.contains(&nxt_name) && !dev_crate {
                        errors.push(format!(
                            "{chain}: transitive dependency on dev-only crate outside [dev-dependencies]"
                        ));
                    }
                    match (own, nxt_tier) {
                        (_, Some(Tier::Tool)) => {
                            errors.push(format!("{chain}: nothing transitively depends on xtask"));
                        }
                        (Tier::App, _) => {}
                        _ if harness => {}
                        (_, Some(Tier::App)) if !dev_crate => {
                            errors.push(format!("{chain}: only apps and dev crates transitively depend on apps"));
                        }
                        (Tier::Headless, Some(Tier::Foundation | Tier::Feature)) => {
                            errors.push(format!(
                                "{chain}: headless crates never transitively depend on Rune or feature crates"
                            ));
                        }
                        (Tier::Headless, None) if is_rune(nxt_name) => {
                            errors
                                .push(format!("{chain}: headless crate transitively depends on Rune crate {nxt_name}"));
                        }
                        (Tier::Foundation, Some(Tier::Feature)) => {
                            errors.push(format!("{chain}: foundation crates never transitively depend on features"));
                        }
                        (Tier::Foundation, Some(Tier::Foundation)) => {
                            let allowed = foundation.get(start_name).copied().unwrap_or(&[]);
                            if !allowed.contains(&nxt_name) {
                                errors.push(format!(
                                    "{chain}: transitively breaks the foundation order (allowed: {})",
                                    allowed.join(", ")
                                ));
                            }
                        }
                        (Tier::Feature, Some(Tier::Feature)) if nxt_name != start_name => {
                            errors.push(format!("{chain}: features never transitively depend on another feature"));
                        }
                        _ => {}
                    }
                }
                queue.push_back((nxt, nxt_path));
            }
        }
    }

    errors
}

fn detect_cycles<'a>(
    node: &'a str,
    workspace_ids: &BTreeSet<&'a str>,
    adj: &BTreeMap<&'a str, Vec<&'a str>>,
    pkg_names: &BTreeMap<&'a str, &'a str>,
    color: &mut BTreeMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
    errors: &mut Vec<String>,
) {
    color.insert(node, 1);
    stack.push(node);
    if let Some(nexts) = adj.get(node) {
        for &nxt in nexts {
            if !workspace_ids.contains(nxt) {
                continue;
            }
            match color.get(nxt).copied().unwrap_or(0) {
                0 => detect_cycles(nxt, workspace_ids, adj, pkg_names, color, stack, errors),
                1 => {
                    if let Some(pos) = stack.iter().position(|&x| x == nxt) {
                        let cycle: Vec<&str> = stack[pos..]
                            .iter()
                            .chain(std::iter::once(&nxt))
                            .map(|id| pkg_names.get(id).copied().unwrap_or(*id))
                            .collect();
                        errors.push(format!("dependency cycle: {}", cycle.join(" -> ")));
                    }
                }
                _ => {}
            }
        }
    }
    stack.pop();
    color.insert(node, 2);
}

/// Run both direct (`check_layers`) and transitive (`check_transitive_layers`) checks on metadata.
pub fn check_metadata(rust_dir: &Path, metadata: &serde_json::Value) -> Vec<String> {
    let members = members_from_metadata(rust_dir, metadata);
    let mut errors = check_layers(&members);
    errors.extend(check_transitive_layers(rust_dir, metadata));
    errors
}

/// The dependency rules (2.1 rules 1-4 and 6).
pub fn check_layers(members: &[Member]) -> Vec<String> {
    let tiers: BTreeMap<&str, Tier> = members.iter().map(|m| (m.name.as_str(), tier(m))).collect();
    let foundation: BTreeMap<&str, &[&str]> = FOUNDATION_ORDER.iter().copied().collect();
    let mut errors = Vec::new();
    for m in members {
        let own = tiers[m.name.as_str()];
        let dev_crate = DEV_CRATES.contains(&m.name.as_str());
        let declared_foundation = foundation.contains_key(m.name.as_str());
        if own == Tier::Foundation && !declared_foundation && !dev_crate {
            errors.push(format!(
                "{}: headless crate depends on Rune (Rune crates under crates/ are only {})",
                m.name,
                FOUNDATION_ORDER.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
            ));
        }
        // Dev harness crates outside the foundation order (aiden-e2e) may use anything but xtask.
        let harness = dev_crate && !declared_foundation;
        for dep in &m.deps {
            let Some(&dep_tier) = tiers.get(dep.name.as_str()) else {
                if own == Tier::Headless && is_rune(&dep.name) && dep.kind != "dev" {
                    errors.push(format!("{}: headless crate depends on Rune crate {}", m.name, dep.name));
                }
                continue;
            };
            let edge = format!("{} -> {} ({})", m.name, dep.name, dep.kind);
            if DEV_CRATES.contains(&dep.name.as_str()) && dep.kind != "dev" && !dev_crate {
                errors.push(format!("{edge}: dev-only crate outside [dev-dependencies]"));
            }
            if dep.kind == "dev" {
                continue;
            }
            match (own, dep_tier) {
                (_, Tier::Tool) => errors.push(format!("{edge}: nothing depends on xtask")),
                (Tier::App, _) => {}
                _ if harness => {}
                (_, Tier::App) if !dev_crate => errors.push(format!("{edge}: only apps and dev crates depend on apps")),
                (Tier::Headless, Tier::Foundation | Tier::Feature) => {
                    errors.push(format!("{edge}: headless crates never depend on Rune or feature crates"))
                }
                (Tier::Foundation, Tier::Feature) => {
                    errors.push(format!("{edge}: foundation crates never depend on features"))
                }
                (Tier::Foundation, Tier::Foundation) => {
                    let allowed = foundation.get(m.name.as_str()).copied().unwrap_or(&[]);
                    if !allowed.contains(&dep.name.as_str()) {
                        errors.push(format!("{edge}: breaks the foundation order (allowed: {})", allowed.join(", ")));
                    }
                }
                (Tier::Feature, Tier::Feature) => {
                    errors.push(format!("{edge}: features never depend on another feature"))
                }
                _ => {}
            }
        }
    }
    errors
}

/// One Rune git rev in `Cargo.lock` (rule 5).
pub fn check_rune_rev(lockfile: &str) -> Vec<String> {
    let revs: BTreeSet<&str> = lockfile
        .lines()
        .filter_map(|l| l.strip_prefix("source = \"git+"))
        .filter(|s| s.to_lowercase().contains("rune"))
        .filter_map(|s| s.trim_end_matches('"').rsplit_once('#').map(|(_, rev)| rev))
        .collect();
    if revs.len() > 1 {
        vec![format!("Cargo.lock: more than one Rune rev: {}", revs.into_iter().collect::<Vec<_>>().join(", "))]
    } else {
        Vec::new()
    }
}

// NOTE R-voice2: the plan's one FFI crate (integrations.md §3.2). It loads the transcribe.cpp C
// library with `libloading`, so its root denies unsafe code and only `transcribe_ffi.rs` allows it,
// each block with a SAFETY comment (`undocumented_unsafe_blocks` is denied workspace-wide).
/// Headless crates that call a native library and so use `#![deny(unsafe_code)]` instead of
/// `forbid` (a module that wraps the C ABI opts back in).
pub const FFI_CRATES: [&str; 1] = ["crates/aiden-voice-native"];

/// Pure `features/*` crates currently missing `#![forbid(unsafe_code)]` (audited: 0 `unsafe`
/// blocks in all 3). Down-only allowlist: adding `#![forbid(unsafe_code)]` to any listed crate
/// prompts removing it here, and every other/new `features/*` crate must forbid unsafe code.
pub const FEATURE_UNSAFE_ALLOWLIST: [&str; 3] = ["features/devices", "features/subagents", "features/terminal"];

/// Source rules: `#![forbid(unsafe_code)]` in headless and pure feature crates, no
/// process-environment writes anywhere (tests included), and `disallowed_methods` exceptions only
/// in allowlisted files.
pub fn check_sources(repo: &Repo, members: &[Member]) -> Vec<String> {
    let mut errors = Vec::new();
    let set_env = ["set", "_var("].concat();
    let remove_env = ["remove", "_var("].concat();
    let allow_marker = ["allow(clippy::", "disallowed_methods"].concat();
    for m in members {
        let dir = repo.rust().join(&m.dir);
        if tier(m) == Tier::Headless && FFI_CRATES.contains(&m.dir.as_str()) {
            let path = dir.join("src/lib.rs");
            if let Ok(text) = std::fs::read_to_string(&path)
                && !text.contains("#![deny(unsafe_code)]")
            {
                errors.push(format!("{}: FFI crate root lacks #![deny(unsafe_code)]", repo.relative(&path)));
            }
        } else if tier(m) == Tier::Headless {
            for root in ["src/lib.rs", "src/main.rs"] {
                let path = dir.join(root);
                if let Ok(text) = std::fs::read_to_string(&path)
                    && !text.contains("#![forbid(unsafe_code)]")
                {
                    errors.push(format!("{}: headless crate root lacks #![forbid(unsafe_code)]", repo.relative(&path)));
                }
            }
        } else if tier(m) == Tier::Feature {
            let allowlisted = FEATURE_UNSAFE_ALLOWLIST.contains(&m.dir.as_str());
            for root in ["src/lib.rs", "src/main.rs"] {
                let path = dir.join(root);
                if let Ok(text) = std::fs::read_to_string(&path) {
                    let has_forbid = text.contains("#![forbid(unsafe_code)]");
                    if allowlisted {
                        if has_forbid {
                            errors.push(format!(
                                "{}: feature crate now has #![forbid(unsafe_code)] — remove {} from FEATURE_UNSAFE_ALLOWLIST",
                                repo.relative(&path),
                                m.dir
                            ));
                        }
                    } else if !has_forbid {
                        errors.push(format!(
                            "{}: feature crate root lacks #![forbid(unsafe_code)]",
                            repo.relative(&path)
                        ));
                    }
                }
            }
        }
        let walker = WalkDir::new(&dir).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            name != "target" && !(name == "fixtures" && e.path().parent().is_some_and(|p| p.ends_with("xtask/tests")))
        });
        for entry in walker.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|x| x != "rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else { continue };
            let rel = repo.relative(path);
            if text.contains(&set_env) || text.contains(&remove_env) {
                errors.push(format!("{rel}: writes the process environment (std::env::set_var/remove_var)"));
            }
            let app = m.dir.starts_with("apps/");
            let allowed = app
                || DISALLOWED_METHOD_ALLOWLIST.contains(&rel.as_str())
                || RESPONSE_READER_ALLOWLIST.contains(&rel.as_str());
            if text.contains(&allow_marker) && !allowed {
                errors.push(format!("{rel}: allows clippy::disallowed_methods outside the arch-check allowlist"));
            }
        }
    }
    errors
}

/// Verify every entry in [`FEATURE_UNSAFE_ALLOWLIST`] still names a live `Tier::Feature`
/// workspace member so deleted or renamed crates do not leave stale entries behind.
pub fn check_feature_allowlist_entries(members: &[Member]) -> Vec<String> {
    let feature_dirs: BTreeSet<&str> =
        members.iter().filter(|m| tier(m) == Tier::Feature).map(|m| m.dir.as_str()).collect();
    FEATURE_UNSAFE_ALLOWLIST
        .iter()
        .filter(|&&dir| !feature_dirs.contains(dir))
        .map(|&dir| format!("arch-check: stale FEATURE_UNSAFE_ALLOWLIST entry `{dir}` (not a workspace feature crate)"))
        .collect()
}

/// Run every rule against the workspace.
pub fn run(repo: &Repo) -> Result<Vec<String>, String> {
    let output = std::process::Command::new("cargo")
        .current_dir(repo.rust())
        .args(["metadata", "--format-version", "1", "--all-features", "--locked"])
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let rust_dir =
        metadata.get("workspace_root").and_then(|r| r.as_str()).map(PathBuf::from).unwrap_or_else(|| repo.rust());
    let members = members_from_metadata(&rust_dir, &metadata);
    let mut errors = check_metadata(&rust_dir, &metadata);
    let lock = std::fs::read_to_string(repo.rust().join("Cargo.lock")).map_err(|e| format!("Cargo.lock: {e}"))?;
    errors.extend(check_rune_rev(&lock));
    errors.extend(check_sources(repo, &members));
    errors.extend(check_feature_allowlist_entries(&members));
    Ok(errors)
}

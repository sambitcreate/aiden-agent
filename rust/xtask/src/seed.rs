//! `cargo xtask parity seed` (tests.md 3.5.4): build the ledger once from the TS tree, master
//! plan Appendix A and the area specs' tables. After seeding the ledger is hand-maintained.

use std::collections::{BTreeMap, BTreeSet};

use crate::ledger::{Entry, Index, Ledger, PortedAgainst};
use crate::parity::discover_ts;
use crate::paths::{Repo, sha256_file};
use crate::rust_scan;
use crate::ts_titles::ts_titles;

/// The commit the ledger is seeded against.
pub const TS_BASELINE: &str = "c99113fb02";

/// The master plan.
pub const MASTER_PLAN: &str = "docs/plans/rust-rune-port-plan.md";
/// The area spec directory.
pub const SPEC_DIR: &str = "docs/plans/rust-rune-port";

const AREA_RULES: [(&str, &[&str]); 12] = [
    (
        "remote",
        &[
            "aiden-remote",
            "remote-",
            "peer-",
            "/hosts/",
            "tailscale",
            "pairing",
            "bonjour",
            "packages/cli",
            "mobile",
            "phone",
        ],
    ),
    ("bots", &["bot-", "/bots/", "telegram", "bot_", "bots-"]),
    ("design-mode", &["design-canvas", "renderer/design/", "design-mode", "design-md", "studio", "canvas"]),
    ("subagents", &["subagent", "workflow-script", "/acp/", "acp-"]),
    (
        "computer-use",
        &[
            "computer-use",
            "browser",
            "form-fill",
            "cua",
            "gemini-live",
            "devices/",
            "/devices",
            "simulator",
            "tts",
            "voice",
            "dictation",
            "stt",
            "speech",
            "create-images",
            "image-generation",
            "/images/",
        ],
    ),
    (
        "providers",
        &[
            "provider",
            "model-",
            "models",
            "pi-ai",
            "codex",
            "anthropic",
            "openai",
            "google-",
            "gemini",
            "lmstudio",
            "ollama",
            "thinking",
            "credential",
            "secret",
            "keychain",
            "catalog",
            "usage-limit",
            "spending",
        ],
    ),
    (
        "agent",
        &[
            "llm-client",
            "pi-",
            "agent-runtime",
            "harness",
            "approval",
            "tool-",
            "tools",
            "compaction",
            "vcc",
            "prompt",
            "chat-orchestration",
            "generation",
            "mcp",
            "hooks",
            "skills",
            "todo",
            "goal",
            "follow-through",
            "advisor",
            "btw",
            "ask-user",
            "web-fetch",
            "web-search",
            "bash",
            "shell-exec",
            "worktree",
            "git",
            "workspace",
            "durable-jobs",
            "context",
            "steer",
            "queue",
            "owed",
            "turn",
        ],
    ),
    (
        "settings",
        &[
            "settings",
            "onboarding",
            "appearance-preview",
            "config",
            "preferences",
            "about",
            "diagnostics",
            "analytics",
            "crash",
            "updater",
            "branding",
            "keep-awake",
        ],
    ),
    (
        "transcript",
        &[
            "transcript",
            "message",
            "composer",
            "markdown",
            "reasoning",
            "activity",
            "attachment",
            "chat-view",
            "timeline",
            "slash",
            "mention",
            "rich-link",
            "display-image",
            "code-block",
            "diff",
            "artifact",
            "generative-ui",
            "visual",
        ],
    ),
    (
        "shell",
        &[
            "sidebar",
            "chat-row",
            "window",
            "menu",
            "shortcut",
            "focus",
            "roving",
            "layout",
            "top-bar",
            "titlebar",
            "lifecycle",
            "tray",
            "dock",
            "pill",
            "quick-chat",
            "navigation",
            "inbox",
            "triage",
            "resize",
            "panel",
            "tabs",
            "app-controls",
            "search",
            "command",
        ],
    ),
    (
        "design",
        &[
            "appearance",
            "theme",
            "motion",
            "ui-primitives",
            "ui-",
            "button",
            "presence",
            "layer-stack",
            "modality",
            "scroll",
            "token",
            "icon",
            "style",
        ],
    ),
    (
        "storage",
        &[
            "store",
            "storage",
            "persist",
            "journal",
            "chats.",
            "chat-export",
            "chat-delet",
            "migration",
            "sqlite",
            "index",
            "read-markers",
            "history",
        ],
    ),
];

/// The product area of a TS test path (tests.md 1.3 heuristics).
pub fn classify_area(path: &str) -> &'static str {
    for (area, needles) in AREA_RULES {
        if needles.iter().any(|n| path.contains(n)) {
            return match area {
                "computer-use" if path.contains("devices") => "devices",
                "computer-use" if path.contains("live") => "live",
                other => other,
            };
        }
    }
    if path.starts_with("scripts/") { "build-ci-release" } else { "unassigned" }
}

/// The ledger `kind` of a TS test file (tests.md 1.2 heuristics, mapped to the ledger enum).
pub fn classify_kind(path: &str, source: &str) -> &'static str {
    if path.starts_with("tests/e2e/") && path.ends_with(".spec.ts") || path.starts_with("tests/generative-ui/") {
        return "e2e";
    }
    if path.starts_with("scripts/") {
        return "policy";
    }
    let has = |needles: &[&str]| needles.iter().any(|n| source.contains(n));
    if has(&["@testing-library/react", "react-dom/server", "react-dom/client", "renderToStaticMarkup"]) {
        return "view";
    }
    let source_grep = source.lines().any(|line| {
        line.contains("readFile")
            && (line.contains("styles.css")
                || line.contains(".tsx\"")
                || line.contains(".ts\"")
                || line.contains(".tsx'")
                || line.contains(".ts'")
                || line.contains(".css\"")
                || line.contains(".md\""))
    });
    if path.contains("contract")
        || source.contains("protocol/") && source.contains("from \"")
        || source.contains("fixtures/") && source.contains(".json")
    {
        return if source_grep { "source-contract" } else { "contract" };
    }
    if source_grep {
        return "source-contract";
    }
    if has(&[
        "node:child_process",
        "\"child_process\"",
        "'child_process'",
        "node:http",
        "node:https",
        "node:net\"",
        "node:tls",
        "node:dgram",
        "createServer(",
        "mkdtemp",
        "tmpdir()",
        "node:fs",
        "fs/promises",
    ]) {
        return "integration";
    }
    "unit"
}

/// The area spec for an area (areas without their own spec are decided by the master plan's
/// milestones, section 10).
pub fn spec_for_area(area: &str) -> &'static str {
    match area {
        "shell" => "docs/plans/rust-rune-port/shell.md",
        "design" => "docs/plans/rust-rune-port/design.md",
        "settings" => "docs/plans/rust-rune-port/settings.md",
        "agent" => "docs/plans/rust-rune-port/agent.md",
        "storage" => "docs/plans/rust-rune-port/storage.md",
        "transcript" => "docs/plans/rust-rune-port/transcript.md",
        "providers" => "docs/plans/rust-rune-port/providers.md",
        "remote" => "docs/plans/rust-rune-port/remote.md",
        "integrations" => "docs/plans/rust-rune-port/integrations.md",
        "build-ci-release" => "docs/plans/rust-rune-port/tests.md",
        _ => MASTER_PLAN,
    }
}

fn spec_area(spec_file: &str) -> Option<&'static str> {
    Some(match spec_file {
        "shell.md" => "shell",
        "design.md" => "design",
        "settings.md" => "settings",
        "agent.md" => "agent",
        "storage.md" => "storage",
        "transcript.md" => "transcript",
        "providers.md" => "providers",
        "remote.md" => "remote",
        "integrations.md" => "integrations",
        _ => return None,
    })
}

/// v0.1 files by package from master plan Appendix A: (ts path, package id).
pub fn appendix_a(plan: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_appendix = false;
    let mut package: Option<String> = None;
    for line in plan.lines() {
        if line.starts_with("## Appendix A") {
            in_appendix = true;
            continue;
        }
        if !in_appendix {
            continue;
        }
        if line.starts_with("## ") {
            break;
        }
        if let Some(name) = line.strip_prefix("#### ") {
            package = Some(name.trim().trim_matches('`').to_owned());
            continue;
        }
        if let (Some(pkg), Some(rest)) = (&package, line.strip_prefix("- `"))
            && let Some(end) = rest.find('`')
        {
            out.push((rest[..end].to_owned(), pkg.clone()));
        }
    }
    out
}

/// A package id's shard (`scaffold` is `foundation`; the wave prefix is dropped).
pub fn shard_for_package(package: &str) -> String {
    if package == "scaffold" {
        return "foundation".to_owned();
    }
    match package.split_once('-') {
        Some((wave, rest)) if wave.len() == 2 && wave.starts_with('w') => rest.to_owned(),
        _ => package.to_owned(),
    }
}

fn expand_braces(token: &str) -> Vec<String> {
    let (Some(open), Some(close)) = (token.find('{'), token.find('}')) else { return vec![token.to_owned()] };
    if close < open {
        return vec![token.to_owned()];
    }
    token[open + 1..close]
        .split(',')
        .flat_map(|part| expand_braces(&format!("{}{}{}", &token[..open], part, &token[close + 1..])))
        .collect()
}

fn path_tokens(row: &str) -> Vec<String> {
    let is_path_char = |c: char| c.is_ascii_alphanumeric() || "_./{},*@-".contains(c);
    let mut tokens = Vec::new();
    let mut current = String::new();
    for c in row.chars().chain(std::iter::once(' ')) {
        if is_path_char(c) {
            current.push(c);
        } else if !current.is_empty() {
            let token = current.trim_matches(|c: char| c == ',' || c == '.').to_owned();
            if token.contains(".test.") || token.contains(".spec.") {
                tokens.extend(expand_braces(&token));
            }
            current.clear();
        }
    }
    tokens
}

fn resolve(token: &str, tracked: &BTreeSet<String>) -> Option<String> {
    if tracked.contains(token) {
        return Some(token.to_owned());
    }
    let suffix = format!("/{token}");
    let mut matches = tracked.iter().filter(|p| p.ends_with(&suffix));
    let first = matches.next()?;
    matches.next().is_none().then(|| first.clone())
}

/// What a spec table row says about a file outside Appendix A.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SpecRow {
    spec: String,
    area: Option<&'static str>,
    milestone: Option<String>,
    not_applicable: Option<(String, String)>,
}

fn row_milestone(row: &str) -> Option<String> {
    let lower = row.to_lowercase();
    for m in ["v0.2", "v0.3", "v0.4", "v0.5", "v0.6", "v0.7"] {
        if lower.contains(m) {
            return Some(m.to_owned());
        }
    }
    lower.contains("later").then(|| "later".to_owned())
}

fn row_not_applicable(row: &str) -> Option<(String, String)> {
    let cells: Vec<&str> = row.trim().trim_matches('|').split('|').map(str::trim).collect();
    let na_cell = cells.iter().any(|c| {
        let c = c.to_lowercase();
        c == "n/a" || c == "na" || c.starts_with("n/a ")
    });
    let na_text = row.contains("not-applicable (");
    if !na_cell && !na_text {
        return None;
    }
    if row.to_lowercase().contains("later") && !na_cell {
        return None;
    }
    let lower = row.to_lowercase();
    let category = if lower.contains("out-of-scope") {
        "out-of-scope"
    } else if lower.contains("build-tooling") || lower.contains("bundle") || lower.contains("self-test") {
        "build-tooling"
    } else {
        "electron-only"
    };
    let reason = cells.iter().rev().find(|c| !c.is_empty()).map(|c| c.replace('`', "")).unwrap_or_default();
    Some((category.to_owned(), reason))
}

fn spec_rows(repo: &Repo, tracked: &BTreeSet<String>) -> BTreeMap<String, SpecRow> {
    let mut found: BTreeMap<String, SpecRow> = BTreeMap::new();
    let Ok(dir) = std::fs::read_dir(repo.root.join(SPEC_DIR)) else { return found };
    let mut files: Vec<_> = dir.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    files.sort();
    // Area specs first, tests.md last: an area spec that names a file decides it.
    files.sort_by_key(|f| f == "tests.md");
    for file in files.iter().filter(|f| f.ends_with(".md")) {
        let Ok(text) = std::fs::read_to_string(repo.root.join(SPEC_DIR).join(file)) else { continue };
        let spec = format!("{SPEC_DIR}/{file}");
        for row in text.lines().filter(|l| l.trim_start().starts_with('|')) {
            for token in path_tokens(row) {
                let candidates: Vec<String> = if file == "tests.md" {
                    vec![format!("tests/{token}"), format!("scripts/{token}"), token.clone()]
                } else {
                    vec![token.clone()]
                };
                let Some(ts) = candidates.iter().find_map(|c| resolve(c, tracked)) else { continue };
                found.entry(ts).or_insert_with(|| SpecRow {
                    spec: spec.clone(),
                    area: spec_area(file),
                    milestone: row_milestone(row),
                    not_applicable: row_not_applicable(row),
                });
            }
        }
    }
    found
}

/// tests.md 4.2-4.3 rows that name files by stem only (`ci-test-registry`, ...).
fn tests_md_stem_rows(repo: &Repo, tracked: &BTreeSet<String>) -> BTreeMap<String, SpecRow> {
    let mut found = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(repo.root.join(SPEC_DIR).join("tests.md")) else { return found };
    let mut in_scope = false;
    for line in text.lines() {
        if line.starts_with("### 4.2") || line.starts_with("### 4.3") {
            in_scope = true;
            continue;
        }
        if line.starts_with("### ") {
            in_scope = false;
        }
        if !in_scope || !line.starts_with('|') {
            continue;
        }
        let first_cell = line.trim_matches('|').split('|').next().unwrap_or("");
        let prefix =
            if first_cell.contains("e2e/") || first_cell.contains("generative-ui/") { "tests/" } else { "scripts/" };
        for raw in first_cell.split('`').skip(1).step_by(2) {
            for stem in expand_braces(raw.trim_end_matches("/*")) {
                let stem = stem.trim();
                let base = if stem.contains('/') || prefix == "scripts/" {
                    format!("{prefix}{stem}")
                } else {
                    format!("{prefix}e2e/{stem}")
                };
                let dir_prefix = format!("{}/", base.trim_end_matches('/'));
                let hits: Vec<&String> = tracked
                    .iter()
                    .filter(|p| {
                        p.starts_with(&dir_prefix)
                            || p.strip_prefix(&base).is_some_and(|rest| {
                                rest.starts_with(".test.") || rest.starts_with(".spec.") || rest.starts_with('.')
                            })
                    })
                    .collect();
                for ts in hits {
                    found.entry(ts.clone()).or_insert_with(|| SpecRow {
                        spec: format!("{SPEC_DIR}/tests.md"),
                        area: None,
                        milestone: row_milestone(line),
                        not_applicable: row_not_applicable(line),
                    });
                }
            }
        }
    }
    found
}

/// Entries moved out of v0.1 by the master plan (Appendix A, "Moved out of v0.1").
const MOVED_OUT: [(&str, &str, &str); 2] = [
    ("main/services/aiden-remote-platform-contract.test.ts", "remote", "v0.2"),
    ("tests/e2e/linux-window-controls.spec.ts", "shell", "v0.2"),
];

/// Appendix A entries that are wholly not-applicable.
const APPENDIX_NOT_APPLICABLE: [(&str, &str, &str); 1] = [(
    "main/runtime-profile-bootstrap.test.ts",
    "electron-only",
    "All 9 cases read Electron bootstrap sources (Vulkan flags, crashReporter, esbuild entry); the runtime profile behaviour is covered by the main/runtime-profile-core.test.ts port.",
)];

/// Build the ledger.
pub fn seed(repo: &Repo) -> Result<Ledger, String> {
    let tracked = discover_ts(repo)?;
    let plan = std::fs::read_to_string(repo.root.join(MASTER_PLAN)).map_err(|e| format!("{MASTER_PLAN}: {e}"))?;
    let v01 = appendix_a(&plan);
    let v01_map: BTreeMap<&str, &str> = v01.iter().map(|(ts, pkg)| (ts.as_str(), pkg.as_str())).collect();
    let mut rows = tests_md_stem_rows(repo, &tracked);
    for (ts, row) in spec_rows(repo, &tracked) {
        let replace = rows.get(&ts).is_none_or(|existing| existing.area.is_none() && row.area.is_some());
        if replace {
            rows.insert(ts, row);
        }
    }
    let lanes = macos_lane(repo);
    let rust = rust_scan::scan(repo);
    let mut shards: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for ts in &tracked {
        let source = std::fs::read_to_string(repo.root.join(ts)).unwrap_or_default();
        let row = rows.get(ts);
        let mut area = row.and_then(|r| r.area).unwrap_or_else(|| classify_area(ts));
        let spec = row.map(|r| r.spec.clone()).unwrap_or_else(|| spec_for_area(area).to_owned());
        let mut entry = Entry {
            ts: ts.clone(),
            area: String::new(),
            spec,
            kind: classify_kind(ts, &source).to_owned(),
            milestone: "later".to_owned(),
            status: "pending".to_owned(),
            rust: Vec::new(),
            platforms: lanes.contains(ts).then(|| vec!["macos".to_owned()]),
            excluded_cases: Vec::new(),
            na_category: None,
            covered_by: Vec::new(),
            reason: None,
            ported_against: None,
        };
        let shard = if let Some(package) = v01_map.get(ts.as_str()) {
            entry.milestone = "v0.1".to_owned();
            shard_for_package(package)
        } else {
            if let Some((_, moved_area, milestone)) = MOVED_OUT.iter().find(|(p, _, _)| p == ts) {
                area = moved_area;
                entry.milestone = (*milestone).to_owned();
            } else if let Some(m) = row.and_then(|r| r.milestone.clone()) {
                entry.milestone = m;
            }
            format!("later-{area}")
        };
        entry.area = area.to_owned();
        if let Some((_, category, reason)) = APPENDIX_NOT_APPLICABLE.iter().find(|(p, _, _)| p == ts) {
            entry.status = "not-applicable".to_owned();
            entry.na_category = Some((*category).to_owned());
            entry.reason = Some((*reason).to_owned());
        } else if entry.milestone != "v0.1"
            && let Some((category, reason)) = row.and_then(|r| r.not_applicable.clone())
        {
            entry.status = "not-applicable".to_owned();
            entry.milestone = "n/a".to_owned();
            entry.na_category = Some(category);
            entry.reason = Some(format!("{} ({}).", reason.trim_end_matches('.'), entry.spec));
        }
        // A Rust port that already covers every title marks the entry ported.
        let ports: Vec<_> = rust.iter().filter(|f| f.port_of.iter().any(|p| p == ts)).collect();
        if !ports.is_empty() {
            let rust_titles: BTreeSet<&str> =
                ports.iter().flat_map(|f| f.tests.iter().map(|t| t.title.as_str())).collect();
            let titles = ts_titles(&source);
            if titles.iter().all(|t| rust_titles.contains(t.text())) {
                entry.status = "ported".to_owned();
                entry.rust = ports.iter().map(|f| f.path.clone()).collect();
                entry.ported_against =
                    Some(PortedAgainst { commit: TS_BASELINE.to_owned(), sha256: sha256_file(&repo.root.join(ts))? });
            }
        }
        shards.entry(shard).or_default().push(entry);
    }
    for package in v01.iter().map(|(_, p)| shard_for_package(p)) {
        shards.entry(package).or_default();
    }
    let mut names: Vec<String> = shards.keys().cloned().collect();
    crate::ledger::sort_shards(&mut names);
    Ok(Ledger {
        index: Index {
            schema: "./tests.schema.json".to_owned(),
            version: 1,
            ts_baseline: TS_BASELINE.to_owned(),
            shards: names,
        },
        shards,
    })
}

/// TS files in the CI registry's `macos` lane (`scripts/ci-test-registry.json`).
fn macos_lane(repo: &Repo) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(repo.root.join("scripts/ci-test-registry.json")) else {
        return BTreeSet::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return BTreeSet::new() };
    value
        .get("lanes")
        .and_then(|l| l.as_array())
        .into_iter()
        .flatten()
        .filter(|lane| lane.get("name").and_then(|n| n.as_str()) == Some("macos"))
        .flat_map(|lane| lane.get("files").and_then(|f| f.as_array()).into_iter().flatten())
        .filter_map(|f| f.as_str().map(str::to_owned))
        .collect()
}

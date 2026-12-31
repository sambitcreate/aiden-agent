//! `cargo xtask parity check | verify | report | sync` (tests.md 3.5-3.6, master plan 7.2-7.3).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::junit::{self, Outcome};
use crate::ledger::{AREAS, CASE_NA_CATEGORIES, Entry, KINDS, Ledger, MILESTONES, NA_CATEGORIES, PLATFORMS, STATUSES};
use crate::paths::{Repo, sha256_file};
use crate::rust_scan::{self, RustFile};
use crate::seed;
use crate::ts_titles::{DYNAMIC, ts_titles};

/// Directories TS test files are discovered in (tests.md 3.6 step 1).
pub const TS_ROOTS: [&str; 5] = ["main", "renderer", "scripts", "tests", "packages/cli/tests"];

/// Whether `path` is a TS/JS test file by name.
pub fn is_ts_test(path: &str) -> bool {
    if path.split('/').any(|seg| seg == "node_modules") {
        return false;
    }
    ["ts", "tsx", "mts", "mjs", "js", "cjs"].iter().any(|ext| path.ends_with(&format!(".test.{ext}")))
        || path.ends_with(".spec.ts")
}

/// Every tracked TS test file.
pub fn discover_ts(repo: &Repo) -> Result<BTreeSet<String>, String> {
    Ok(repo.tracked_files(&TS_ROOTS)?.into_iter().filter(|p| is_ts_test(p)).collect())
}

/// Problem severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Fails the check.
    Error,
    /// Printed only.
    Warning,
}

/// One finding: `path: rule: detail`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Problem {
    /// Error or warning.
    pub severity: Severity,
    /// The TS or Rust path concerned.
    pub path: String,
    /// Rule id.
    pub rule: &'static str,
    /// Detail.
    pub detail: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let level = if self.severity == Severity::Error { "error" } else { "warning" };
        write!(f, "{level}: {}: {}: {}", self.path, self.rule, self.detail)
    }
}

/// `parity check` options.
#[derive(Debug, Clone, Default)]
pub struct CheckOptions {
    /// `--strict`: stale ports and unregistered TS files are errors.
    pub strict: bool,
    /// `--milestone <m>`: every entry of `m` must be ported or not-applicable.
    pub milestone: Option<String>,
}

/// Everything the check, report and verify commands share.
pub struct Context {
    /// The repository.
    pub repo: Repo,
    /// The ledger.
    pub ledger: Ledger,
    /// Shard files not listed in the index.
    pub unlisted_shards: Vec<String>,
    /// Tracked TS test files.
    pub tracked: BTreeSet<String>,
    /// Scanned Rust files by repo-relative path.
    pub rust: BTreeMap<String, RustFile>,
}

impl Context {
    /// Load the ledger, discover TS files and scan Rust.
    pub fn load(repo: &Repo) -> Result<Self, String> {
        let (ledger, unlisted_shards) = Ledger::load(repo)?;
        let tracked = discover_ts(repo)?;
        let rust = rust_scan::scan(repo).into_iter().map(|f| (f.path.clone(), f)).collect();
        Ok(Self { repo: repo.clone(), ledger, unlisted_shards, tracked, rust })
    }

    /// TS titles of a tracked file (empty when unreadable).
    pub fn titles(&self, ts: &str) -> Vec<String> {
        std::fs::read_to_string(self.repo.root.join(ts))
            .map(|src| ts_titles(&src).iter().map(|t| t.text().to_owned()).collect())
            .unwrap_or_default()
    }

    /// The `/// ts:` titles found in an entry's Rust files.
    pub fn ported_titles(&self, entry: &Entry) -> BTreeSet<String> {
        entry
            .rust
            .iter()
            .filter_map(|p| self.rust.get(p))
            .flat_map(|f| f.tests.iter().map(|t| t.title.clone()))
            .collect()
    }
}

fn error(path: &str, rule: &'static str, detail: impl Into<String>) -> Problem {
    Problem { severity: Severity::Error, path: path.to_owned(), rule, detail: detail.into() }
}

fn warning(path: &str, rule: &'static str, detail: impl Into<String>) -> Problem {
    Problem { severity: Severity::Warning, path: path.to_owned(), rule, detail: detail.into() }
}

/// The crate a scanned file belongs to (`name` of the nearest `Cargo.toml`), underscored.
fn crate_of(repo: &Repo, file: &str, cache: &mut HashMap<PathBuf, Option<String>>) -> Option<String> {
    let mut dir = repo.root.join(file);
    while dir.pop() {
        if !dir.starts_with(repo.rust()) {
            return None;
        }
        let manifest = dir.join("Cargo.toml");
        if let Some(name) = cache.get(&manifest) {
            return name.clone();
        }
        if manifest.is_file() {
            let name = package_name(&manifest);
            cache.insert(manifest, name.clone());
            return name;
        }
    }
    None
}

/// `name = "..."` of a manifest's `[package]`, underscored.
pub fn package_name(manifest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package && let Some(value) = line.strip_prefix("name") {
            let value = value.trim_start().strip_prefix('=')?.trim().trim_matches('"');
            return Some(value.replace('-', "_"));
        }
    }
    None
}

/// Run every structural rule.
pub fn check(ctx: &Context, options: &CheckOptions) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut crate_cache = HashMap::new();
    for shard in &ctx.unlisted_shards {
        problems.push(error(
            &format!("rust/parity/entries/{shard}.json"),
            "unlisted-shard",
            "not listed in tests.json",
        ));
    }
    if ctx.ledger.index.version != 1 {
        problems.push(error("rust/parity/tests.json", "schema", "version must be 1"));
    }
    let mut seen: HashMap<&str, &str> = HashMap::new();
    for (shard, entry) in ctx.ledger.entries() {
        if let Some(first) = seen.insert(&entry.ts, shard) {
            problems.push(error(&entry.ts, "duplicate-entry", format!("in shards {first} and {shard}")));
        }
        check_entry(ctx, entry, options, &mut crate_cache, &mut problems);
    }
    // Every port-of header names an entry that lists the file; pending entries have no port.
    let by_ts: HashMap<&str, &Entry> = ctx.ledger.entries().map(|(_, e)| (e.ts.as_str(), e)).collect();
    for file in ctx.rust.values() {
        if file.port_of.len() > 1 {
            problems.push(error(&file.path, "one-port-per-file", format!("{} port-of headers", file.port_of.len())));
        }
        if file.port_of.is_empty() && !file.tests.is_empty() {
            problems.push(error(&file.path, "ts-title-without-port", "/// ts: titles need a //! port-of: header"));
        }
        // One TS case per Rust test: several `/// ts:` titles stacked on one function hide
        // condensed ports that drop most of the TS assertions.
        let mut per_fn: HashMap<&str, usize> = HashMap::new();
        for test in file.tests.iter().filter(|t| !t.function.is_empty()) {
            *per_fn.entry(test.function.as_str()).or_default() += 1;
        }
        let mut stacked: Vec<(&str, usize)> = per_fn.into_iter().filter(|(_, n)| *n > 1).collect();
        stacked.sort_unstable();
        for (function, count) in stacked {
            problems.push(error(
                &file.path,
                "stacked-ts-titles",
                format!("fn {function} carries {count} `/// ts:` titles; port each TS case as its own test"),
            ));
        }
        for test in &file.tests {
            if !test.is_test {
                problems.push(error(
                    &file.path,
                    "ts-title-not-on-test",
                    format!("line {}: \"{}\" does not label a test function", test.line, test.title),
                ));
            }
        }
        for ts in &file.port_of {
            match by_ts.get(ts.as_str()) {
                None => problems.push(error(&file.path, "orphan-port", format!("port-of {ts} has no ledger entry"))),
                Some(entry) if entry.status == "pending" => problems.push(error(
                    &entry.ts,
                    "pending-with-port",
                    format!("{} declares port-of; flip the entry to partial or ported", file.path),
                )),
                Some(entry) if !entry.rust.contains(&file.path) => problems.push(error(
                    &file.path,
                    "port-not-listed",
                    format!("the entry for {ts} does not list this file in `rust`"),
                )),
                Some(_) => {}
            }
        }
    }
    for ts in &ctx.tracked {
        if !seen.contains_key(ts.as_str()) {
            let detail = "tracked TS test file has no ledger entry (run `cargo xtask parity sync`)";
            problems.push(if options.strict {
                error(ts, "unregistered", detail)
            } else {
                warning(ts, "unregistered", detail)
            });
        }
    }
    problems.sort();
    problems
}

fn check_entry(
    ctx: &Context,
    entry: &Entry,
    options: &CheckOptions,
    crate_cache: &mut HashMap<PathBuf, Option<String>>,
    problems: &mut Vec<Problem>,
) {
    let ts = entry.ts.as_str();
    for (field, value, allowed) in [
        ("area", entry.area.as_str(), &AREAS[..]),
        ("kind", entry.kind.as_str(), &KINDS[..]),
        ("milestone", entry.milestone.as_str(), &MILESTONES[..]),
        ("status", entry.status.as_str(), &STATUSES[..]),
    ] {
        if !allowed.contains(&value) {
            problems.push(error(ts, "schema", format!("unknown {field} `{value}`")));
        }
    }
    for platform in entry.platforms.iter().flatten() {
        if !PLATFORMS.contains(&platform.as_str()) {
            problems.push(error(ts, "schema", format!("unknown platform `{platform}`")));
        }
    }
    if entry.spec.is_empty() || !ctx.repo.root.join(&entry.spec).is_file() {
        problems.push(error(ts, "spec", format!("spec `{}` does not exist", entry.spec)));
    }
    let tracked = ctx.tracked.contains(ts);
    let ahead = entry.status == "ts-ahead";
    if ahead && tracked {
        problems.push(error(
            ts,
            "ahead-tracked",
            "this checkout has the TS file now; flip the entry to ported or partial",
        ));
    }
    if entry.status != "ts-removed" && !ahead && !tracked {
        problems.push(error(ts, "untracked", "neither a tracked TS test file nor `ts-removed`"));
    }
    if entry.status == "not-applicable" {
        match entry.na_category.as_deref() {
            None => problems.push(error(ts, "na-category", "not-applicable needs naCategory")),
            Some(c) if !NA_CATEGORIES.contains(&c) => {
                problems.push(error(ts, "schema", format!("unknown naCategory `{c}`")))
            }
            Some("replaced") if entry.covered_by.is_empty() => {
                problems.push(error(ts, "covered-by", "a `replaced` entry needs coveredBy"))
            }
            Some(_) => {}
        }
        if entry.reason.as_deref().is_none_or(str::is_empty) {
            problems.push(error(ts, "reason", "not-applicable needs a reason"));
        }
    }
    for id in &entry.covered_by {
        if !resolve_test_id(ctx, id, crate_cache) {
            problems.push(error(ts, "covered-by", format!("`{id}` is not an existing #[test] function")));
        }
    }
    // A `ts-ahead` port answers to every rule that does not need the TS file.
    let ported = entry.status == "ported" || entry.status == "partial" || ahead;
    if (entry.status == "partial" || ahead) && entry.reason.as_deref().is_none_or(str::is_empty) {
        problems.push(error(ts, "reason", format!("{} needs a reason", entry.status)));
    }
    if !ported && !entry.rust.is_empty() && entry.status != "ts-removed" {
        problems.push(error(ts, "rust-on-unported", format!("status `{}` lists Rust files", entry.status)));
    }
    let titles = if tracked { ctx.titles(ts) } else { Vec::new() };
    let title_set: BTreeSet<&str> = titles.iter().map(String::as_str).collect();
    for case in &entry.excluded_cases {
        if tracked && !title_set.contains(case.title.as_str()) {
            problems.push(error(ts, "stale-exclusion", format!("excluded title \"{}\" is not a TS title", case.title)));
        }
        if let Some(m) = &case.milestone
            && !MILESTONES.contains(&m.as_str())
        {
            problems.push(error(ts, "schema", format!("unknown excluded-case milestone `{m}`")));
        }
        if let Some(c) = &case.na_category
            && !CASE_NA_CATEGORIES.contains(&c.as_str())
        {
            problems.push(error(ts, "schema", format!("unknown excluded-case naCategory `{c}`")));
        }
        if case.milestone.as_deref() == Some("n/a") && case.na_category.is_none() {
            problems.push(error(ts, "exclusion", format!("\"{}\": milestone n/a needs naCategory", case.title)));
        }
        if case.na_category.as_deref() == Some("replaced") && case.covered_by.is_empty() {
            problems.push(error(ts, "covered-by", format!("\"{}\": a replaced case needs coveredBy", case.title)));
        }
        for id in &case.covered_by {
            if !resolve_test_id(ctx, id, crate_cache) {
                problems.push(error(
                    ts,
                    "covered-by",
                    format!("\"{}\": `{id}` is not an existing #[test] function", case.title),
                ));
            }
        }
        if entry.status == "partial" && case.milestone.is_none() {
            problems.push(error(
                ts,
                "exclusion",
                format!("\"{}\": a partial entry's exclusions need a milestone", case.title),
            ));
        }
    }
    if ported {
        let mut dupes = BTreeSet::new();
        let mut once = BTreeSet::new();
        for t in &titles {
            // A template title keeps `${...}` verbatim, so two loops that interpolate disjoint
            // values spell the same text while their runtime titles differ.
            if t != DYNAMIC && !t.contains("${") && !once.insert(t.as_str()) {
                dupes.insert(t.as_str());
            }
        }
        for t in dupes {
            problems.push(error(ts, "duplicate-ts-title", format!("\"{t}\" appears more than once")));
        }
        if entry.rust.is_empty() {
            problems.push(error(ts, "rust", format!("status `{}` needs Rust files", entry.status)));
        }
        if entry.ported_against.is_none() {
            problems.push(error(ts, "ported-against", "set portedAgainst when porting"));
        }
        for path in &entry.rust {
            match ctx.rust.get(path) {
                None => problems.push(error(ts, "rust-missing", format!("{path} does not exist"))),
                Some(file) if !file.port_of.iter().any(|p| p == ts) => {
                    problems.push(error(ts, "port-of-header", format!("{path} lacks `//! port-of: {ts}`")))
                }
                Some(_) => {}
            }
        }
        let rust_titles = ctx.ported_titles(entry);
        if rust_titles.is_empty() && !entry.rust.is_empty() {
            problems.push(error(
                ts,
                "no-ported-titles",
                format!("status `{}` needs at least one `/// ts:` test in its Rust files", entry.status),
            ));
        }
        for t in &rust_titles {
            if tracked && !title_set.contains(t.as_str()) {
                problems.push(error(ts, "renamed-title", format!("Rust title \"{t}\" matches no TS title")));
            }
        }
        let excluded: BTreeSet<&str> = entry.excluded_cases.iter().map(|c| c.title.as_str()).collect();
        for t in &title_set {
            if !rust_titles.contains(*t) && !excluded.contains(t) {
                problems.push(error(ts, "missing-title", format!("TS title \"{t}\" is neither ported nor excluded")));
            }
        }
        if options.strict
            && tracked
            && let Some(against) = &entry.ported_against
            && sha256_file(&ctx.repo.root.join(ts)).is_ok_and(|sha| sha != against.sha256)
        {
            problems.push(error(ts, "stale-port", format!("TS file changed since {}", against.commit)));
        }
    }
    if let Some(m) = &options.milestone
        && &entry.milestone == m
    {
        if !matches!(entry.status.as_str(), "ported" | "not-applicable" | "ts-ahead") {
            problems.push(error(ts, "milestone", format!("{m} entry is `{}`", entry.status)));
        }
        for case in &entry.excluded_cases {
            if case.milestone.as_deref() == Some(m.as_str()) {
                problems.push(error(ts, "milestone", format!("\"{}\" is excluded to {m} itself", case.title)));
            }
            if case.milestone.is_none() && case.na_category.is_none() {
                problems.push(error(
                    ts,
                    "milestone",
                    format!("\"{}\": exclusion has no milestone or naCategory", case.title),
                ));
            }
        }
    }
    // A milestone also closes the cases an earlier milestone's entry deferred to it: a v0.1 row
    // with a case excluded to v0.2 is not done at v0.2.
    if let Some(m) = &options.milestone
        && let (Some(gate), Some(own)) = (milestone_rank(m), milestone_rank(&entry.milestone))
        && own < gate
    {
        for case in &entry.excluded_cases {
            if let Some(case_m) = case.milestone.as_deref()
                && milestone_rank(case_m).is_some_and(|rank| rank > own && rank <= gate)
            {
                problems.push(error(
                    ts,
                    "milestone",
                    format!("\"{}\" is excluded to {case_m}, due by {m}", case.title),
                ));
            }
        }
    }
}

/// The order of the numbered milestones (`v0.1` = 0 …); `later` and `n/a` have none.
fn milestone_rank(milestone: &str) -> Option<usize> {
    MILESTONES.iter().take_while(|m| m.starts_with('v')).position(|m| *m == milestone)
}

/// The milestone gate (master plan 8.1 item 7, 7.3): `parity check --milestone <m>` reports no
/// error. `Err` holds every error in ledger order, so `ci` can print them and fail. An unknown
/// milestone is itself an error.
pub fn milestone_gate(ctx: &Context, milestone: &str) -> Result<(), Vec<Problem>> {
    if !MILESTONES.contains(&milestone) {
        return Err(vec![error("rust/parity/tests.json", "milestone", format!("unknown milestone `{milestone}`"))]);
    }
    let options = CheckOptions { strict: false, milestone: Some(milestone.to_owned()) };
    let errors: Vec<Problem> = check(ctx, &options).into_iter().filter(|p| p.severity == Severity::Error).collect();
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

/// What `ci` prints when the gate fails: the error count, then the first `limit` errors, then
/// how many more there are and the command that lists them all.
pub fn gate_summary(milestone: &str, errors: &[Problem], limit: usize) -> String {
    let mut out = format!("milestone gate {milestone}: NOT MET, {} errors\n", errors.len());
    for p in errors.iter().take(limit) {
        out.push_str(&format!("{p}\n"));
    }
    if errors.len() > limit {
        out.push_str(&format!("... and {} more\n", errors.len() - limit));
    }
    out.push_str(&format!("run `cargo xtask parity check --milestone {milestone}` for the full list\n"));
    out
}

fn resolve_test_id(ctx: &Context, id: &str, cache: &mut HashMap<PathBuf, Option<String>>) -> bool {
    let mut parts = id.split("::");
    let (Some(krate), Some(function)) = (parts.next(), id.rsplit("::").next()) else { return false };
    let krate = krate.replace('-', "_");
    ctx.rust.values().any(|file| {
        file.test_functions.iter().any(|f| f == function)
            && crate_of(&ctx.repo, &file.path, cache).as_deref() == Some(&krate)
    })
}

/// `parity verify --junit <path>`: every `/// ts:` test of a ported or partial entry ran and
/// passed. Returns the missing or failing tests.
pub fn verify(ctx: &Context, junit_xml: &str) -> Vec<Problem> {
    let cases = junit::parse(junit_xml);
    let mut crate_cache = HashMap::new();
    let mut problems = Vec::new();
    for (_, entry) in ctx.ledger.entries() {
        if entry.status != "ported" && entry.status != "partial" {
            continue;
        }
        for path in &entry.rust {
            let Some(file) = ctx.rust.get(path) else { continue };
            let krate = crate_of(&ctx.repo, path, &mut crate_cache).unwrap_or_default().replace('_', "-");
            for test in &file.tests {
                let found = cases.iter().find(|c| {
                    (c.suite == krate || c.suite.starts_with(&format!("{krate}::")))
                        && (c.name == test.function || c.name.ends_with(&format!("::{}", test.function)))
                });
                match found.map(|c| c.outcome) {
                    Some(Outcome::Passed) => {}
                    Some(Outcome::Failed) => {
                        problems.push(error(path, "verify-failed", format!("{} failed", test.function)))
                    }
                    Some(Outcome::Skipped) => {
                        problems.push(error(path, "verify-skipped", format!("{} did not run (ignored)", test.function)))
                    }
                    None => problems.push(error(
                        path,
                        "verify-missing",
                        format!("{} (\"{}\") is not in the JUnit report", test.function, test.title),
                    )),
                }
            }
        }
    }
    problems
}

/// One row of `parity report`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ReportRow {
    /// Area.
    pub area: String,
    /// Milestone.
    pub milestone: String,
    /// Entries.
    pub files: usize,
    /// Entries by status.
    pub by_status: BTreeMap<String, usize>,
    /// TS cases (titles) across the entries.
    pub cases: usize,
    /// Cases matched by a Rust `/// ts:` title.
    pub ported_cases: usize,
}

/// `parity report`'s data.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    /// Total entries.
    pub entries: usize,
    /// Entries per milestone.
    pub by_milestone: BTreeMap<String, usize>,
    /// Entries per status.
    pub by_status: BTreeMap<String, usize>,
    /// Area x milestone rows.
    pub rows: Vec<ReportRow>,
    /// Ported entries whose TS file changed since `portedAgainst`.
    pub stale: Vec<String>,
}

/// Build the report.
pub fn report(ctx: &Context) -> Report {
    let mut report = Report::default();
    let mut rows: BTreeMap<(String, String), ReportRow> = BTreeMap::new();
    for (_, entry) in ctx.ledger.entries() {
        report.entries += 1;
        *report.by_milestone.entry(entry.milestone.clone()).or_default() += 1;
        *report.by_status.entry(entry.status.clone()).or_default() += 1;
        let row = rows.entry((entry.area.clone(), entry.milestone.clone())).or_insert_with(|| ReportRow {
            area: entry.area.clone(),
            milestone: entry.milestone.clone(),
            ..ReportRow::default()
        });
        row.files += 1;
        *row.by_status.entry(entry.status.clone()).or_default() += 1;
        let titles = ctx.titles(&entry.ts);
        row.cases += titles.len();
        if entry.status == "ported" || entry.status == "partial" {
            let ported = ctx.ported_titles(entry);
            row.ported_cases += titles.iter().filter(|t| ported.contains(*t)).count();
            if let Some(against) = &entry.ported_against
                && sha256_file(&ctx.repo.root.join(&entry.ts)).is_ok_and(|sha| sha != against.sha256)
            {
                report.stale.push(entry.ts.clone());
            }
        }
    }
    report.rows = rows.into_values().collect();
    report
}

/// Render the report as text or Markdown.
pub fn render_report(report: &Report, markdown: bool) -> String {
    let mut out = String::new();
    let counts = |m: &BTreeMap<String, usize>| m.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", ");
    if markdown {
        out.push_str(&format!(
            "# Parity report\n\n{} entries. By milestone: {}. By status: {}.\n\n",
            report.entries,
            counts(&report.by_milestone),
            counts(&report.by_status)
        ));
        out.push_str("| Area | Milestone | Files | Status | Cases ported |\n| --- | --- | ---: | --- | ---: |\n");
        for r in &report.rows {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {}/{} |\n",
                r.area,
                r.milestone,
                r.files,
                counts(&r.by_status),
                r.ported_cases,
                r.cases
            ));
        }
    } else {
        out.push_str(&format!(
            "entries: {}\nby milestone: {}\nby status: {}\n\n",
            report.entries,
            counts(&report.by_milestone),
            counts(&report.by_status)
        ));
        out.push_str(&format!("{:<18} {:<9} {:>6}  {:>13}  status\n", "area", "milestone", "files", "cases ported"));
        for r in &report.rows {
            out.push_str(&format!(
                "{:<18} {:<9} {:>6}  {:>13}  {}\n",
                r.area,
                r.milestone,
                r.files,
                format!("{}/{}", r.ported_cases, r.cases),
                counts(&r.by_status)
            ));
        }
    }
    if !report.stale.is_empty() {
        out.push_str(&format!("\nstale ports: {}\n", report.stale.join(", ")));
    }
    out
}

/// `parity sync`: add new TS files as pending and mark deleted ones `ts-removed`. Returns
/// (added, removed).
pub fn sync(repo: &Repo) -> Result<(usize, usize), String> {
    let (mut ledger, _) = Ledger::load(repo)?;
    let tracked = discover_ts(repo)?;
    let mut known = BTreeSet::new();
    let mut removed = 0;
    for entries in ledger.shards.values_mut() {
        for entry in entries.iter_mut() {
            known.insert(entry.ts.clone());
            if !tracked.contains(&entry.ts) && !matches!(entry.status.as_str(), "ts-removed" | "ts-ahead") {
                entry.status = "ts-removed".to_owned();
                removed += 1;
            }
        }
    }
    let mut added = 0;
    for ts in tracked.difference(&known) {
        let source = std::fs::read_to_string(repo.root.join(ts)).unwrap_or_default();
        let area = seed::classify_area(ts);
        let entry = Entry {
            ts: ts.clone(),
            area: area.to_owned(),
            spec: seed::spec_for_area(area).to_owned(),
            kind: seed::classify_kind(ts, &source).to_owned(),
            milestone: "later".to_owned(),
            status: "pending".to_owned(),
            rust: Vec::new(),
            platforms: None,
            excluded_cases: Vec::new(),
            na_category: None,
            covered_by: Vec::new(),
            reason: None,
            ported_against: None,
        };
        ledger.shards.entry(format!("later-{area}")).or_default().push(entry);
        added += 1;
    }
    ledger.save(repo)?;
    Ok((added, removed))
}

/// Read a JUnit file.
pub fn read_junit(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

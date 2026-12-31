//! `cargo xtask aiden-rules`: the AGENTS.md / DESIGN.md source rules (port of
//! `scripts/check-aiden-rules.mjs`).
//!
//! checks the rules a script can check: brain icons, focus treatments on text entry, overlay DOM
//! sniffing, governed endpoints, source-grep tests, literal motion curves, default-session owners,
//! loopback listeners, local structural guards and body readers, shared IPC contracts, the remote
//! protocol barrel, Settings paths and description lengths, and the renderer colour / status-border /
//! focus-ring unification rules. The React hook rules stay with the TypeScript checker
//! ([`react_rules`]). A line that needs an exception takes
//! `// check-aiden-rules: allow <rule> <why>` on or above it; whole files or per-file budgets live
//! in `scripts/aiden-rules-allowlist.json`. A budget (`max`) is an upper bound: a loose one is a notice,
//! never a problem. There is deliberately no `--update`.

#![allow(clippy::expect_used, reason = "the regular expressions are compile-time constants")]

pub mod lexer;
mod rules;
pub mod rune_rules;
mod settings_and_protocol_rules;
mod shared_ipc_contracts;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::Command;

use regex::Regex;
use serde_json::Value;

use crate::paths::Repo;

/// The allowlist path (also the `file` of allowlist problems).
pub const ALLOWLIST_PATH: &str = "scripts/aiden-rules-allowlist.json";

/// One problem, in the TS checker's shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Repo-relative POSIX path.
    pub file: String,
    /// 1-based line.
    pub line: usize,
    /// The rule id (or `allowlist`).
    pub rule: &'static str,
    /// The message.
    pub message: String,
}

/// What one run found.
#[derive(Debug, Default)]
pub struct CheckResult {
    /// Problems, sorted like the TS checker.
    pub problems: Vec<Problem>,
    /// Budgets that can be lowered or removed; they never fail the check.
    pub notices: Vec<Problem>,
    /// Inline allowances honored.
    pub allowances: usize,
    /// Allowlist entries in force.
    pub allowlist_count: usize,
}

/// One `scripts/aiden-rules-allowlist.json` entry.
#[derive(Debug, Clone, Default)]
pub struct AllowlistEntry {
    /// Rule id.
    pub rule: String,
    /// Repo-relative file.
    pub file: String,
    /// Why the exception exists.
    pub reason: String,
    /// Optional per-file budget.
    pub max: Option<i64>,
    /// Whether the JSON carried a `max` key (valid or not).
    pub max_present: bool,
}

/// The rules only `scripts/check-aiden-rules.mjs` holds.
#[must_use]
pub fn react_rules() -> &'static [&'static str] {
    &rules::REACT_RULES
}

/// Parse the allowlist JSON (an array of entries).
///
/// # Errors
/// The file is not a JSON array.
pub fn parse_allowlist(text: &str) -> Result<Vec<AllowlistEntry>, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| format!("{ALLOWLIST_PATH}: {error}"))?;
    let entries = value.as_array().ok_or_else(|| format!("{ALLOWLIST_PATH}: expected a JSON array"))?;
    Ok(entries
        .iter()
        .map(|entry| {
            let object = entry.as_object();
            let field =
                |name: &str| object.and_then(|object| object.get(name)).and_then(Value::as_str).map(str::to_owned);
            let max = object.and_then(|object| object.get("max"));
            AllowlistEntry {
                rule: field("rule").unwrap_or_default(),
                file: field("file").unwrap_or_default(),
                reason: field("reason").unwrap_or_default(),
                max: max.and_then(Value::as_i64),
                max_present: max.is_some(),
            }
        })
        .collect())
}

fn blank_for_duplicates(entry: &AllowlistEntry) -> String {
    format!("{}\0{}", entry.rule, entry.file)
}

fn inline_allowance(line: &str, rule: &str) -> Option<Option<String>> {
    static ALLOW_COMMENT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"check-aiden-rules:\s*allow\s+([\w-]+)(?:\s+(.*?))?\s*(?:\*/\s*\}?)?\s*$").expect("allow comment")
    });
    let captures = ALLOW_COMMENT.captures(line)?;
    if captures.get(1)?.as_str() != rule {
        return None;
    }
    Some(captures.get(2).map(|reason| reason.as_str().trim().to_owned()).filter(|reason| !reason.is_empty()))
}

fn is_relevant_file(file: &str) -> bool {
    static RELEVANT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"\.(?:[cm]?[jt]s|tsx|jsx|css|svg|png|webp)$").expect("relevant file regex")
    });
    static SKIPPED_DIR: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(^|/)(node_modules|dist|out|build|\.git|\.memory|DerivedData|\.gradle)/")
            .expect("skipped dir regex")
    });
    RELEVANT.is_match(file)
        && !SKIPPED_DIR.is_match(file)
        && !["packages/cli/dist/", "docs/", "gui/", "website/"].iter().any(|prefix| file.starts_with(prefix))
}

fn is_text_rule_file(file: &str) -> bool {
    static TEXT: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"\.(?:[cm]?[jt]s|tsx|jsx|css)$").expect("text rule regex"));
    TEXT.is_match(file)
}

fn lexed_for(file: &str, text: &str) -> lexer::Lexed {
    if rules::is_code_file(file) { lexer::lex(text) } else { lexer::Lexed::default() }
}

/// Run every rule over `files` (`[path, text]`), applying `allowlist` and inline allowances.
#[must_use]
pub fn check_aiden_rules(
    files: &[(String, String)],
    allowlist: &[AllowlistEntry],
    allowlist_path: &str,
    context_files: &[(String, String)],
) -> CheckResult {
    let mut problems: Vec<Problem> = Vec::new();
    let mut allowances = 0usize;
    let mut entries: BTreeMap<String, (usize, &AllowlistEntry, Problem)> = BTreeMap::new();
    for (index, entry) in allowlist.iter().enumerate() {
        let at =
            Problem { file: allowlist_path.to_owned(), line: index + 2, rule: "allowlist", message: String::new() };
        if !rules::is_rule(&entry.rule) {
            problems.push(Problem { message: format!("unknown rule \"{}\"", entry.rule), ..at });
            continue;
        }
        if entry.file.is_empty() {
            problems.push(Problem { message: format!("{} entry has no file", entry.rule), ..at });
            continue;
        }
        if entry.reason.trim().is_empty() {
            problems.push(Problem { message: format!("{} {} has no reason", entry.rule, entry.file), ..at });
            continue;
        }
        if entry.max_present && entry.max.is_none_or(|max| max < 1) {
            problems.push(Problem {
                message: format!("{} {} max must be a positive integer", entry.rule, entry.file),
                ..at
            });
            continue;
        }
        let key = blank_for_duplicates(entry);
        if entries.contains_key(&key) {
            problems.push(Problem { message: format!("{} {} is listed twice", entry.rule, entry.file), ..at });
            continue;
        }
        entries.insert(key, (index + 2, entry, at));
    }

    // Like the TS `filesByPath` map: a checked file's text replaces a context file's.
    let checked: HashSet<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
    let known: Vec<(String, String)> = context_files
        .iter()
        .filter(|(path, _)| !checked.contains(path.as_str()))
        .chain(files.iter())
        .cloned()
        .collect();

    let mut hits_by_key: BTreeMap<String, Vec<Problem>> = BTreeMap::new();
    for (path, text) in files {
        let lexed = lexed_for(path, text);
        let source =
            rules::Source { file: path, text, lines: text.split('\n').collect(), lexed: &lexed, files: &known };
        for (rule, hit) in rules::run(&source) {
            let mut anchors = vec![hit.line];
            anchors.extend(hit.allow_lines.iter().copied());
            let mut allowance = None;
            'anchors: for anchor in anchors {
                for candidate in [
                    anchor.checked_sub(1).and_then(|line| source.lines.get(line)),
                    anchor.checked_sub(2).and_then(|line| source.lines.get(line)),
                ] {
                    let Some(line) = candidate else { continue };
                    if let Some(reason) = inline_allowance(line, rule) {
                        allowance = Some(reason);
                        break 'anchors;
                    }
                }
            }
            match allowance {
                Some(Some(_)) => {
                    allowances += 1;
                }
                Some(None) => problems.push(Problem {
                    file: path.clone(),
                    line: hit.line,
                    rule,
                    message: "inline allowance needs a reason after the rule id".to_owned(),
                }),
                None => {
                    let key = format!("{rule}\0{path}");
                    hits_by_key.entry(key).or_default().push(Problem {
                        file: path.clone(),
                        line: hit.line,
                        rule,
                        message: hit.message,
                    });
                }
            }
        }
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (key, hits) in &hits_by_key {
        counts.insert(key.clone(), hits.len());
        match entries.get(key) {
            None => problems.extend(hits.iter().cloned()),
            Some((_, entry, _)) => {
                if let Some(max) = entry.max
                    && hits.len() as i64 > max
                {
                    problems.extend(hits.iter().map(|hit| Problem {
                        message: format!("{} ({} in file, allowlist budget is {max})", hit.message, hits.len()),
                        ..hit.clone()
                    }));
                }
            }
        }
    }
    let mut notices = Vec::new();
    for (key, (line, entry, at)) in &entries {
        if rules::REACT_RULES.contains(&entry.rule.as_str()) {
            continue;
        }
        let count = counts.get(key).copied().unwrap_or(0);
        if let Some(max) = entry.max {
            let step = match count {
                0 => "remove entry".to_owned(),
                count if (count as i64) < max => format!("lower max to {count}"),
                _ => continue,
            };
            let hits = if count == 0 { " has no hits" } else { "" };
            notices.push(Problem {
                line: *line,
                message: format!("allowlist budget can tighten — {step} ({} {}{hits})", entry.rule, entry.file),
                ..at.clone()
            });
        } else if count == 0 {
            problems.push(Problem {
                line: *line,
                message: format!("stale allowlist entry — remove it ({} {} has no hits)", entry.rule, entry.file),
                ..at.clone()
            });
        }
    }

    problems.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)).then(a.rule.cmp(b.rule)));
    notices.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)).then(a.rule.cmp(b.rule)));
    CheckResult { problems, notices, allowances, allowlist_count: allowlist.len() }
}

fn git(repo: &Repo, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(&repo.root)
        .args(args)
        .output()
        .map_err(|error| format!("git {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(output.stdout)
}

fn list_repo_files(repo: &Repo) -> Result<Vec<String>, String> {
    let output = git(repo, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
    let mut seen = HashSet::new();
    Ok(output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .filter(|path| is_relevant_file(path))
        .filter(|path| seen.insert(path.clone()))
        .collect())
}

fn read_repo_files(root: &Path, files: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut entries = Vec::with_capacity(files.len());
    for file in files {
        if !is_text_rule_file(file) {
            entries.push((file.clone(), String::new()));
            continue;
        }
        match std::fs::read_to_string(root.join(file)) {
            Ok(text) => entries.push((file.clone(), text)),
            // Deleted but still in the index.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{file}: {error}")),
        }
    }
    Ok(entries)
}

fn read_allowlist(repo: &Repo) -> Result<Vec<AllowlistEntry>, String> {
    let path = repo.root.join(ALLOWLIST_PATH);
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse_allowlist(&text)
}

/// Check the whole working tree, like `node scripts/check-aiden-rules.mjs`, plus Rune UI rules.
///
/// # Errors
/// The git listing, file read or allowlist parse failure.
pub fn check_repo(repo: &Repo) -> Result<CheckResult, String> {
    let files = list_repo_files(repo)?;
    let entries = read_repo_files(&repo.root, &files)?;
    let allowlist = read_allowlist(repo)?;
    let mut result = check_aiden_rules(&entries, &allowlist, ALLOWLIST_PATH, &[]);
    let rune_result = rune_rules::check_repo(repo)?;
    merge_check_results(&mut result, rune_result);
    Ok(result)
}

fn merge_check_results(dst: &mut CheckResult, src: CheckResult) {
    dst.problems.extend(src.problems);
    dst.notices.extend(src.notices);
    dst.allowances += src.allowances;
    dst.allowlist_count += src.allowlist_count;
    dst.problems.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)).then(a.rule.cmp(b.rule)));
}

pub(crate) fn git_blob(repo: &Repo, file: &str) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&git(repo, &["show", &format!(":{file}")])?).into_owned())
}

pub(crate) fn is_regular_mode(mode: &str) -> bool {
    mode == "100644" || mode == "100755"
}

/// `git ls-files --stage -z` as `(path, mode)` pairs.
pub(crate) fn index_files_with_modes(repo: &Repo, pathspec: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let mut args = vec!["ls-files", "--stage", "-z"];
    if let Some(pathspec) = pathspec {
        args.extend(["--", pathspec]);
    }
    let output = git(repo, &args)?;
    Ok(output
        .split(|byte| *byte == 0)
        .filter_map(|record| {
            let tab = record.iter().position(|byte| *byte == b'\t')?;
            let mode = String::from_utf8_lossy(&record[..tab]).split_whitespace().next().unwrap_or("").to_owned();
            let path = String::from_utf8_lossy(&record[tab + 1..]).into_owned();
            (!path.is_empty()).then_some((path, mode))
        })
        .collect())
}

pub(crate) fn index_has_regular_file(repo: &Repo, file: &str) -> Result<bool, String> {
    Ok(index_files_with_modes(repo, Some(file))?.iter().any(|(path, mode)| path == file && is_regular_mode(mode)))
}

/// What a staged diff touches: present files (path -> new mode, in first-staged order) and deletions.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StagedChanges {
    /// Added, modified, copied or renamed-to paths with their new mode.
    pub present: Vec<(String, String)>,
    /// Deleted or renamed-from paths.
    pub deleted: HashSet<String>,
}

impl StagedChanges {
    pub(crate) fn has_present(&self, file: &str) -> bool {
        self.present.iter().any(|(path, _)| path == file)
    }

    fn set_present(&mut self, file: String, mode: String) {
        if let Some(entry) = self.present.iter_mut().find(|(path, _)| *path == file) {
            entry.1 = mode;
        } else {
            self.present.push((file, mode));
        }
    }
}

/// Parse `git diff --cached --raw -z` (port of `parseStagedRawDiff`).
#[must_use]
pub fn parse_staged_raw_diff(raw: &[u8]) -> StagedChanges {
    static META: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)^:(\d+)\s+(\d+)\s+[0-9a-f]+\s+[0-9a-f]+\s+([A-Z]\d*)$").expect("raw diff meta regex")
    });
    let tokens: Vec<String> =
        raw.split(|byte| *byte == 0).map(|token| String::from_utf8_lossy(token).into_owned()).collect();
    let mut changes = StagedChanges::default();
    let mut index = 0usize;
    while index < tokens.len() {
        let meta = &tokens[index];
        index += 1;
        if meta.is_empty() {
            continue;
        }
        let Some(captures) = META.captures(meta) else { continue };
        let new_mode = captures[2].to_owned();
        let code = captures[3].chars().next().unwrap_or(' ');
        if code == 'R' || code == 'C' {
            let old = tokens.get(index).cloned().unwrap_or_default();
            index += 1;
            let new = tokens.get(index).cloned().unwrap_or_default();
            index += 1;
            if code == 'R' && !old.is_empty() {
                changes.deleted.insert(old);
            }
            if !new.is_empty() {
                changes.deleted.remove(&new);
                changes.set_present(new, new_mode);
            }
        } else {
            let path = tokens.get(index).cloned().unwrap_or_default();
            index += 1;
            if path.is_empty() {
                continue;
            }
            if code == 'D' {
                changes.present.retain(|(present, _)| *present != path);
                changes.deleted.insert(path);
            } else {
                changes.deleted.remove(&path);
                changes.set_present(path, new_mode);
            }
        }
    }
    changes
}

fn indexed_text(repo: &Repo, file: &str) -> Result<String, String> {
    if is_text_rule_file(file) { git_blob(repo, file) } else { Ok(String::new()) }
}

/// Index blobs a staged run loads as IPC context, and every path reachable in the IPC graph.
type IpcContext = (Vec<(String, String)>, HashSet<String>);

/// The IPC context a staged run needs (port of `collectIndexIpcContextFiles`): starting from the
/// unified main IPC files and every shared IPC contract module, follow `export * from` edges through
/// regular index files. Returns the index blobs not already loaded, and every reachable path.
fn collect_index_ipc_context_files(
    repo: &Repo,
    files: &[(String, String)],
    deleted: &HashSet<String>,
) -> Result<IpcContext, String> {
    let loaded: BTreeMap<&str, &str> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let regular: HashSet<String> = index_files_with_modes(repo, None)?
        .into_iter()
        .filter(|(path, mode)| is_regular_mode(mode) && !deleted.contains(path) && is_relevant_file(path))
        .map(|(path, _)| path)
        .collect();
    let mut queue: Vec<String> =
        shared_ipc_contracts::unified_main_ipc_files().iter().map(|file| (*file).to_owned()).collect();
    let mut regular_sorted: Vec<&String> = regular.iter().collect();
    regular_sorted.sort();
    queue.extend(regular_sorted.into_iter().filter(|file| shared_ipc_contracts::is_shared_ipc_contract(file)).cloned());
    queue.extend(
        loaded.keys().filter(|file| shared_ipc_contracts::is_shared_ipc_contract(file)).map(|file| (*file).to_owned()),
    );
    let exists = |path: &str| regular.contains(path) || (loaded.contains_key(path) && !deleted.contains(path));

    let mut context = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    while let Some(file) = queue.pop() {
        if visited.contains(&file) || deleted.contains(&file) {
            continue;
        }
        visited.insert(file.clone());
        let text = if let Some(text) = loaded.get(file.as_str()) {
            (*text).to_owned()
        } else {
            if !regular.contains(&file) {
                continue;
            }
            let text = git_blob(repo, &file)?;
            context.push((file.clone(), text.clone()));
            text
        };
        for target in shared_ipc_contracts::star_reexport_targets(&file, &text, &exists) {
            if !visited.contains(&target) {
                queue.push(target);
            }
        }
    }
    Ok((context, visited))
}

const TYPES_FILE: &str = "renderer/lib/types.ts";
const CHECKER_SCRIPT: &str = "scripts/check-aiden-rules.mjs";

/// Check only staged files (port of `checkStagedAidenRules`): the staged allowlist scoped to the
/// touched files, a full index scan when the allowlist or the checker changes, and
/// `renderer/lib/types.ts` pulled in (with its IPC context) when a staged file is reachable from
/// its IPC re-export graph.
///
/// # Errors
/// The git listing, index read or allowlist parse failure.
pub fn check_staged(repo: &Repo) -> Result<CheckResult, String> {
    let changes = parse_staged_raw_diff(&git(repo, &["diff", "--cached", "--raw", "-z"])?);
    let StagedChanges { present, deleted } = &changes;
    if present.is_empty() && deleted.is_empty() {
        return Ok(CheckResult::default());
    }
    let allowlist = if index_has_regular_file(repo, ALLOWLIST_PATH)? {
        parse_allowlist(&git_blob(repo, ALLOWLIST_PATH)?)?
    } else {
        Vec::new()
    };
    let full_scan = changes.has_present(ALLOWLIST_PATH)
        || deleted.contains(ALLOWLIST_PATH)
        || changes.has_present(CHECKER_SCRIPT)
        || deleted.contains(CHECKER_SCRIPT);

    let mut files: Vec<(String, String)> = Vec::new();
    if full_scan {
        for (path, mode) in index_files_with_modes(repo, None)? {
            if is_relevant_file(&path) && is_regular_mode(&mode) {
                let text = indexed_text(repo, &path)?;
                files.push((path, text));
            }
        }
        // A full scan judges the whole index against the whole allowlist.
        let mut result = check_aiden_rules(&files, &allowlist, ALLOWLIST_PATH, &[]);
        merge_check_results(&mut result, rune_rules::check_staged(repo, &changes)?);
        return Ok(result);
    }

    for (path, mode) in present {
        if is_relevant_file(path) && is_regular_mode(mode) {
            files.push((path.clone(), indexed_text(repo, path)?));
        }
    }
    let mut touched: HashSet<String> =
        present.iter().map(|(path, _)| path.clone()).chain(deleted.iter().cloned()).collect();
    let mut context = Vec::new();
    if changes.has_present(TYPES_FILE) && !deleted.contains(TYPES_FILE) {
        context = collect_index_ipc_context_files(repo, &files, deleted)?.0;
    } else if !deleted.contains(TYPES_FILE)
        && present.iter().any(|(path, _)| !rules::is_test_file(path) && is_ts_source(path))
        && index_has_regular_file(repo, TYPES_FILE)?
    {
        let (graph_context, reachable) = collect_index_ipc_context_files(repo, &files, deleted)?;
        if present.iter().any(|(path, _)| reachable.contains(path)) {
            files.push((TYPES_FILE.to_owned(), git_blob(repo, TYPES_FILE)?));
            touched.insert(TYPES_FILE.to_owned());
            context = graph_context;
        }
    }

    let scoped: Vec<AllowlistEntry> =
        allowlist.into_iter().filter(|entry| touched.contains(entry.file.as_str())).collect();
    let mut result = if files.is_empty() && scoped.is_empty() {
        CheckResult::default()
    } else {
        check_aiden_rules(&files, &scoped, ALLOWLIST_PATH, &context)
    };
    merge_check_results(&mut result, rune_rules::check_staged(repo, &changes)?);
    Ok(result)
}

fn is_ts_source(file: &str) -> bool {
    file.ends_with(".ts") || file.ends_with(".tsx")
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::{StagedChanges, check_staged, parse_staged_raw_diff};
    use crate::paths::Repo;

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .unwrap_or_else(|error| panic!("git {args:?}: {error}"));
        assert!(status.success(), "git {args:?} failed");
    }

    fn write(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap_or(root)).unwrap_or_else(|error| panic!("{file}: {error}"));
        std::fs::write(path, text).unwrap_or_else(|error| panic!("{file}: {error}"));
    }

    fn repo() -> (tempfile::TempDir, Repo) {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("tempdir: {error}"));
        git(dir.path(), &["init", "-q"]);
        let root = dir.path().to_path_buf();
        write(&root, super::ALLOWLIST_PATH, "[]\n");
        write(&root, "renderer/lib/types.ts", "export interface ChatThing { id: string }\n");
        write(&root, "main/services/types.ts", "export * from \"./chat-types.js\";\n");
        write(&root, "main/services/chat-types.ts", "export const unrelated = 1;\n");
        write(&root, "main/services/other.ts", "export const other = 1;\n");
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "--no-verify", "-m", "base"]);
        (dir, Repo::at(root))
    }

    #[test]
    fn raw_diff_tracks_renames_deletes_and_modes() {
        let raw = b":100644 100644 aaa bbb M\0a.ts\0:100644 000000 aaa 000 D\0gone.ts\0:100644 100644 aaa bbb R100\0old.ts\0new.ts\0:000000 120000 000 ccc A\0link.ts\0";
        let changes = parse_staged_raw_diff(raw);
        assert_eq!(
            changes.present,
            vec![
                ("a.ts".to_owned(), "100644".to_owned()),
                ("new.ts".to_owned(), "100644".to_owned()),
                ("link.ts".to_owned(), "120000".to_owned()),
            ]
        );
        let mut deleted: Vec<&String> = changes.deleted.iter().collect();
        deleted.sort();
        assert_eq!(deleted, ["gone.ts", "old.ts"]);
        assert_eq!(parse_staged_raw_diff(b""), StagedChanges::default());
    }

    #[test]
    fn a_staged_file_reachable_from_the_ipc_graph_rechecks_renderer_lib_types() {
        let (dir, repo) = repo();
        let root = dir.path();
        // `renderer/lib/types.ts` is unchanged, but the staged edit makes it redeclare a symbol the
        // unified main IPC files now export through `export * from`.
        write(root, "main/services/chat-types.ts", "export interface ChatThing { id: string }\n");
        git(root, &["add", "-A"]);
        let result = check_staged(&repo).unwrap_or_else(|error| panic!("staged: {error}"));
        let problems: Vec<String> =
            result.problems.iter().map(|p| format!("{}:{} {} {}", p.file, p.line, p.rule, p.message)).collect();
        assert_eq!(
            problems,
            [
                "renderer/lib/types.ts:1 shared-ipc-contracts redeclares \"ChatThing\" from main/services/types.ts; re-export the shared IPC contract instead"
            ]
        );
    }

    #[test]
    fn a_staged_file_outside_the_ipc_graph_does_not_pull_in_renderer_lib_types() {
        let (dir, repo) = repo();
        let root = dir.path();
        write(root, "main/services/other.ts", "export interface ChatThing { id: string }\n");
        git(root, &["add", "-A"]);
        let result = check_staged(&repo).unwrap_or_else(|error| panic!("staged: {error}"));
        assert!(result.problems.is_empty(), "{:?}", result.problems);
    }

    #[test]
    fn a_staged_allowlist_change_scans_the_whole_index_against_the_whole_allowlist() {
        let (dir, repo) = repo();
        let root = dir.path();
        write(root, "main/services/chat-types.ts", "export interface ChatThing { id: string }\n");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "--no-verify", "-m", "redeclare"]);
        write(
            root,
            super::ALLOWLIST_PATH,
            "[{\"rule\":\"shared-ipc-contracts\",\"file\":\"renderer/lib/types.ts\",\"reason\":\"migrating\"}]\n",
        );
        git(root, &["add", "-A"]);
        let result = check_staged(&repo).unwrap_or_else(|error| panic!("staged: {error}"));
        assert!(result.problems.is_empty(), "{:?}", result.problems);
        assert_eq!(result.allowlist_count, 1);
    }
}

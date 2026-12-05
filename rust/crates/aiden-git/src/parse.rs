//! NUL-safe parsers for Git's machine output (`parseGitStatus`, `parseRemoteRefs`,
//! `parseGitReviewStatus`, `parseGitNumstat`, `parseGitNameStatus`). Paths may contain tabs and
//! newlines; records are split on NUL only.

use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_collator::options::CollatorOptions;
use icu_collator::preferences::CollationNumericOrdering;
use icu_collator::{CollatorBorrowed, CollatorPreferences};

/// At most this many ignored paths are kept.
pub const MANAGED_STATUS_PATH_LIMIT: usize = 4_096;

/// `ParsedStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedStatus {
    /// The branch name, or the first eight characters of a detached commit.
    pub branch: Option<String>,
    /// HEAD is detached.
    pub detached: bool,
    /// The branch has no commit yet.
    pub unborn: bool,
    /// Changed, conflicted and untracked entries.
    pub uncommitted: u64,
    /// Ignored entries.
    pub ignored: u64,
    /// Ignored paths, bounded by [`MANAGED_STATUS_PATH_LIMIT`].
    pub ignored_paths: Vec<String>,
    /// The upstream branch.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u64,
    /// Commits behind upstream.
    pub behind: u64,
}

fn parse_ab(record: &str) -> Option<(u64, u64)> {
    let rest = record.strip_prefix("# branch.ab +")?;
    let (ahead, behind) = rest.split_once(" -")?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(ahead) || !digits(behind) {
        return None;
    }
    Some((ahead.parse().ok()?, behind.parse().ok()?))
}

/// Parse `git status --porcelain=v2 --branch -z` without line or path splitting.
pub fn parse_git_status(raw: &str) -> ParsedStatus {
    let records: Vec<&str> = raw.split('\0').collect();
    let mut parsed = ParsedStatus::default();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() {
            continue;
        }
        if let Some(head) = record.strip_prefix("# branch.head ") {
            parsed.detached = head == "(detached)";
            if !parsed.detached && head != "(unknown)" {
                parsed.branch = Some(head.to_owned());
            }
        } else if let Some(oid) = record.strip_prefix("# branch.oid ") {
            if parsed.branch.is_none() {
                parsed.unborn = oid == "(initial)";
                if !parsed.unborn {
                    parsed.branch = Some(oid.chars().take(8).collect());
                }
            }
        } else if let Some(upstream) = record.strip_prefix("# branch.upstream ") {
            parsed.upstream = (!upstream.is_empty()).then(|| upstream.to_owned());
        } else if record.starts_with("# branch.ab ") {
            if let Some((ahead, behind)) = parse_ab(record) {
                parsed.ahead = ahead;
                parsed.behind = behind;
            }
        } else if record.starts_with("1 ") || record.starts_with("u ") || record.starts_with("? ") {
            parsed.uncommitted += 1;
        } else if let Some(path) = record.strip_prefix("! ") {
            parsed.ignored += 1;
            if parsed.ignored_paths.len() < MANAGED_STATUS_PATH_LIMIT {
                parsed.ignored_paths.push(path.to_owned());
            }
        } else if record.starts_with("2 ") {
            // Rename/copy records carry their original path as the next NUL record.
            parsed.uncommitted += 1;
            index += 1;
        }
    }
    parsed
}

fn trim_newlines(value: &str) -> &str {
    value.trim_matches('\n')
}

/// `parseRefList`: NUL-separated ref names.
pub fn parse_ref_list(raw: &str) -> Vec<String> {
    raw.split('\0').map(trim_newlines).filter(|v| !v.is_empty()).map(str::to_owned).collect()
}

/// `RemoteRefs`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteRefs {
    /// Remote branches (`origin/main`), without symbolic `HEAD` refs.
    pub branches: Vec<String>,
    /// The default branch: `origin`'s, then `upstream`'s, then the first remote's.
    pub default_branch: Option<String>,
}

/// Parse `for-each-ref --format=%(refname)%00%(symref)%00 refs/remotes`.
pub fn parse_remote_refs(raw: &str) -> RemoteRefs {
    let fields: Vec<&str> = raw.split('\0').map(trim_newlines).collect();
    let mut branches = Vec::new();
    let mut defaults: Vec<(String, String)> = Vec::new();
    let mut index = 0;
    while index + 1 < fields.len() {
        let (reference, target) = (fields[index], fields[index + 1]);
        index += 2;
        let Some(short) = reference.strip_prefix("refs/remotes/") else { continue };
        if target.is_empty() {
            branches.push(short.to_owned());
            continue;
        }
        let Some(prefix) = reference.strip_suffix("/HEAD") else { continue };
        let Some(branch) = target.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('/')) else { continue };
        let remote = prefix.strip_prefix("refs/remotes/").unwrap_or(prefix);
        defaults.push((branch.to_owned(), remote.to_owned()));
    }
    let preferred = defaults
        .iter()
        .find(|(_, remote)| remote == "origin")
        .or_else(|| defaults.iter().find(|(_, remote)| remote == "upstream"))
        .or_else(|| defaults.first());
    RemoteRefs { branches, default_branch: preferred.map(|(branch, _)| branch.clone()) }
}

/// A Review file status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFileStatus {
    /// Added.
    Added,
    /// Modified.
    Modified,
    /// Deleted.
    Deleted,
    /// Renamed.
    Renamed,
    /// Copied.
    Copied,
    /// Untracked.
    Untracked,
    /// Conflicted.
    Conflicted,
}

impl ReviewFileStatus {
    /// The TS value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
            Self::Renamed => "renamed",
            Self::Copied => "copied",
            Self::Untracked => "untracked",
            Self::Conflicted => "conflicted",
        }
    }
}

/// `GitReviewFile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFile {
    /// The path.
    pub path: String,
    /// The original path of a rename or copy.
    pub previous_path: Option<String>,
    /// The status.
    pub status: ReviewFileStatus,
    /// Staged changes.
    pub staged: bool,
    /// Unstaged changes.
    pub unstaged: bool,
}

fn review_status(xy: &str, record_type: &str) -> ReviewFileStatus {
    if record_type == "u" || xy.contains('U') {
        ReviewFileStatus::Conflicted
    } else if xy.contains('R') {
        ReviewFileStatus::Renamed
    } else if xy.contains('C') {
        ReviewFileStatus::Copied
    } else if xy.contains('A') {
        ReviewFileStatus::Added
    } else if xy.contains('D') {
        ReviewFileStatus::Deleted
    } else {
        ReviewFileStatus::Modified
    }
}

static NUMERIC_COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> = LazyLock::new(|| {
    let mut prefs = CollatorPreferences::default();
    prefs.numeric_ordering = Some(CollationNumericOrdering::True);
    CollatorBorrowed::try_new(prefs, CollatorOptions::default()).ok()
});

/// `a.localeCompare(b, undefined, { numeric: true })`.
pub fn locale_compare_numeric(a: &str, b: &str) -> Ordering {
    match NUMERIC_COLLATOR.as_ref() {
        Some(collator) => collator.compare(a, b),
        None => a.cmp(b),
    }
}

fn sort_files(mut files: Vec<ReviewFile>) -> Vec<ReviewFile> {
    files.sort_by(|a, b| locale_compare_numeric(&a.path, &b.path));
    files
}

fn value_after_fields(record: &str, field_count: usize) -> &str {
    let mut cursor = 0;
    for _ in 0..field_count {
        match record[cursor..].find(' ') {
            Some(offset) => cursor += offset + 1,
            None => return "",
        }
    }
    &record[cursor..]
}

/// Parse workspace-relative `git status --porcelain=v2 -z` entries for Review.
pub fn parse_git_review_status(raw: &str) -> Vec<ReviewFile> {
    let records: Vec<&str> = raw.split('\0').collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        index += 1;
        if record.is_empty() || record.starts_with("# ") || record.starts_with("! ") {
            continue;
        }
        if let Some(path) = record.strip_prefix("? ") {
            files.push(ReviewFile {
                path: path.to_owned(),
                previous_path: None,
                status: ReviewFileStatus::Untracked,
                staged: false,
                unstaged: true,
            });
            continue;
        }
        let record_type = record.get(..1).unwrap_or("");
        let field_count = match record_type {
            "1" => 8,
            "2" => 9,
            "u" => 10,
            _ => continue,
        };
        let xy = record.get(2..4).unwrap_or("");
        let path = value_after_fields(record, field_count);
        if path.is_empty() {
            continue;
        }
        let previous_path = if record_type == "2" {
            let previous = records.get(index).copied().filter(|p| !p.is_empty()).map(str::to_owned);
            index += 1;
            previous
        } else {
            None
        };
        let mut xy_chars = xy.chars();
        files.push(ReviewFile {
            path: path.to_owned(),
            previous_path,
            status: review_status(xy, record_type),
            staged: xy_chars.next().is_some_and(|c| c != '.'),
            unstaged: xy_chars.next().is_some_and(|c| c != '.'),
        });
    }
    sort_files(files)
}

/// One `git diff --numstat -z` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Numstat {
    /// The (new) path.
    pub path: String,
    /// Added lines (`None` for binary files).
    pub additions: Option<f64>,
    /// Deleted lines (`None` for binary files).
    pub deletions: Option<f64>,
    /// A binary file.
    pub binary: bool,
}

fn js_number(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() { 0.0 } else { trimmed.parse().unwrap_or(f64::NAN) }
}

/// Parse `git diff --numstat -z`, including its three-record rename form.
pub fn parse_git_numstat(raw: &str) -> Vec<Numstat> {
    let records: Vec<&str> = raw.split('\0').collect();
    let mut stats = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        if record.is_empty() {
            index += 1;
            continue;
        }
        let Some((added, rest)) = record.split_once('\t') else {
            index += 1;
            continue;
        };
        let Some((deleted, path)) = rest.split_once('\t') else {
            index += 1;
            continue;
        };
        let mut path = path.to_owned();
        if path.is_empty() {
            index += 1;
            let previous = records.get(index).copied().unwrap_or("");
            index += 1;
            path = records.get(index).copied().filter(|p| !p.is_empty()).unwrap_or(previous).to_owned();
        }
        index += 1;
        if path.is_empty() {
            continue;
        }
        let binary = added == "-" || deleted == "-";
        stats.push(Numstat {
            path,
            additions: (!binary).then(|| js_number(added)),
            deletions: (!binary).then(|| js_number(deleted)),
            binary,
        });
    }
    stats
}

/// Parse NUL-delimited `git diff --name-status -z --find-renames`.
pub fn parse_git_name_status(raw: &str) -> Vec<ReviewFile> {
    let records: Vec<&str> = raw.split('\0').collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let status_code = records[index];
        if status_code.is_empty() {
            index += 1;
            continue;
        }
        let kind = status_code.get(..1).unwrap_or("");
        let Some(first_path) = records.get(index + 1).copied().filter(|p| !p.is_empty()) else { break };
        index += 1;
        let (path, previous_path) = if kind == "R" || kind == "C" {
            let path = records.get(index + 1).copied().filter(|p| !p.is_empty()).unwrap_or(first_path);
            index += 1;
            (path, Some(first_path.to_owned()))
        } else {
            (first_path, None)
        };
        index += 1;
        files.push(ReviewFile {
            path: path.to_owned(),
            previous_path,
            status: review_status(kind, "1"),
            staged: false,
            unstaged: false,
        });
    }
    sort_files(files)
}

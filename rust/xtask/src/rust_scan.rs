//! Rust side of the ledger: `//! port-of:` headers and `/// ts:` titles (tests.md 3.6 step 3).

use std::path::Path;

use walkdir::WalkDir;

use crate::paths::Repo;

/// A `/// ts:` title and the test it labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustTest {
    /// The TS title as written.
    pub title: String,
    /// The labelled function's name (empty when no `fn` followed).
    pub function: String,
    /// 1-based line of the `/// ts:` comment.
    pub line: usize,
    /// Whether a test attribute (`#[test]`, `#[tokio::test]`, `#[...::test]`) sits between the
    /// title and the function.
    pub is_test: bool,
}

/// One scanned Rust file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RustFile {
    /// Repo-relative path.
    pub path: String,
    /// TS paths named by `//! port-of:` headers.
    pub port_of: Vec<String>,
    /// `/// ts:` titles in order.
    pub tests: Vec<RustTest>,
    /// Every `#[test]`-attributed function name (for `coveredBy`).
    pub test_functions: Vec<String>,
}

/// Directories the scan walks (master plan 7.3).
pub const SCAN_ROOTS: [&str; 4] = ["crates", "features", "apps", "xtask"];

fn is_test_attribute(line: &str) -> bool {
    let line = line.trim();
    line == "#[test]" || (line.starts_with("#[") && (line.contains("::test") || line.starts_with("#[test(")))
}

fn fn_name(line: &str) -> Option<String> {
    let rest = line.trim();
    let idx = rest.find("fn ")?;
    let prefix = &rest[..idx];
    if !prefix.split_whitespace().all(|w| matches!(w, "pub" | "pub(crate)" | "async" | "const" | "unsafe")) {
        return None;
    }
    let name: String = rest[idx + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    (!name.is_empty()).then_some(name)
}

/// Scan one file's text.
pub fn scan_source(path: &str, source: &str) -> RustFile {
    let lines: Vec<&str> = source.lines().collect();
    let mut file = RustFile { path: path.to_owned(), ..RustFile::default() };
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(ts) = trimmed.strip_prefix("//! port-of:") {
            file.port_of.push(ts.trim().to_owned());
            continue;
        }
        if is_test_attribute(trimmed) {
            let name = lines[i + 1..].iter().find_map(|l| fn_name(l));
            if let Some(name) = name {
                file.test_functions.push(name);
            }
        }
        if let Some(title) = trimmed.strip_prefix("/// ts:") {
            let mut is_test = false;
            let mut function = String::new();
            for next in &lines[i + 1..] {
                let next = next.trim();
                if next.starts_with("///") || next.is_empty() {
                    continue;
                }
                if next.starts_with("#[") {
                    is_test |= is_test_attribute(next);
                    continue;
                }
                function = fn_name(next).unwrap_or_default();
                break;
            }
            file.tests.push(RustTest { title: title.trim().to_owned(), function, line: i + 1, is_test });
        }
    }
    file
}

/// Scan every `*.rs` under the scan roots, skipping `target/` and xtask's fixture trees.
pub fn scan(repo: &Repo) -> Vec<RustFile> {
    let mut files = Vec::new();
    for root in SCAN_ROOTS {
        let dir = repo.rust().join(root);
        if !dir.is_dir() {
            continue;
        }
        let walker = WalkDir::new(&dir).sort_by_file_name().into_iter().filter_entry(|e| !skipped_dir(e.path()));
        for entry in walker.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "rs") && entry.file_type().is_file() {
                let Ok(source) = std::fs::read_to_string(path) else { continue };
                let rel = repo.relative(path);
                files.push(scan_source(&rel, &source));
            }
        }
    }
    files
}

fn skipped_dir(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name == "target" || name == "node_modules" {
        return true;
    }
    // rust/xtask/tests/fixtures holds the checker's own fixture trees.
    name == "fixtures"
        && path.parent().and_then(Path::file_name).is_some_and(|p| p == "tests")
        && path.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|p| p == "xtask")
}

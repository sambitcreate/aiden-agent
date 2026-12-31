//! Rune UI static rules for `cargo xtask aiden-rules`:
//! - `motion-check`: `.h(0.0)` collapse wrappers use `col()` not `el()`; `.growth(...)` +
//!   `.virtual_rows(...)` requires `.whole_rows()`; `.sticky_top(...)` requires opaque `.fill(...)`.
//! - `text-clip`: tight monospace line-height (`lh / size < 1.28`) with `.truncate_fade` or
//!   `live_text` clips descenders.
//! - `dialog-size`: `role("dialog")` / `role("alertdialog")` uses `DialogSize` presets
//!   (`Default`, `Large`, `Wide`, `Full`) instead of ad-hoc `.w`/`.max_w`/`.h`/`.max_h(>= 380)`.
//! - `no-persistent-backdrop-blur`: forbids new `.backdrop_blur(...)` calls (which disable macOS
//!   Metal `CAMetalLayer.framebufferOnly` and pin AGX blit slabs); transient overlays must be
//!   explicitly baselined or annotated with `// no-persistent-backdrop-blur: ok <reason>`.
//!
//! Baselines live under `rust/xtask/baselines/rune-rules-exceptions.txt` (never in
//! `scripts/aiden-rules-allowlist.json`), enforced down-only. Inline escape hatches accept both
//! `// <rule>: ok [reason]` and `// check-aiden-rules: allow <rule> <reason>`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use walkdir::WalkDir;

use super::{
    CheckResult, Problem, StagedChanges, git_blob, index_files_with_modes, index_has_regular_file, is_regular_mode,
};
use crate::paths::Repo;
use crate::rust_scan::{mask_cfg_test_items, mask_rust_source};

/// Repo-relative path to the down-only baseline for Rune UI rules.
pub const RUNE_BASELINE_PATH: &str = "rust/xtask/baselines/rune-rules-exceptions.txt";

/// Rule IDs enforced on Rune Rust UI files.
pub const RUNE_RULES: [&str; 4] = ["motion-check", "text-clip", "dialog-size", "no-persistent-backdrop-blur"];

/// One parsed entry from `rust/xtask/baselines/rune-rules-exceptions.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineEntry {
    /// Rule id (`motion-check`, `text-clip`, `dialog-size`).
    pub rule: String,
    /// Repo-relative POSIX path.
    pub file: String,
    /// Maximum allowed hits in `file` (down-only).
    pub max: usize,
    /// 1-based line in the baseline file.
    pub line: usize,
}

#[derive(Debug, Clone)]
struct RuneHit {
    line: usize,
    allow_lines: Vec<usize>,
    rule: &'static str,
    message: String,
}

/// Whether `file` (repo-relative POSIX path) is a Rune UI Rust source file subject to these rules.
#[must_use]
pub fn is_rune_ui_file(file: &str) -> bool {
    if !file.ends_with(".rs") || file.contains("/tests/") || file.contains("/target/") {
        return false;
    }
    file.starts_with("rust/crates/aiden-ui/src/")
        || file.starts_with("rust/crates/aiden-shell/src/")
        || (file.starts_with("rust/features/") && file.contains("/src/"))
        || file.starts_with("rust/apps/aiden-desktop/src/")
}

/// Parse `rust/xtask/baselines/rune-rules-exceptions.txt`.
pub fn parse_baseline(text: &str, baseline_path: &str) -> Result<Vec<BaselineEntry>, String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        let [rule, file, count_str] = parts.as_slice() else {
            return Err(format!("{baseline_path}:{line_no}: expected `<rule> <file> <max>`"));
        };
        if !RUNE_RULES.contains(rule) {
            return Err(format!("{baseline_path}:{line_no}: unknown Rune rule `{rule}`"));
        }
        let max: usize =
            count_str.parse().map_err(|_| format!("{baseline_path}:{line_no}: invalid count `{count_str}`"))?;
        if max == 0 {
            return Err(format!("{baseline_path}:{line_no}: max count must be >= 1"));
        }
        if !seen.insert(((*rule).to_owned(), (*file).to_owned())) {
            return Err(format!("{baseline_path}:{line_no}: duplicate baseline `{rule} {file}`"));
        }
        out.push(BaselineEntry { rule: (*rule).to_owned(), file: (*file).to_owned(), max, line: line_no });
    }
    Ok(out)
}

/// Evaluate all 3 Rune static rules over `(repo_rel_path, source)` pairs against `baseline`.
pub fn check_rune_rules(
    files: &[(String, String)],
    baseline: &[BaselineEntry],
    baseline_path: &str,
) -> Result<CheckResult, String> {
    let mut problems = Vec::new();
    let mut allowances = 0usize;
    let baseline_map: BTreeMap<(String, String), &BaselineEntry> =
        baseline.iter().map(|e| ((e.rule.clone(), e.file.clone()), e)).collect();

    let mut hits_by_key: BTreeMap<(String, String), Vec<Problem>> = BTreeMap::new();

    for (path, text) in files {
        if !is_rune_ui_file(path) {
            continue;
        }
        let raw_lines: Vec<&str> = text.lines().collect();
        let raw_hits = scan_file(path, text)?;
        for hit in raw_hits {
            let mut anchors = vec![hit.line];
            anchors.extend(hit.allow_lines.iter().copied());
            match check_inline_escape(&raw_lines, &anchors, hit.rule) {
                InlineEscape::Allowed => allowances += 1,
                InlineEscape::MissingReason => problems.push(Problem {
                    file: path.clone(),
                    line: hit.line,
                    rule: hit.rule,
                    message: "inline allowance needs a reason after the rule id".to_owned(),
                }),
                InlineEscape::None => {
                    hits_by_key.entry((hit.rule.to_owned(), path.clone())).or_default().push(Problem {
                        file: path.clone(),
                        line: hit.line,
                        rule: hit.rule,
                        message: hit.message,
                    });
                }
            }
        }
    }

    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (key, hits) in &hits_by_key {
        counts.insert(key.clone(), hits.len());
        match baseline_map.get(key) {
            None => problems.extend(hits.iter().cloned()),
            Some(entry) if hits.len() > entry.max => {
                problems.extend(hits.iter().map(|h| Problem {
                    message: format!("{} ({} in file, down-only baseline is {})", h.message, hits.len(), entry.max),
                    ..h.clone()
                }));
            }
            Some(_) => {}
        }
    }

    for (key, entry) in &baseline_map {
        let count = counts.get(key).copied().unwrap_or(0);
        if count == 0 {
            problems.push(Problem {
                file: baseline_path.to_owned(),
                line: entry.line,
                rule: "allowlist",
                message: format!("stale baseline entry — remove it ({} {} has 0 hits)", entry.rule, entry.file),
            });
        } else if count < entry.max {
            problems.push(Problem {
                file: baseline_path.to_owned(),
                line: entry.line,
                rule: "allowlist",
                message: format!("stale baseline entry — lower max to {count} ({} {})", entry.rule, entry.file),
            });
        }
    }

    problems.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)).then(a.rule.cmp(b.rule)));
    Ok(CheckResult { problems, notices: Vec::new(), allowances, allowlist_count: baseline.len() })
}

/// Check the whole working tree's Rune UI Rust files.
pub fn check_repo(repo: &Repo) -> Result<CheckResult, String> {
    let baseline_file = repo.root.join(RUNE_BASELINE_PATH);
    let baseline = if baseline_file.exists() {
        let text = std::fs::read_to_string(&baseline_file).map_err(|e| format!("{}: {e}", baseline_file.display()))?;
        parse_baseline(&text, RUNE_BASELINE_PATH)?
    } else {
        Vec::new()
    };

    let mut files = Vec::new();
    for rel_root in
        ["rust/crates/aiden-ui/src", "rust/crates/aiden-shell/src", "rust/features", "rust/apps/aiden-desktop/src"]
    {
        let dir = repo.root.join(rel_root);
        if !dir.is_dir() {
            continue;
        }
        let walker = WalkDir::new(&dir).sort_by_file_name().into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            name != "target" && name != "tests" && name != "node_modules"
        });
        for entry in walker.flatten() {
            let path = entry.path();
            if entry.file_type().is_file() && path.extension().is_some_and(|x| x == "rs") {
                let rel = repo.relative(path);
                if is_rune_ui_file(&rel) {
                    let text = std::fs::read_to_string(path).map_err(|e| format!("{rel}: {e}"))?;
                    files.push((rel, text));
                }
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    check_rune_rules(&files, &baseline, RUNE_BASELINE_PATH)
}

/// Check staged Rune UI Rust files (or full index if the Rune baseline file itself changed).
pub fn check_staged(repo: &Repo, changes: &StagedChanges) -> Result<CheckResult, String> {
    let full_scan = changes.has_present(RUNE_BASELINE_PATH) || changes.deleted.contains(RUNE_BASELINE_PATH);
    let baseline = if index_has_regular_file(repo, RUNE_BASELINE_PATH)? {
        parse_baseline(&git_blob(repo, RUNE_BASELINE_PATH)?, RUNE_BASELINE_PATH)?
    } else {
        Vec::new()
    };

    if full_scan {
        let mut files = Vec::new();
        for (path, mode) in index_files_with_modes(repo, Some("rust"))? {
            if is_rune_ui_file(&path) && is_regular_mode(&mode) {
                files.push((path.clone(), git_blob(repo, &path)?));
            }
        }
        return check_rune_rules(&files, &baseline, RUNE_BASELINE_PATH);
    }

    let mut files = Vec::new();
    let mut touched = BTreeSet::new();
    for (path, mode) in &changes.present {
        if is_rune_ui_file(path) && is_regular_mode(mode) {
            files.push((path.clone(), git_blob(repo, path)?));
            touched.insert(path.clone());
        }
    }
    for path in &changes.deleted {
        if is_rune_ui_file(path) {
            touched.insert(path.clone());
        }
    }
    let scoped: Vec<BaselineEntry> = baseline.into_iter().filter(|e| touched.contains(&e.file)).collect();
    if files.is_empty() && scoped.is_empty() {
        return Ok(CheckResult::default());
    }
    check_rune_rules(&files, &scoped, RUNE_BASELINE_PATH)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineEscape {
    None,
    Allowed,
    MissingReason,
}

fn check_inline_escape(lines: &[&str], anchors: &[usize], rule: &str) -> InlineEscape {
    for &anchor in anchors {
        for candidate in
            [anchor.checked_sub(1).and_then(|i| lines.get(i)), anchor.checked_sub(2).and_then(|i| lines.get(i))]
        {
            let Some(&line) = candidate else { continue };
            let Some(comment) = find_line_comment(line) else { continue };
            let trimmed = comment.trim();
            // Style 1: `// <rule>: ok [optional reason]`
            if let Some(rest) = trimmed.strip_prefix(rule) {
                let rest = rest.trim_start();
                if let Some(after_colon) = rest.strip_prefix(':') {
                    let after_colon = after_colon.trim_start();
                    if after_colon == "ok"
                        || after_colon.starts_with("ok ")
                        || after_colon.starts_with("ok\t")
                        || after_colon.starts_with("ok(")
                        || after_colon.starts_with("ok-")
                        || after_colon.starts_with("ok:")
                    {
                        return InlineEscape::Allowed;
                    }
                }
            }
            // Style 2: `// check-aiden-rules: allow <rule> <reason>`
            if let Some(idx) = trimmed.find("check-aiden-rules:") {
                let after = trimmed[idx + "check-aiden-rules:".len()..].trim_start();
                if let Some(after_allow) = after.strip_prefix("allow")
                    && after_allow.starts_with(char::is_whitespace)
                {
                    let rest = after_allow.trim_start();
                    if let Some(after_rule) = rest.strip_prefix(rule)
                        && (after_rule.is_empty() || after_rule.starts_with(char::is_whitespace))
                    {
                        return if after_rule.trim().is_empty() {
                            InlineEscape::MissingReason
                        } else {
                            InlineEscape::Allowed
                        };
                    }
                }
            }
        }
    }
    InlineEscape::None
}

/// Return the trailing `//` comment on `line`, skipping `//` sequences inside string literals
/// (such as `"https://example.com"`).
fn find_line_comment(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut in_string = false;
    while i < len {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            return Some(&line[i + 2..]);
        }
        i += 1;
    }
    None
}

fn line_at(text: &str, byte_offset: usize) -> usize {
    1 + text.as_bytes()[..byte_offset.min(text.len())].iter().filter(|&&b| b == b'\n').count()
}

/// Extract the enclosing Rust statement/builder expression around `pos`, preserving balanced
/// `()`, `[]`, and `{}` groups (such as closures passed to `.virtual_rows(...)`).
fn statement_bounds(code: &str, pos: usize) -> (usize, usize) {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let pos = pos.min(len);

    // Scan backwards to the start of the enclosing expression/statement.
    let mut start = 0usize;
    let mut p = 0i32;
    let mut b = 0i32;
    let mut c = 0i32;
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => p += 1,
            b'(' => {
                if p == 0 {
                    start = i + 1;
                    break;
                }
                p -= 1;
            }
            b']' => b += 1,
            b'[' => {
                if b == 0 {
                    start = i + 1;
                    break;
                }
                b -= 1;
            }
            b'}' => {
                if p == 0 && b == 0 && c == 0 {
                    let next_non_ws = bytes[i + 1..].iter().find(|ch| !ch.is_ascii_whitespace()).copied();
                    if next_non_ws != Some(b'.') {
                        start = i + 1;
                        break;
                    }
                }
                c += 1;
            }
            b'{' => {
                if c == 0 {
                    start = i + 1;
                    break;
                }
                c -= 1;
            }
            b';' | b',' if p == 0 && b == 0 && c == 0 => {
                start = i + 1;
                break;
            }
            _ => {}
        }
    }

    // Scan forwards to the end of the enclosing expression/statement.
    let mut end = len;
    p = 0;
    b = 0;
    c = 0;
    let mut j = pos;
    while j < len {
        match bytes[j] {
            b'(' => p += 1,
            b')' => {
                if p == 0 {
                    end = j;
                    break;
                }
                p -= 1;
            }
            b'[' => b += 1,
            b']' => {
                if b == 0 {
                    end = j;
                    break;
                }
                b -= 1;
            }
            b'{' => c += 1,
            b'}' => {
                if c == 0 {
                    end = j;
                    break;
                }
                c -= 1;
            }
            b';' | b',' if p == 0 && b == 0 && c == 0 => {
                end = j;
                break;
            }
            _ => {}
        }
        j += 1;
    }

    (start, end)
}

fn scan_file(path: &str, text: &str) -> Result<Vec<RuneHit>, String> {
    let may_motion = text.contains(".h(") || text.contains("virtual_rows") || text.contains("sticky_top");
    let may_text_clip = text.contains("truncate_fade") || text.contains("live_text");
    let may_dialog = text.contains("dialog");
    let may_blur = text.contains("backdrop_blur");
    if !may_motion && !may_text_clip && !may_dialog && !may_blur {
        return Ok(Vec::new());
    }
    let non_test = mask_cfg_test_items(text);
    let mut hits = Vec::new();
    if may_motion || may_text_clip || may_blur {
        let code = mask_rust_source(&non_test, true);
        if may_motion {
            check_motion(&code, &mut hits)?;
        }
        if may_text_clip {
            check_text_clip(&code, &mut hits)?;
        }
        if may_blur {
            check_backdrop_blur(&code, &mut hits)?;
        }
    }
    if may_dialog {
        let code_with_strings = mask_rust_source(&non_test, false);
        check_dialog_size(path, &code_with_strings, &mut hits)?;
    }
    Ok(hits)
}

// ---------------------------------------------------------------------------------------------
// Rule 1: motion-check

static H_ZERO_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| Regex::new(r"\.h\(\s*0(?:\.0+)?\s*\)"));
static W_ZERO_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| Regex::new(r"\.w\(\s*0(?:\.0+)?\s*\)"));
static EL_CTOR_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?:^|[^A-Za-z0-9_])(?:rune::)?el\s*\(\s*\)"));
static VIRTUAL_ROWS_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| Regex::new(r"\.virtual_rows\s*\("));
static STICKY_TOP_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| Regex::new(r"\.sticky_top\s*\("));
static TRANSPARENT_FILL_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"\.fill\s*\([^)]*(?:TRANSPARENT|\.alpha\s*\(\s*0(?:\.0+)?\s*\)|rgba\s*\([^,]+,[^,]+,[^,]+,\s*0(?:\.0+)?\s*\))",
    )
});
static REASSIGN_LHS_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"^\s*([A-Za-z_][A-Za-z0-9_]*)\s*="));

fn check_motion(code: &str, hits: &mut Vec<RuneHit>) -> Result<(), String> {
    let h_zero = H_ZERO_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;
    let w_zero = W_ZERO_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;
    let el_ctor = EL_CTOR_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;
    let virtual_rows = VIRTUAL_ROWS_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;
    let sticky_top = STICKY_TOP_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;
    let transparent_fill = TRANSPARENT_FILL_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;
    let reassign_lhs = REASSIGN_LHS_RE.as_ref().map_err(|e| format!("motion-check regex: {e}"))?;

    // 1. `.h(0.0)` collapse wrappers must use `col()`, not `el()`.
    for m in h_zero.find_iter(code) {
        let (start, end) = statement_bounds(code, m.start());
        let stmt = &code[start..end];
        // Static 0x0 a11y/hidden markers (`.w(0.0).h(0.0)`) are not height-collapse wrappers.
        if w_zero.is_match(stmt) {
            continue;
        }
        let mut uses_el = el_ctor.is_match(stmt);
        let mut var_has_w_zero = false;
        if !uses_el
            && !stmt.trim_start().starts_with("let ")
            && let Some(caps) = reassign_lhs.captures(stmt)
            && let Some(var) = caps.get(1)
        {
            let prior = prior_var_context(code, start, var.as_str());
            uses_el = el_ctor.is_match(prior);
            var_has_w_zero = w_zero.is_match(prior);
        }
        if uses_el && !var_has_w_zero {
            hits.push(RuneHit {
                line: line_at(code, m.start()),
                allow_lines: vec![line_at(code, start)],
                rule: "motion-check",
                message: ".h(0.0) collapse wrapper uses el() instead of col(); use col() so child height collapses without stretch".to_owned(),
            });
        }
    }

    // 2. `.growth(...)` + `.virtual_rows(...)` requires `.whole_rows()` on the same outer chain
    // (a nested `.whole_rows()` inside a row-builder closure does not satisfy the outer list).
    for m in virtual_rows.find_iter(code) {
        let (start, end) = statement_bounds(code, m.start());
        let stmt = &code[start..end];
        if has_top_level_call(stmt, ".growth(") && !has_top_level_call(stmt, ".whole_rows(") {
            hits.push(RuneHit {
                line: line_at(code, m.start()),
                allow_lines: vec![line_at(code, start)],
                rule: "motion-check",
                message: ".growth(...) combined with .virtual_rows(...) must call .whole_rows() to prevent mid-frame row overlap".to_owned(),
            });
        }
    }

    // 3. `.sticky_top(...)` requires an opaque `.fill(...)`.
    for m in sticky_top.find_iter(code) {
        let (start, end) = statement_bounds(code, m.start());
        let stmt = &code[start..end];
        let mut has_fill = stmt.contains(".fill(");
        let mut is_transparent = transparent_fill.is_match(stmt);
        if !has_fill
            && !stmt.trim_start().starts_with("let ")
            && let Some(caps) = reassign_lhs.captures(stmt)
            && let Some(var) = caps.get(1)
        {
            let prior = prior_var_context(code, start, var.as_str());
            if prior.contains(".fill(") {
                has_fill = true;
                is_transparent = transparent_fill.is_match(prior);
            }
        }
        if !has_fill || is_transparent {
            hits.push(RuneHit {
                line: line_at(code, m.start()),
                allow_lines: vec![line_at(code, start)],
                rule: "motion-check",
                message: ".sticky_top(...) requires an opaque .fill(...) so scrolled content does not bleed through"
                    .to_owned(),
            });
        }
    }

    Ok(())
}

/// Whether `needle` occurs at nesting depth 0 inside `stmt` (outside nested `(...)`, `[...]`,
/// `{...}` groups such as closures passed to `.virtual_rows(...)`).
fn has_top_level_call(stmt: &str, needle: &str) -> bool {
    let bytes = stmt.as_bytes();
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() || bytes.len() < needle_bytes.len() {
        return false;
    }
    let (mut p, mut b, mut c) = (0usize, 0usize, 0usize);
    for i in 0..bytes.len() {
        if p == 0 && b == 0 && c == 0 && bytes[i..].starts_with(needle_bytes) {
            return true;
        }
        match bytes[i] {
            b'(' => p += 1,
            b')' => p = p.saturating_sub(1),
            b'[' => b += 1,
            b']' => b = b.saturating_sub(1),
            b'{' => c += 1,
            b'}' => c = c.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// Return a narrow lookback slice (up to ~1,500 bytes inside the same function) containing the
/// declaration of `var` so multi-statement builder chains (`let mut x = ...; x = x.sticky_top(...)`)
/// are resolved accurately without prefix-matching longer names like `extra` for `e`.
fn prior_var_context<'a>(code: &'a str, stmt_start: usize, var: &str) -> &'a str {
    let window_start = stmt_start.saturating_sub(1500);
    // Align to UTF-8 char boundary.
    let mut start = window_start;
    while start < stmt_start && !code.is_char_boundary(start) {
        start += 1;
    }
    let slice = &code[start..stmt_start];
    let pat_mut = format!("let mut {var}");
    let pat_imm = format!("let {var}");
    match rfind_word_prefix(slice, &pat_mut).max(rfind_word_prefix(slice, &pat_imm)) {
        Some(pos) => &slice[pos..],
        None => "",
    }
}

fn rfind_word_prefix(slice: &str, pat: &str) -> Option<usize> {
    let bytes = slice.as_bytes();
    let mut end = slice.len();
    while let Some(pos) = slice[..end].rfind(pat) {
        let before_ok = pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
        let after = pos + pat.len();
        let after_ok = after >= bytes.len() || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
        if before_ok && after_ok {
            return Some(pos);
        }
        end = pos;
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Rule 2: text-clip

static TEXT_CLIP_TARGET_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?:\.truncate_fade\s*\(|(?:^|[^A-Za-z0-9_])(?:\.|rune::)?live_text\s*\()"));
static LH_MUL_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\.lh\s*\([^)]*\*\s*([0-9]+(?:\.[0-9]+)?)\s*\)"));
static LH_SIZE_ONLY_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\.lh\s*\(\s*[A-Za-z_][A-Za-z0-9_.]*\.size\s*\)"));
static LH_LITERAL_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\.lh\s*\(\s*([0-9]+(?:\.[0-9]+)?)\s*\)"));
static TEXT_STYLE_SIZE_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(r"(?:TextStyle::new\s*\(\s*([0-9]+(?:\.[0-9]+)?)|TextStyle\s*\{\s*size\s*:\s*([0-9]+(?:\.[0-9]+)?))")
});
static FONT_VAR_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\.font\s*\(\s*([A-Za-z_][A-Za-z0-9_]*)\s*\)"));

fn is_mono_expr(expr: &str) -> bool {
    expr.contains(".mono(") || expr.contains(".code") || expr.contains("font_mono") || expr.contains("CODE_FONT")
}

fn has_tight_line_height(expr: &str, lh_mul: &Regex, lh_size_only: &Regex, lh_lit: &Regex, style_size: &Regex) -> bool {
    if lh_size_only.is_match(expr) {
        return true;
    }
    for caps in lh_mul.captures_iter(expr) {
        if let Some(m) = caps.get(1)
            && let Ok(factor) = m.as_str().parse::<f64>()
            && factor < 1.28
        {
            return true;
        }
    }
    if let Some(size_caps) = style_size.captures(expr)
        && let Some(size_str) = size_caps.get(1).or_else(|| size_caps.get(2)).map(|m| m.as_str())
        && let Ok(size) = size_str.parse::<f64>()
        && size > 0.0
    {
        for lh_caps in lh_lit.captures_iter(expr) {
            if let Some(lh_str) = lh_caps.get(1).map(|m| m.as_str())
                && let Ok(lh) = lh_str.parse::<f64>()
                && (lh / size) < 1.28
            {
                return true;
            }
        }
    }
    false
}

fn check_text_clip(code: &str, hits: &mut Vec<RuneHit>) -> Result<(), String> {
    let target = TEXT_CLIP_TARGET_RE.as_ref().map_err(|e| format!("text-clip regex: {e}"))?;
    let lh_mul = LH_MUL_RE.as_ref().map_err(|e| format!("text-clip regex: {e}"))?;
    let lh_size_only = LH_SIZE_ONLY_RE.as_ref().map_err(|e| format!("text-clip regex: {e}"))?;
    let lh_lit = LH_LITERAL_RE.as_ref().map_err(|e| format!("text-clip regex: {e}"))?;
    let style_size = TEXT_STYLE_SIZE_RE.as_ref().map_err(|e| format!("text-clip regex: {e}"))?;
    let font_var = FONT_VAR_RE.as_ref().map_err(|e| format!("text-clip regex: {e}"))?;

    for m in target.find_iter(code) {
        // Skip function declarations like `fn live_text(...)`.
        let before = &code[..m.start()];
        if before.trim_end().ends_with("fn") {
            continue;
        }
        let (start, end) = statement_bounds(code, m.start());
        let stmt = &code[start..end];
        let mut tight_mono =
            is_mono_expr(stmt) && has_tight_line_height(stmt, lh_mul, lh_size_only, lh_lit, style_size);
        if !tight_mono {
            for caps in font_var.captures_iter(stmt) {
                if let Some(var) = caps.get(1) {
                    let prior = prior_var_context(code, start, var.as_str());
                    if let Some(semi) = prior.find(';') {
                        let decl = &prior[..semi];
                        if is_mono_expr(decl) && has_tight_line_height(decl, lh_mul, lh_size_only, lh_lit, style_size) {
                            tight_mono = true;
                            break;
                        }
                    }
                }
            }
        }
        if tight_mono {
            hits.push(RuneHit {
                line: line_at(code, m.start()),
                allow_lines: vec![line_at(code, start)],
                rule: "text-clip",
                message: "tight monospace line-height (lh/size < 1.28) with truncate_fade/live_text clips descenders; use lh >= size * 1.28".to_owned(),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Rule 3: dialog-size

static DIALOG_ROLE_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\.role\s*\(\s*"(?:alert)?dialog"\s*\)"#));
static DIALOG_AD_HOC_SIZE_RE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\.(w|max_w|h|max_h)\s*\(\s*([0-9]+(?:\.[0-9]+)?)\s*\)"));

fn check_dialog_size(path: &str, code_with_strings: &str, hits: &mut Vec<RuneHit>) -> Result<(), String> {
    // `overlay.rs` defines `DialogSize` and the shared `dialog` / `alert_dialog` primitives.
    if path == "rust/crates/aiden-ui/src/components/overlay.rs" {
        return Ok(());
    }
    let role_re = DIALOG_ROLE_RE.as_ref().map_err(|e| format!("dialog-size regex: {e}"))?;
    let size_re = DIALOG_AD_HOC_SIZE_RE.as_ref().map_err(|e| format!("dialog-size regex: {e}"))?;

    let mut reported_lines = BTreeSet::new();
    for m in role_re.find_iter(code_with_strings) {
        let role_line = line_at(code_with_strings, m.start());
        let (start, end) = statement_bounds(code_with_strings, m.start());
        let stmt = &code_with_strings[start..end];
        let uses_dialog_size = stmt.contains("DialogSize");
        for caps in size_re.captures_iter(stmt) {
            if let (Some(full), Some(method), Some(val_m)) = (caps.get(0), caps.get(1), caps.get(2))
                && let Ok(val) = val_m.as_str().parse::<f64>()
                && val >= 380.0
            {
                // `DialogSize` presets govern width (`w`/`max_w`); ad-hoc heights (`h`/`max_h`)
                // are still checked unless explicitly opted out.
                if uses_dialog_size && matches!(method.as_str(), "w" | "max_w") {
                    continue;
                }
                let size_line = line_at(code_with_strings, start + full.start());
                if reported_lines.insert(size_line) {
                    hits.push(RuneHit {
                        line: size_line,
                        allow_lines: vec![role_line],
                        rule: "dialog-size",
                        message: format!(
                            "dialog uses ad-hoc .{}({}); use aiden_ui::components::overlay::DialogSize presets (Default, Large, Wide, Full) or add // dialog-size: ok",
                            method.as_str(),
                            val_m.as_str()
                        ),
                    });
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Rule 4: no-persistent-backdrop-blur

static BACKDROP_BLUR_RE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| Regex::new(r"\.backdrop_blur\s*\("));

fn check_backdrop_blur(code: &str, hits: &mut Vec<RuneHit>) -> Result<(), String> {
    let re = BACKDROP_BLUR_RE.as_ref().map_err(|e| format!("no-persistent-backdrop-blur regex: {e}"))?;
    for m in re.find_iter(code) {
        hits.push(RuneHit {
            line: line_at(code, m.start()),
            allow_lines: Vec::new(),
            rule: "no-persistent-backdrop-blur",
            message: "uses .backdrop_blur(...), which disables macOS Metal framebufferOnly/AFBC; use opaque_over(...) semantic fill or annotate transient overlays with // no-persistent-backdrop-blur: ok <reason>".to_owned(),
        });
    }
    Ok(())
}

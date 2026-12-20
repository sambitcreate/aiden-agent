//! Rust side of the ledger: `//! port-of:` headers and `/// ts:` titles (tests.md 3.6 step 3).

use std::collections::BTreeMap;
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

/// Mask Rust comments (`//`, nested `/* ... */`) with spaces while preserving every `\n` so
/// 1-based line numbers remain unchanged. When `mask_strings` is true, the interior of string,
/// byte-string, raw-string and char literals is also replaced with spaces (preserving quotes and
/// newlines).
#[must_use]
pub fn mask_rust_source(source: &str, mask_strings: bool) -> String {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        // Line comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        // Nested block comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out.push(b' ');
            out.push(b' ');
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else if bytes[i] == b'\n' {
                    out.push(b'\n');
                    i += 1;
                } else {
                    out.push(b' ');
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literal: r"...", r#"..."#, br"...", cr"...", etc.
        if let Some((prefix_len, hashes)) = raw_string_start(bytes, i) {
            for &ch in &bytes[i..i + prefix_len] {
                out.push(ch);
            }
            i += prefix_len;
            while i < len {
                if bytes[i] == b'"' && i + hashes < len && bytes[i + 1..i + 1 + hashes].iter().all(|&c| c == b'#') {
                    out.push(b'"');
                    out.extend(std::iter::repeat_n(b'#', hashes));
                    i += 1 + hashes;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                } else if mask_strings {
                    out.push(b' ');
                } else {
                    out.push(bytes[i]);
                }
                i += 1;
            }
            continue;
        }
        // Regular string literal ("...", b"...", c"...").
        if b == b'"' {
            out.push(b'"');
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    if mask_strings {
                        out.push(b' ');
                        out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                    } else {
                        out.push(bytes[i]);
                        out.push(bytes[i + 1]);
                    }
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    out.push(b'"');
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                } else if mask_strings {
                    out.push(b' ');
                } else {
                    out.push(bytes[i]);
                }
                i += 1;
            }
            continue;
        }
        // Char literal ('x', '\'', '\u{...}') — skip lifetimes ('a, 'static).
        if b == b'\''
            && let Some(end) = char_literal_end(bytes, i)
        {
            out.push(b'\'');
            for &ch in &bytes[i + 1..end - 1] {
                out.push(if mask_strings && ch != b'\n' { b' ' } else { ch });
            }
            out.push(b'\'');
            i = end;
            continue;
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn raw_string_start(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    // Ensure `r` / `br` / `cr` is not the tail of an identifier.
    if i > 0 {
        let prev = bytes[i - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' {
            return None;
        }
    }
    let mut cur = i;
    if cur < bytes.len() && (bytes[cur] == b'b' || bytes[cur] == b'c') {
        cur += 1;
    }
    if cur >= bytes.len() || bytes[cur] != b'r' {
        return None;
    }
    cur += 1;
    let hash_start = cur;
    while cur < bytes.len() && bytes[cur] == b'#' {
        cur += 1;
    }
    if cur < bytes.len() && bytes[cur] == b'"' {
        let hashes = cur - hash_start;
        Some((cur - i + 1, hashes))
    } else {
        None
    }
}

fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 2 >= len || bytes[start] != b'\'' {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut cur = start + 2;
        if cur >= len {
            return None;
        }
        cur += 1;
        while cur < len && cur - start <= 12 {
            if bytes[cur] == b'\'' {
                return Some(cur + 1);
            }
            if bytes[cur] == b'\n' {
                return None;
            }
            cur += 1;
        }
        return None;
    }
    // Single UTF-8 scalar followed immediately by `'`.
    let first = bytes[start + 1];
    if first == b'\'' || first == b'\n' {
        return None;
    }
    let width = if first < 0x80 {
        1
    } else if first & 0xE0 == 0xC0 {
        2
    } else if first & 0xF0 == 0xE0 {
        3
    } else if first & 0xF8 == 0xF0 {
        4
    } else {
        return None;
    };
    let close = start + 1 + width;
    if close < len && bytes[close] == b'\'' { Some(close + 1) } else { None }
}

/// Mask `#[cfg(test)]` items (module, function, import, struct, etc.) with spaces while preserving
/// newlines so line numbers stay exact. Expects comments/strings already masked or raw Rust text.
#[must_use]
pub fn mask_cfg_test_items(source: &str) -> String {
    let masked = mask_rust_source(source, true);
    let bytes = masked.as_bytes();
    let raw = source.as_bytes();
    let len = bytes.len();
    let mut skip = vec![false; len];

    let mut i = 0usize;
    while i < len {
        if let Some(after_attr) = match_cfg_test_attr(bytes, i) {
            // Advance past any additional attributes (`#[allow(...)]`, etc.) on the same item.
            let mut cursor = after_attr;
            loop {
                while cursor < len && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if cursor + 1 < len && bytes[cursor] == b'#' && bytes[cursor + 1] == b'[' {
                    if let Some(end) = skip_balanced(bytes, cursor + 1, b'[', b']') {
                        cursor = end;
                        continue;
                    }
                    break;
                }
                break;
            }
            // Find the end of the item: either a `{ ... }` body or a `;`-terminated item.
            let mut end = cursor;
            while end < len {
                if bytes[end] == b';' {
                    end += 1;
                    break;
                }
                if bytes[end] == b'{' {
                    end = skip_balanced(bytes, end, b'{', b'}').unwrap_or(len);
                    break;
                }
                end += 1;
            }
            for flag in &mut skip[i..end.min(len)] {
                *flag = true;
            }
            i = end.max(i + 1);
            continue;
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(len);
    for (idx, &b) in raw.iter().enumerate() {
        if skip[idx] && b != b'\n' {
            out.push(b' ');
        } else {
            out.push(b);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn match_cfg_test_attr(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'#') || bytes.get(start + 1) != Some(&b'[') {
        return None;
    }
    let end = skip_balanced(bytes, start + 1, b'[', b']')?;
    let inner = std::str::from_utf8(&bytes[start + 2..end - 1]).ok()?;
    let compact: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
    if compact == "cfg(test)" { Some(end) } else { None }
}

fn skip_balanced(bytes: &[u8], open: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    if bytes.get(open) != Some(&open_ch) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i] == open_ch {
            depth += 1;
        } else if bytes[i] == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

/// Extract named braced `struct Name { field: Type, ... }` definitions from Rust source,
/// returning each struct's field type expressions (after masking `#[cfg(test)]` items, comments,
/// and string literals). Keeps the first non-test definition of a given name so later helper or
/// cfg-gated structs cannot shadow it.
#[must_use]
pub fn parse_named_structs(source: &str) -> BTreeMap<String, Vec<String>> {
    let non_test = mask_cfg_test_items(source);
    let masked = mask_rust_source(&non_test, true);
    let bytes = masked.as_bytes();
    let len = bytes.len();
    let mut out = BTreeMap::new();
    let mut i = 0usize;

    while i < len {
        if masked[i..].starts_with("struct")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && i + 6 < len
            && bytes[i + 6].is_ascii_whitespace()
        {
            let mut c = i + 6;
            while c < len && bytes[c].is_ascii_whitespace() {
                c += 1;
            }
            let name_start = c;
            while c < len && is_ident_byte(bytes[c]) {
                c += 1;
            }
            let name = &masked[name_start..c];
            if !name.is_empty() {
                let mut angle = 0usize;
                while c < len {
                    match bytes[c] {
                        b'<' => angle += 1,
                        b'>' if angle > 0 => angle -= 1,
                        b';' | b'(' if angle == 0 => break,
                        b'{' if angle == 0 => {
                            if let Some(close) = skip_balanced(bytes, c, b'{', b'}') {
                                let body = &masked[c + 1..close - 1];
                                out.entry(name.to_owned()).or_insert_with(|| parse_struct_body_field_types(body));
                                c = close - 1;
                            }
                            break;
                        }
                        _ => {}
                    }
                    c += 1;
                }
            }
            i = c.max(i + 1);
            continue;
        }
        i += 1;
    }
    out
}

fn parse_struct_body_field_types(body: &str) -> Vec<String> {
    let mut types = Vec::new();
    let bytes = body.as_bytes();
    let (mut depth_angle, mut depth_paren, mut depth_bracket, mut depth_brace) = (0usize, 0usize, 0usize, 0usize);
    let mut start = 0usize;

    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'<' => depth_angle += 1,
            b'>' => depth_angle = depth_angle.saturating_sub(1),
            b'(' => depth_paren += 1,
            b')' => depth_paren = depth_paren.saturating_sub(1),
            b'[' => depth_bracket += 1,
            b']' => depth_bracket = depth_bracket.saturating_sub(1),
            b'{' => depth_brace += 1,
            b'}' => depth_brace = depth_brace.saturating_sub(1),
            b',' if depth_angle == 0 && depth_paren == 0 && depth_bracket == 0 && depth_brace == 0 => {
                if let Some(ty) = extract_field_type(&body[start..idx]) {
                    types.push(ty);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < body.len()
        && let Some(ty) = extract_field_type(&body[start..])
    {
        types.push(ty);
    }
    types
}

fn extract_field_type(chunk: &str) -> Option<String> {
    let bytes = chunk.as_bytes();
    let mut i = 0usize;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) == Some(&b'#')
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(end) = skip_balanced(bytes, i + 1, b'[', b']')
        {
            i = end;
            continue;
        }
        break;
    }
    let rest = chunk[i..].trim();
    if rest.is_empty() {
        return None;
    }
    let rbytes = rest.as_bytes();
    let mut depth_paren = 0usize;
    let mut j = 0usize;
    while j < rbytes.len() {
        match rbytes[j] {
            b'(' => depth_paren += 1,
            b')' => depth_paren = depth_paren.saturating_sub(1),
            b':' if depth_paren == 0 => {
                if rbytes.get(j + 1) == Some(&b':') {
                    j += 2;
                    continue;
                }
                let ty = rest[j + 1..].trim();
                return (!ty.is_empty()).then(|| ty.to_owned());
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

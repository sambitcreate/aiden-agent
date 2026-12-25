//! The subagent `grep` tool: linear-time matching over the pinned folder. A search that stops
//! early keeps its hits and names what it did not finish.

use aiden_approvals::text::js_trim;

use super::*;
use crate::coding::literals::LiteralPrefilter;
use crate::coding::unsearched::{
    MAX_GREP_BYTES, MAX_GREP_FILE_BYTES, MAX_GREP_MATCHES, PendingItem, describe_unsearched, is_binary_sample,
    searched_lines,
};

struct GrepSearch<'a> {
    ws: &'a PinnedSubagentRoot,
    root: PathBuf,
    re: Regex,
    prefilter: LiteralPrefilter,
    signal: Option<&'a AbortSignal>,
    deadline: SearchDeadline,
    /// A stack: the end is searched next, and whatever is left was never searched.
    pending: Vec<PendingItem>,
    out: Vec<String>,
    warnings: Vec<String>,
    visited: usize,
    bytes_read: usize,
    stopped: bool,
    match_limited: bool,
    skipped_inputs: bool,
}

pub(super) fn exec_subagent_grep(
    ws: &PinnedSubagentRoot,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, SubagentOpError> {
    let pattern = require_string_arg(&call.arguments, "pattern")?;
    let p = optional_string_arg(&call.arguments, "path").unwrap_or(".");
    check_aborted(signal, "File search cancelled.")?;
    if pattern.chars().count() > MAX_SEARCH_PATTERN_CHARS {
        return Err(SubagentOpError::Safe(format!(
            "Search pattern must be at most {MAX_SEARCH_PATTERN_CHARS} characters."
        )));
    }
    let pattern = &escape_plain_braces(pattern);
    let re = Regex::new(pattern).map_err(|e| SubagentOpError::Safe(format!("Invalid RE2 regular expression: {e}")))?;
    let (root, start) = resolve_existing_in_root(ws, p, signal)?;
    let is_file = fs::metadata(&start).map_err(|_| SubagentOpError::Io)?.is_file();
    let kind = if is_file { ProtectedPathFinalKind::File } else { ProtectedPathFinalKind::Directory };
    reject_protected_credential(&root, &start, p, kind)?;
    let mut search = GrepSearch {
        ws,
        root,
        re,
        prefilter: LiteralPrefilter::new(pattern),
        signal,
        deadline: SearchDeadline::start(),
        pending: vec![PendingItem { full: start.clone(), is_file }],
        out: Vec::new(),
        warnings: Vec::new(),
        visited: 0,
        bytes_read: 0,
        stopped: false,
        match_limited: false,
        skipped_inputs: false,
    };
    search.run()?;
    if search.stopped && !search.match_limited {
        search.warnings.push(describe_unsearched(&search.root, &start, &search.pending));
    }
    if search.skipped_inputs {
        search.warnings.push(
            "… [search incomplete: hidden, linked, oversized, unreadable, or non-regular paths skipped]".to_owned(),
        );
    }
    Ok(ToolResult::text(format_bounded_search_result(&search.out, no_matches(search.stopped), &search.warnings)))
}

/// `pattern` with every `{` that starts no repeat escaped. RE2, which the tool promises, reads it as
/// text (`impl Foo {`); the `regex` crate refuses it.
fn escape_plain_braces(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 1);
    let mut rest = pattern;
    let mut in_class = false;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\\' => {
                out.push(c);
                let Some(escaped) = rest.chars().next() else { break };
                out.push(escaped);
                rest = &rest[escaped.len_utf8()..];
                // `\p{Greek}` and `\x{1F600}` take their braces with them.
                if matches!(escaped, 'p' | 'P' | 'x')
                    && rest.starts_with('{')
                    && let Some(end) = rest.find('}')
                {
                    out.push_str(&rest[..=end]);
                    rest = &rest[end + 1..];
                }
                continue;
            }
            '[' => in_class = true,
            ']' => in_class = false,
            '{' if !in_class && !starts_repeat(rest) => out.push('\\'),
            _ => {}
        }
        out.push(c);
    }
    out
}

/// Whether `rest`, the text after a `{`, makes it `{2}`, `{2,}` or `{2,3}`.
fn starts_repeat(rest: &str) -> bool {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let Some((counts, _)) = rest.split_once('}') else { return false };
    let (least, most) = counts.split_once(',').unwrap_or((counts, ""));
    !least.is_empty() && digits(least) && digits(most)
}

impl GrepSearch<'_> {
    fn run(&mut self) -> Result<(), SubagentOpError> {
        while !self.timed_out()? {
            let Some(item) = self.pending.pop() else { break };
            if item.is_file {
                if let Some(text) = self.read_candidate(&item.full)? {
                    self.search_text(&item.full, &text)?;
                }
            } else {
                self.expand(&item.full)?;
            }
            if self.stopped {
                self.pending.push(item);
            }
        }
        Ok(())
    }

    fn stop(&mut self, reason: &str) {
        self.stopped = true;
        self.warnings.push(format!("… [truncated {reason}]"));
    }

    fn timed_out(&mut self) -> Result<bool, SubagentOpError> {
        check_aborted(self.signal, "File search cancelled.")?;
        if !self.stopped && self.deadline.reached() {
            self.stop(&format!("after {SEARCH_BUDGET_MS} ms"));
        }
        Ok(self.stopped)
    }

    /// A path that cannot be read is skipped, but only while the root itself is unchanged.
    fn skip_unreadable(&mut self) -> Result<(), SubagentOpError> {
        check_aborted(self.signal, "File search cancelled.")?;
        verify_workspace_root(self.ws, self.signal)?;
        self.skipped_inputs = true;
        Ok(())
    }

    /// Replaces a folder with what it holds. One that does not fit the entry limit stops the
    /// search, so the filesystem's enumeration order never picks what is searched.
    fn expand(&mut self, folder: &Path) -> Result<(), SubagentOpError> {
        let entry_limit = self.ws.observer.max_search_entries.unwrap_or(MAX_SEARCH_ENTRIES);
        let Ok(reader) = open_verified_directory(self.ws, folder, self.signal) else {
            return self.skip_unreadable();
        };
        let mut children: Vec<(String, Option<PendingItem>)> = Vec::new();
        for item in reader {
            if self.timed_out()? {
                return Ok(());
            }
            if self.visited + children.len() >= entry_limit {
                self.stop(&format!("after {entry_limit} entries"));
                return Ok(());
            }
            let Ok((entry, kind)) = item.and_then(|entry| entry.file_type().map(|kind| (entry, kind))) else {
                return self.skip_unreadable();
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = PendingItem { full: folder.join(&name), is_file: kind.is_file() };
            let final_kind =
                if kind.is_dir() { ProtectedPathFinalKind::Directory } else { ProtectedPathFinalKind::File };
            let skipped = !(kind.is_dir() || kind.is_file())
                || (kind.is_dir() && SKIP_DIRS.contains(&name.as_str()))
                || is_protected_credential_path(&relative_posix(&self.root, &child.full), final_kind);
            children.push((name, (!skipped).then_some(child)));
        }
        self.visited += children.len();
        self.skipped_inputs |= children.iter().any(|(_, child)| child.is_none());
        children.sort_by(|a, b| a.0.cmp(&b.0));
        // Reverse push preserves the sorted depth-first order.
        self.pending.extend(children.into_iter().rev().filter_map(|(_, child)| child));
        Ok(())
    }

    /// The file's text when it can hold a match; `None` when there is nothing to test.
    fn read_candidate(&mut self, full: &Path) -> Result<Option<String>, SubagentOpError> {
        if let Some(hook) = &self.ws.observer.before_entry_access {
            hook(full);
        }
        let byte_limit = self.ws.observer.max_grep_bytes.unwrap_or(MAX_GREP_BYTES);
        let limit = MAX_GREP_FILE_BYTES.min(byte_limit.saturating_sub(self.bytes_read));
        let supplied = relative_posix(&self.root, full);
        let read = read_bounded_verified_file(self.ws, &self.root, full, &supplied, limit, self.signal);
        let Ok((bytes, truncated)) = read else {
            return self.skip_unreadable().map(|()| None);
        };
        self.bytes_read += bytes.len();
        if truncated && limit < MAX_GREP_FILE_BYTES {
            self.stop(&format!("after {byte_limit} bytes"));
        } else if truncated {
            self.skipped_inputs = true;
        } else if !is_binary_sample(&bytes) && self.prefilter.may_match(&bytes) {
            if contains_private_key_material(&bytes) {
                self.skipped_inputs = true;
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
        }
        Ok(None)
    }

    fn search_text(&mut self, full: &Path, text: &str) -> Result<(), SubagentOpError> {
        for (index, line) in searched_lines(text).enumerate() {
            if index % 128 == 0 && self.timed_out()? {
                return Ok(());
            }
            if !self.re.is_match(line) {
                continue;
            }
            if self.out.len() >= MAX_GREP_MATCHES {
                self.match_limited = true;
                self.stop(&format!("at {MAX_GREP_MATCHES} matches"));
                return Ok(());
            }
            let preview = slice_utf16(js_trim(line), 200);
            self.out.push(format!("{}:{}: {preview}", relative_posix(&self.root, full), index + 1));
        }
        Ok(())
    }
}

//! The parent `grep`'s own options: leading `(?i)` flags, `ignore_case`, `glob` and `context`.

use std::collections::VecDeque;

use aiden_json::Value;

use super::{optional_string_arg, slice_utf16, validate_pattern};
use crate::seam::{ToolCall, ToolError};
use aiden_approvals::text::js_trim;

const MAX_CONTEXT_LINES: usize = 10;
const MAX_GLOB_VARIANTS: usize = 16;
const MAX_LINE_CHARS: usize = 200;

/// `parseGrepPattern`: takes the leading flag groups ripgrep patterns start with off the pattern.
pub(super) fn parse_grep_pattern(pattern: &str, ignore_case: bool) -> (&str, String) {
    let mut source = pattern;
    let mut found = if ignore_case { "i".to_owned() } else { String::new() };
    while let Some((group, rest)) = source.strip_prefix("(?").and_then(|rest| rest.split_once(')')) {
        if group.is_empty() || !group.chars().all(|flag| "ims".contains(flag)) {
            break;
        }
        found.push_str(group);
        source = rest;
    }
    (source, "ims".chars().filter(|flag| found.contains(*flag)).collect())
}

/// `expandSimpleBraces`: `*.{ts,tsx}` as its variants. Nested braces stay as they are.
fn expand_braces(pattern: &str) -> Vec<String> {
    let mut variants = vec![pattern.to_owned()];
    loop {
        let mut expanded = false;
        let mut next = Vec::new();
        for current in &variants {
            let group = current.split_once('{').and_then(|(before, rest)| {
                let (body, after) = rest.split_once('}')?;
                (body.contains(',') && !body.contains('{')).then_some((before, body, after))
            });
            match group {
                Some((before, body, after)) => {
                    expanded = true;
                    next.extend(body.split(',').map(|part| format!("{before}{part}{after}")));
                }
                None => next.push(current.clone()),
            }
            if next.len() >= MAX_GLOB_VARIANTS {
                break;
            }
        }
        next.truncate(MAX_GLOB_VARIANTS);
        variants = next;
        if !expanded || variants.len() >= MAX_GLOB_VARIANTS {
            return variants;
        }
    }
}

/// `matchGlobPatternLinear`: `*` and `?` within a path segment, `**` across them, `**/` for any
/// number of whole folders. Its work is bounded by both lengths, whatever the pattern.
fn glob_matches(pattern: &[char], text: &[char]) -> bool {
    // Whether the pattern so far matches the first n characters of the text.
    let mut matched = vec![false; text.len() + 1];
    matched[0] = true;
    let mut at = 0;
    while let Some(&c) = pattern.get(at) {
        let mut next = vec![false; text.len() + 1];
        if c == '*' {
            let stars = pattern[at..].iter().take_while(|c| **c == '*').count();
            let folders = stars > 1 && pattern.get(at + stars) == Some(&'/');
            let mut open = false;
            for (n, slot) in next.iter_mut().enumerate() {
                let segment_start = n > 0 && text[n - 1] == '/';
                if stars == 1 && segment_start {
                    open = false;
                }
                open |= matched[n];
                *slot = if folders { matched[n] || (open && segment_start) } else { open };
            }
            at += stars + usize::from(folders);
        } else {
            for n in 1..=text.len() {
                next[n] = matched[n - 1] && if c == '?' { text[n - 1] != '/' } else { text[n - 1] == c };
            }
            at += 1;
        }
        matched = next;
    }
    matched[text.len()]
}

/// `compileParentGrepGlob`: a glob with a slash is about the path, any other about the file name.
struct FileGlob(Vec<Vec<char>>);

impl FileGlob {
    fn new(glob: &str) -> Self {
        let normalized = glob.replace('\\', "/");
        let pattern = normalized.strip_prefix("./").unwrap_or(&normalized);
        Self(expand_braces(pattern).iter().map(|variant| variant.chars().collect()).collect())
    }

    fn matches(&self, relative: &str) -> bool {
        let path: Vec<char> = relative.chars().collect();
        let name = path.iter().rposition(|c| *c == '/').map_or(0, |slash| slash + 1);
        self.0.iter().any(|variant| glob_matches(variant, if variant.contains(&'/') { &path } else { &path[name..] }))
    }
}

/// Which files a search reads and how much around a match it shows.
pub(super) struct GrepOptions {
    pub(super) ignore_case: bool,
    pub(super) context: usize,
    glob: Option<FileGlob>,
}

impl GrepOptions {
    pub(super) fn requested(call: &ToolCall) -> Result<Self, ToolError> {
        let get = |key: &str| call.arguments.as_object().and_then(|args| args.get(key));
        let glob = optional_string_arg(&call.arguments, "glob")?;
        glob.map(validate_pattern).transpose()?;
        let context = get("context").and_then(Value::as_i64).and_then(|lines| usize::try_from(lines).ok());
        Ok(Self {
            ignore_case: get("ignore_case").and_then(Value::as_bool).unwrap_or(false),
            context: context.unwrap_or(0).min(MAX_CONTEXT_LINES),
            glob: glob.map(js_trim).filter(|glob| !glob.is_empty()).map(FileGlob::new),
        })
    }

    /// Whether the search reads the file at this path below the workspace folder.
    pub(super) fn wants(&self, relative: &str) -> bool {
        self.glob.as_ref().is_none_or(|glob| glob.matches(relative))
    }
}

/// The lines around the matches of one file, as ripgrep prints them: `path:3: match`,
/// `path-4- context`, and `--` where lines are left out.
pub(super) struct ContextLines<'a> {
    path: &'a str,
    size: usize,
    /// Lines before the next match, not shown yet.
    before: VecDeque<(usize, &'a str)>,
    /// How many lines after the last match are still to be shown.
    pub(super) after: usize,
    last_shown: Option<usize>,
}

impl<'a> ContextLines<'a> {
    pub(super) fn new(path: &'a str, size: usize) -> Self {
        Self { path, size, before: VecDeque::new(), after: 0, last_shown: None }
    }

    fn show(&mut self, number: usize, line: &str, mark: char, out: &mut Vec<String>) {
        if self.size > 0 && self.last_shown.is_some_and(|last| number > last + 1) {
            out.push("--".to_owned());
        }
        out.push(format!("{}{mark}{number}{mark} {}", self.path, slice_utf16(js_trim(line), MAX_LINE_CHARS)));
        self.last_shown = Some(number);
    }

    /// A matching line, after the lines before it.
    pub(super) fn hit(&mut self, number: usize, line: &str, out: &mut Vec<String>) {
        for (number, line) in std::mem::take(&mut self.before) {
            self.show(number, line, '-', out);
        }
        self.show(number, line, ':', out);
        self.after = self.size;
    }

    /// A line that is no match: shown after one, or kept for the next one.
    pub(super) fn other(&mut self, number: usize, line: &'a str, out: &mut Vec<String>) {
        if self.after > 0 {
            self.after -= 1;
            self.show(number, line, '-', out);
        } else if self.size > 0 {
            if self.before.len() == self.size {
                self.before.pop_front();
            }
            self.before.push_back((number, line));
        }
    }
}

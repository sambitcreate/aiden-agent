//! `edit_file`: the edits of one call, all or none, matched exactly first and tolerantly second.
//!
//! Ports `applyEditHunks` and `compactEditDiffSnippet` of `main/services/coding-tool-edit.ts`.
//! Offsets are UTF-8 bytes; the text they point into has only `\n` line endings.

use std::ops::Range;
use std::sync::LazyLock;

use aiden_shared::edit_hunks::{EditHunk, edit_hunks};
use aiden_shared::js::is_js_whitespace;
use icu_normalizer::ComposingNormalizerBorrowed;

use super::mutation_queue::with_file_mutation_queue;
use super::*;
use crate::model_file_policy::{ProtectedPathFinalKind, contains_private_key_material, is_protected_credential_path};

const MAX_DIFF_LINES: usize = 20;
const MAX_DIFF_LINE_CHARS: usize = 160;

static NFKC: LazyLock<ComposingNormalizerBorrowed<'static>> = LazyLock::new(ComposingNormalizerBorrowed::new_nfkc);

/// Text to put in place of a range of the file.
struct Replacement {
    range: Range<usize>,
    text: String,
}

/// `normalizeToLF`.
fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn fold_punctuation(c: char) -> char {
    match c {
        '\u{2018}'..='\u{201b}' => '\'',
        '\u{201c}'..='\u{201f}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        other => other,
    }
}

/// `normalizeForFuzzyMatch`: compatibility forms, trailing spaces, typographic quotes, dashes and
/// spaces do not keep a match from being found.
fn fold(text: &str) -> String {
    let normalized = NFKC.normalize(text);
    let lines: Vec<&str> = normalized.split('\n').map(|line| line.trim_end_matches(is_js_whitespace)).collect();
    lines.join("\n").chars().map(fold_punctuation).collect()
}

/// `getLineSpans`: every line with its newline; the last one has none.
fn line_spans(text: &str) -> Vec<Range<usize>> {
    let mut start = 0;
    text.split('\n')
        .map(|line| {
            let end = (start + line.len() + 1).min(text.len());
            let span = start..end;
            start = end;
            span
        })
        .collect()
}

/// Where each character of one line went when it was folded.
struct LineMap {
    line: usize,
    /// Byte offsets in the folded and the original line, in order.
    offsets: Vec<(usize, usize)>,
    /// The lengths of both lines, without their newline.
    ends: (usize, usize),
}

impl LineMap {
    /// `None` when characters of the line folded together, so there is no such map.
    fn new(line: usize, original: &str, folded: &str) -> Option<Self> {
        let mut whole = String::new();
        let mut offsets = Vec::new();
        let mut buffer = [0; 4];
        for (index, c) in original.char_indices() {
            offsets.push((whole.len(), index));
            whole.extend(NFKC.normalize(c.encode_utf8(&mut buffer)).chars().map(fold_punctuation));
        }
        let same = whole.trim_end_matches(is_js_whitespace) == folded;
        same.then_some(Self { line, offsets, ends: (folded.len(), original.len()) })
    }

    /// The original offset of a folded one, or `None` inside a folded character. The end of the
    /// folded line is the end of the line itself, trailing spaces included.
    fn original_offset(&self, at: usize) -> Option<usize> {
        if at == 0 {
            return Some(0);
        }
        if at == self.ends.0 {
            return Some(self.ends.1);
        }
        self.offsets.binary_search_by_key(&at, |(folded, _)| *folded).ok().map(|index| self.offsets[index].1)
    }
}

/// `widenReplacementsToLines`: puts tolerant matches back onto the file's own text.
///
/// Main always rewrites the whole matched lines in their folded form, which changes characters
/// nobody asked to change (`（` to `(`, `½` to `1⁄2`). Here only the matched text is replaced; whole
/// lines are the fallback for a match that begins or ends inside a folded character.
struct FoldedFile<'a> {
    original: &'a str,
    folded: &'a str,
    original_lines: Vec<Range<usize>>,
    folded_lines: Vec<Range<usize>>,
}

impl<'a> FoldedFile<'a> {
    fn new(original: &'a str, folded: &'a str) -> Option<Self> {
        let (original_lines, folded_lines) = (line_spans(original), line_spans(folded));
        (original_lines.len() == folded_lines.len()).then_some(Self { original, folded, original_lines, folded_lines })
    }

    /// The lines a match covers, both ends included.
    fn lines_of(&self, matched: &Range<usize>) -> (usize, usize) {
        let last = self.folded_lines.len() - 1;
        let first_line = self.folded_lines.partition_point(|line| line.end <= matched.start).min(last);
        let last_line = self.folded_lines.partition_point(|line| line.end < matched.end).clamp(first_line, last);
        (first_line, last_line)
    }

    /// The original offset of `at`, a folded offset on `line`. `map` keeps the last line's map.
    fn original_offset(&self, line: usize, at: usize, map: &mut Option<LineMap>) -> Option<usize> {
        if map.as_ref().is_none_or(|map| map.line != line) {
            let without_newline = |text: &'a str| text.strip_suffix('\n').unwrap_or(text);
            let original = without_newline(&self.original[self.original_lines[line].clone()]);
            let folded = without_newline(&self.folded[self.folded_lines[line].clone()]);
            *map = LineMap::new(line, original, folded);
        }
        let within = map.as_ref()?.original_offset(at - self.folded_lines[line].start)?;
        Some(self.original_lines[line].start + within)
    }

    fn exact_range(&self, matched: &Range<usize>, map: &mut Option<LineMap>) -> Option<Range<usize>> {
        let (first, last) = self.lines_of(matched);
        let start = self.original_offset(first, matched.start, map)?;
        let end = if self.folded[..matched.end].ends_with('\n') {
            self.original_lines[last].end
        } else {
            self.original_offset(last, matched.end, map)?
        };
        (start < end).then_some(start..end)
    }

    fn replacements(&self, matches: &[Range<usize>], text: &str) -> Vec<Replacement> {
        let mut map = None;
        let exact: Option<Vec<Replacement>> = matches
            .iter()
            .map(|matched| {
                self.exact_range(matched, &mut map).map(|range| Replacement { range, text: text.to_owned() })
            })
            .collect();
        exact.unwrap_or_else(|| self.whole_lines(matches, text))
    }

    fn whole_lines(&self, matches: &[Range<usize>], text: &str) -> Vec<Replacement> {
        let mut groups: Vec<(usize, usize, Vec<&Range<usize>>)> = Vec::new();
        for matched in matches {
            let (first, last) = self.lines_of(matched);
            match groups.last_mut() {
                Some((_, group_last, items)) if first <= *group_last => {
                    *group_last = last.max(*group_last);
                    items.push(matched);
                }
                _ => groups.push((first, last, vec![matched])),
            }
        }
        groups
            .into_iter()
            .map(|(first, last, items)| {
                let mut line_text = String::new();
                let mut position = self.folded_lines[first].start;
                for matched in items {
                    line_text.push_str(&self.folded[position..matched.start]);
                    line_text.push_str(text);
                    position = matched.end;
                }
                line_text.push_str(&self.folded[position..self.folded_lines[last].end]);
                Replacement { range: self.original_lines[first].start..self.original_lines[last].end, text: line_text }
            })
            .collect()
    }
}

/// `getLineEndingAt`: how the line at `offset` ends.
fn line_ending_at(content: &str, offset: usize) -> &'static str {
    let newline = content[offset..].find('\n').map(|at| offset + at).or_else(|| content.rfind('\n'));
    match newline {
        None if content.contains('\r') => "\r",
        None => "\n",
        Some(at) if content[..at].ends_with('\r') => "\r\n",
        Some(_) => "\n",
    }
}

/// `applyReplacementsToOriginal`: untouched text keeps its bytes, and new lines end like the ones
/// they replace.
fn apply_replacements(original: &str, replacements: &[Replacement]) -> String {
    let mut crlf = original.match_indices("\r\n").map(|(at, _)| at).peekable();
    let mut crlf_before = 0;
    let mut to_original = |offset: usize| {
        while crlf.next_if(|at| at - crlf_before < offset).is_some() {
            crlf_before += 1;
        }
        offset + crlf_before
    };
    let mut out = String::with_capacity(original.len());
    let mut push = |part: &str| {
        if out.ends_with('\r') && part.starts_with('\n') {
            out.push('\n');
        }
        out.push_str(part);
    };
    let mut position = 0;
    for replacement in replacements {
        let start = to_original(replacement.range.start);
        push(&original[position..start]);
        match line_ending_at(original, start) {
            "\n" => push(&replacement.text),
            ending => push(&replacement.text.replace('\n', ending)),
        }
        position = to_original(replacement.range.end);
    }
    push(&original[position..]);
    out
}

fn occurrences(text: &str, wanted: &str) -> Vec<Range<usize>> {
    text.match_indices(wanted).map(|(at, found)| at..at + found.len()).collect()
}

/// The text of a file as `read_file` numbers its lines cannot be found in it.
fn is_numbered(text: &str) -> bool {
    text.split('\n').all(|line| {
        line.is_empty()
            || line.split_once('\t').is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn apply_hunk(content: &str, hunk: &EditHunk, label: &str, path: &str) -> Result<String, String> {
    let (lf, old, new) = (to_lf(content), to_lf(hunk.old_text.as_str()), to_lf(hunk.new_text.as_str()));
    let unique = |matches: &[Range<usize>]| {
        if hunk.replace_all || matches.len() == 1 {
            return Ok(());
        }
        let count = matches.len();
        Err(format!("{label} is not unique in {path} ({count} matches). Add more context or set replace_all."))
    };
    let exact = occurrences(&lf, &old);
    if !exact.is_empty() {
        unique(&exact)?;
        let replacements: Vec<Replacement> =
            exact.into_iter().map(|range| Replacement { range, text: new.clone() }).collect();
        return Ok(apply_replacements(content, &replacements));
    }
    let (folded, folded_old) = (fold(&lf), fold(&old));
    // Blank lines and spaces fold into the end of any line: only their exact text is meant.
    let blank = folded_old.chars().all(is_js_whitespace);
    let matches = if blank { Vec::new() } else { occurrences(&folded, &folded_old) };
    if matches.is_empty() {
        let numbered = is_numbered(hunk.old_text.as_str());
        let hint = if numbered { " Leave out the line numbers read_file adds." } else { "" };
        return Err(format!("{label} not found in {path}.{hint}"));
    }
    unique(&matches)?;
    let file = FoldedFile::new(&lf, &folded).ok_or_else(|| {
        format!("Unable to map fuzzy match safely onto original lines in {path}; pass exact text from read_file.")
    })?;
    Ok(apply_replacements(content, &file.replacements(&matches, &new)))
}

/// `applyEditHunks`: each edit applies to what the one before it left. Any that does not match fails
/// the whole call.
fn apply_edit_hunks(original: &str, hunks: &[EditHunk], path: &str) -> Result<String, String> {
    let (bom, text) = original.strip_prefix('\u{feff}').map_or(("", original), |rest| ("\u{feff}", rest));
    let mut working = text.to_owned();
    for (index, hunk) in hunks.iter().enumerate() {
        let label = if hunks.len() == 1 { "old_string".to_owned() } else { format!("edits[{index}].old_string") };
        working = apply_hunk(&working, hunk, &label, path)?;
    }
    Ok(format!("{bom}{working}"))
}

/// `compactEditDiffSnippet`: the changed part of the file in about 20 lines.
fn compact_diff(before: &str, after: &str) -> String {
    let (before, after) = (to_lf(before), to_lf(after));
    let (old, new) = (text_lines(&before), text_lines(&after));
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let changed = (old_end - prefix) + (new_end - prefix);
    if changed == 0 {
        return String::new();
    }
    let start = prefix.saturating_sub(1);
    let line = |mark: char, text: &str| format!("{mark}{}", slice_utf16(text, MAX_DIFF_LINE_CHARS));
    let mut out =
        vec![format!("@@ -{0},{1} +{0},{2} @@", start + 1, (old_end - start).max(1), (new_end - start).max(1))];
    out.extend(old[start..prefix].iter().map(|text| line(' ', text)));
    let room = MAX_DIFF_LINES - out.len();
    let changes =
        old[prefix..old_end].iter().map(|t| line('-', t)).chain(new[prefix..new_end].iter().map(|t| line('+', t)));
    out.extend(changes.take(room));
    if changed < room
        && let Some(next) = old.get(old_end)
    {
        out.push(line(' ', next));
    }
    if changed > room {
        out.push(format!("… ({} more changed lines)", changed - room));
    }
    out.join("\n")
}

/// Whether the changed lines may go back to the model: never those of a file it may not read.
fn may_show_diff(ws: &Workspace, supplied: &str, relative: &str, full: &Path, contents: [&[u8]; 2]) -> bool {
    let secret_path = |path: &str| {
        is_environment_secret_path(path) || is_protected_credential_path(path, ProtectedPathFinalKind::File)
    };
    !secret_path(supplied)
        && !secret_path(relative)
        && !contents.into_iter().any(contains_private_key_material)
        && ws.check_read_path(full).is_ok()
}

/// The file as it is now, with the identity the commit checks.
fn read_source(ws: &Workspace, full: &Path, p: &str) -> Result<(String, fs::Metadata), ToolError> {
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(full)
        .map_err(|e| io_err(&e))?;
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(err(format!("Path \"{p}\" is not an exclusively linked regular file.")));
    }
    if let Some(hook) = &ws.observer.after_file_stat {
        hook(full);
    }
    // Read what the file is now, not what it was when it was statted: growth is part of the edit.
    let mut source = Vec::new();
    file.take(MAX_EDIT_SOURCE_BYTES + 1).read_to_end(&mut source).map_err(|e| io_err(&e))?;
    if source.len() as u64 > MAX_EDIT_SOURCE_BYTES {
        return Err(err(format!(
            "{p} is larger than edit_file's {} MiB limit; use write_file or run_command for files this large.",
            MAX_EDIT_SOURCE_BYTES / 1024 / 1024
        )));
    }
    let text = String::from_utf8(source).map_err(|_| {
        err(format!("edit_file only edits valid UTF-8 text files; {p} contains bytes that are not UTF-8."))
    })?;
    Ok((text, meta))
}

pub(super) fn edit_file(
    ws: &Workspace,
    call: &ToolCall,
    signal: Option<&AbortSignal>,
) -> Result<ToolResult, ToolError> {
    let p = string_arg(&call.arguments, "path")?;
    let (root, full) = ws.resolve_existing(p)?;
    assert_may_write(p, &root, &full)?;
    let hunks = edit_hunks(&call.arguments).map_err(err)?;
    let call_pin = match &ws.pinned {
        Some(pinned) => pinned.clone(),
        None => pin_root(&ws.lexical, None)?,
    };
    with_file_mutation_queue(&full, signal, || {
        let (original, meta) = read_source(ws, &full, p)?;
        check_aborted(signal, "File edit cancelled.")?;
        let updated = apply_edit_hunks(&original, &hunks, p).map_err(err)?;
        if updated == original {
            return Err(err(format!("No changes made to {p}; old_string and new_string produced identical content.")));
        }
        ws.before_commit(signal, "File edit cancelled.")?;
        let pinned_root = verify_pinned(&call_pin)?;
        let relative_path = relative(&pinned_root, &full);
        let preimage = Preimage {
            sha256: sha256_hex(original.as_bytes()),
            lines: text_lines(&original).len(),
            text: None,
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
        };
        commit_pinned(&call_pin, &relative_path, Some(&preimage), updated.as_bytes(), CommitKind::Edit)?;
        let (additions, deletions) = line_change_counts(&original, &updated);
        let contents = [original.as_bytes(), updated.as_bytes()];
        let diff = if may_show_diff(ws, p, &relative_path, &full, contents) {
            compact_diff(&original, &updated)
        } else {
            String::new()
        };
        let text = if diff.is_empty() { format!("Edited {p}.") } else { format!("Edited {p}.\n{diff}") };
        Ok(mutation_result_owned(text, additions, deletions, &relative_path, "edited", updated.len()))
    })
}

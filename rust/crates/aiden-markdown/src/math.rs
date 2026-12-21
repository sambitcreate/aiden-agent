//! On-demand math typesetting and formula caching (`renderer/lib/markdown-math.ts`).
//!
//! Messages without `$` delimiters never invoke the math parser or cache.
//! Settled formulas are cached up to [`TYPESET_FORMULA_CACHE_LIMIT`] (500), while a trailing
//! formula in a `streaming` document is typeset without inserting into the cache so partial
//! streaming updates never evict settled formulas.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};

/// `TYPESET_FORMULA_CACHE_LIMIT`: typeset formulas kept across parses.
pub const TYPESET_FORMULA_CACHE_LIMIT: usize = 500;

/// Exact pre-check matching `contentMayContainMath`.
pub fn content_may_contain_math(content: &str) -> bool {
    content.contains('$')
}

/// One parsed math segment inside a Markdown string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathSegment {
    pub tex: String,
    pub display: bool,
}

/// A rendered math output (typeset text + display flag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypesetFormula {
    pub display: bool,
    pub rendered: String,
}

/// Extracts inline `$…$` and display `$$…$$` (including an open trailing `$$` while streaming)
/// formulas in document order.
pub fn extract_math_segments(content: &str, streaming: bool) -> Vec<MathSegment> {
    extract_math_spans(content, streaming).into_iter().map(|(_, _, segment)| segment).collect()
}

/// The same segments with the byte span of the whole delimited formula (`$$…$$` included), so
/// [`MathTypesetter::render_content`] can replace the delimiters as well as the TeX.
fn extract_math_spans(content: &str, streaming: bool) -> Vec<(usize, usize, MathSegment)> {
    if !content_may_contain_math(content) {
        return Vec::new();
    }
    let bytes = content.as_bytes();
    let len = bytes.len();
    let fences = fenced_code_ranges(content);
    let mut i = 0;
    let mut out = Vec::new();
    while i < len {
        // Code is never math (remark-math is an inline/flow construct that code outranks): a
        // fenced block or an inline code span keeps its `$` as typed, e.g. `echo $HOME $PATH`.
        if let Some(&(_, end)) = fences.iter().find(|(start, _)| *start == i) {
            i = end;
            continue;
        }
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
            let limit = fences.iter().map(|(start, _)| *start).find(|start| *start > i).unwrap_or(len);
            i = code_span_end(bytes, i + run, run, limit).unwrap_or(i + run);
            continue;
        }
        if bytes[i] == b'$' {
            if i + 1 < len && bytes[i + 1] == b'$' {
                let start = i + 2;
                if let Some(rel) = content[start..].find("$$") {
                    let tex = content[start..start + rel].trim().to_owned();
                    if !tex.is_empty() {
                        out.push((i, start + rel + 2, MathSegment { tex, display: true }));
                    }
                    i = start + rel + 2;
                    continue;
                } else if streaming {
                    let tex = content[start..].trim().to_owned();
                    if !tex.is_empty() {
                        out.push((i, len, MathSegment { tex, display: true }));
                    }
                    break;
                }
            } else {
                let start = i + 1;
                if let Some(rel) = content[start..].find('$') {
                    let candidate = &content[start..start + rel];
                    if !candidate.is_empty() && !candidate.contains('\n') {
                        out.push((
                            i,
                            start + rel + 1,
                            MathSegment { tex: candidate.trim().to_owned(), display: false },
                        ));
                        i = start + rel + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// Byte ranges of fenced code blocks (```` ``` ```` / `~~~`, closed by a run at least as long, or
/// open to the end of the document while a reply streams). Leading indentation and blockquote
/// markers are ignored so fences nested in lists and quotes count too.
fn fenced_code_ranges(content: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut open: Option<(usize, u8, usize)> = None;
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        let line_end = offset + line.len();
        let body = line.trim_start_matches([' ', '\t', '>']);
        let marker = body.as_bytes().first().copied().filter(|b| *b == b'`' || *b == b'~');
        let run = marker.map_or(0, |m| body.bytes().take_while(|b| *b == m).count());
        match (open, marker) {
            (None, Some(m)) if run >= 3 && !(m == b'`' && body[run..].contains('`')) => {
                open = Some((offset, m, run));
            }
            (Some((start, m, need)), Some(c)) if c == m && run >= need && body[run..].trim().is_empty() => {
                ranges.push((start, line_end));
                open = None;
            }
            _ => {}
        }
        offset = line_end;
    }
    if let Some((start, _, _)) = open {
        ranges.push((start, content.len()));
    }
    ranges
}

/// The end of an inline code span whose opening run of `run` backticks ends at `from`: just past
/// the next run of exactly `run` backticks before `limit`, or `None` when it never closes.
fn code_span_end(bytes: &[u8], from: usize, run: usize, limit: usize) -> Option<usize> {
    let mut j = from;
    while j < limit {
        if bytes[j] == b'`' {
            let close = bytes[j..limit].iter().take_while(|b| **b == b'`').count();
            if close == run {
                return Some(j + close);
            }
            j += close;
        } else {
            j += 1;
        }
    }
    None
}

/// Escapes Markdown punctuation in typeset output, so the formula reads exactly as typeset
/// (KaTeX output in TS is never re-read as Markdown: `$a*b*c$` is not emphasis and
/// `$[x](y)$` is not a link). Brackets are entities: Rune Markdown reads `\[…\]` as display math.
fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '[' | ']') {
            out.push_str(if c == '[' { "&#91;" } else { "&#93;" });
            continue;
        }
        if matches!(c, '\\' | '`' | '*' | '_' | '<' | '>' | '~' | '|' | '#' | '!' | '&') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Keeps Rune Markdown from reading math itself, so only [`MathTypesetter`] decides what a formula
/// looks like: `$$` blocks show as typed while the engine is unloaded, and `\[x\]` and `\(x\)`
/// stay the CommonMark escapes remark reads (`[x]`, `(x)`). Code keeps its text, and so do lines
/// indented like code, where an escape would show. Borrows when there is nothing to change.
pub(crate) fn without_kit_math(content: &str) -> Cow<'_, str> {
    if !content.contains("$$") && !content.contains("\\[") && !content.contains("\\(") {
        return Cow::Borrowed(content);
    }
    let bytes = content.as_bytes();
    let fences = fenced_code_ranges(content);
    let mut out = String::with_capacity(content.len() + 16);
    let (mut i, mut copied) = (0, 0);
    while i < bytes.len() {
        if let Some(&(_, end)) = fences.iter().find(|(start, _)| *start == i) {
            i = end;
            continue;
        }
        if (i == 0 || bytes[i - 1] == b'\n') && (bytes[i..].starts_with(b"    ") || bytes[i] == b'\t') {
            i = content[i..].find('\n').map_or(bytes.len(), |rel| i + rel + 1);
            continue;
        }
        let replacement = match (bytes[i], bytes.get(i + 1)) {
            (b'`', _) => {
                let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                let limit = fences.iter().map(|(start, _)| *start).find(|start| *start > i).unwrap_or(bytes.len());
                i = code_span_end(bytes, i + run, run, limit).unwrap_or(i + run);
                continue;
            }
            (b'$', Some(b'$')) => "\\$\\$",
            (b'\\', Some(b'[')) => "&#91;",
            (b'\\', Some(b']')) => "&#93;",
            (b'\\', Some(b'(')) => "&#40;",
            (b'\\', Some(b')')) => "&#41;",
            (b'\\', _) => {
                i += 2;
                continue;
            }
            _ => {
                i += 1;
                continue;
            }
        };
        out.push_str(&content[copied..i]);
        out.push_str(replacement);
        i += 2;
        copied = i;
    }
    out.push_str(&content[copied..]);
    Cow::Owned(out)
}

/// Typesets a TeX formula into clean readable Unicode math (no external runtime required).
pub fn typeset_tex(tex: &str) -> String {
    tex.replace("\\pi", "π")
        .replace("\\alpha", "α")
        .replace("\\beta", "β")
        .replace("\\gamma", "γ")
        .replace("\\int", "∫")
        .replace("\\sum", "∑")
        .replace("\\sqrt", "√")
        .replace("\\,", " ")
        .replace("\\cdot", "·")
        .replace("\\times", "×")
        .replace("\\le", "≤")
        .replace("\\ge", "≥")
        .replace("\\ne", "≠")
        .replace("\\infty", "∞")
}

/// On-demand math typesetter with a bounded FIFO cache matching `renderer/lib/markdown-math.ts`.
#[derive(Debug, Default)]
pub struct MathTypesetter {
    loaded: bool,
    version: u64,
    cache: HashMap<(bool, String), TypesetFormula>,
    order: VecDeque<(bool, String)>,
    typeset_calls: usize,
}

impl MathTypesetter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Loads the math engine once, returning `true` if this call transitioned from unloaded to loaded.
    pub fn load(&mut self) -> bool {
        if self.loaded {
            return false;
        }
        self.loaded = true;
        self.version += 1;
        true
    }

    /// Total underlying typeset invocations (cache misses + uncached streaming partials).
    pub fn typeset_calls(&self) -> usize {
        self.typeset_calls
    }

    /// Resets the call counter for focused cache-hit assertions.
    pub fn reset_call_count(&mut self) {
        self.typeset_calls = 0;
    }

    /// Typesets all formulas in `content`. Returns `None` while unloaded or when `content` has no
    /// `$` delimiters. When `streaming` is true, the last formula in document order is not cached
    /// so partial streaming formulas never evict settled entries.
    pub fn typeset_document(&mut self, content: &str, streaming: bool) -> Option<Vec<TypesetFormula>> {
        if !self.loaded || !content_may_contain_math(content) {
            return None;
        }
        let segments = extract_math_segments(content, streaming);
        if segments.is_empty() {
            return Some(Vec::new());
        }
        let last_idx = segments.len() - 1;
        let mut results = Vec::with_capacity(segments.len());
        for (idx, seg) in segments.into_iter().enumerate() {
            let skip_cache = streaming && idx == last_idx;
            let key = (seg.display, seg.tex.clone());
            if !skip_cache && let Some(hit) = self.cache.get(&key) {
                results.push(hit.clone());
                continue;
            }
            self.typeset_calls += 1;
            let rendered = TypesetFormula { display: seg.display, rendered: typeset_tex(&seg.tex) };
            if !skip_cache {
                if self.cache.len() >= TYPESET_FORMULA_CACHE_LIMIT
                    && let Some(oldest) = self.order.pop_front()
                {
                    self.cache.remove(&oldest);
                }
                self.order.push_back(key.clone());
                self.cache.insert(key, rendered.clone());
            }
            results.push(rendered);
        }
        Some(results)
    }

    /// Renders `content` with typeset formulas replaced when loaded, or untouched TeX while unloaded.
    pub fn render_content(&mut self, content: &str, streaming: bool) -> String {
        if !self.loaded || !content_may_contain_math(content) {
            return content.to_owned();
        }
        let Some(formulas) = self.typeset_document(content, streaming) else {
            return content.to_owned();
        };
        let spans = extract_math_spans(content, streaming);
        if spans.len() != formulas.len() {
            return content.to_owned();
        }
        let mut out = String::with_capacity(content.len());
        let mut cursor = 0;
        for ((start, end, _), formula) in spans.into_iter().zip(formulas) {
            out.push_str(&content[cursor..start]);
            out.push_str(&escape_markdown(&formula.rendered));
            cursor = end;
        }
        out.push_str(&content[cursor..]);
        out
    }
}

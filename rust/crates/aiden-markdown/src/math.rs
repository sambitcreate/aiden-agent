//! Formulas in chat Markdown (`renderer/lib/markdown-math.ts`; KaTeX in Electron).
//!
//! Rune's kit typesets them: RaTeX and KaTeX's fonts, inside the app, on a background thread and
//! loaded with the first formula drawn (nothing is fetched). A formula shows its source until it
//! is ready, and when it can't be typeset. This module keeps Aiden's own rule of what a formula
//! is: only `$` starts one ([`kit_source`]), where the kit also reads `\(…\)` and `\[…\]`.

use std::borrow::Cow;
use std::cell::Cell;

use rune::{El, col, el, row, text};
use rune_kit::{FenceContext, Markdown, MarkdownRenderers};

/// A window's part in the kit's formulas: its wake when one is ready ([`Client::changed`]), and
/// the version of a row that keeps its built Markdown ([`collect`], [`version`]).
pub use rune_kit::math::{Client, collect, version};

/// The language of the fence [`kit_source`] writes around a formula that is still arriving.
const ARRIVING: &str = "aiden-arriving-formula";

/// Exact pre-check matching `contentMayContainMath`.
pub fn content_may_contain_math(content: &str) -> bool {
    content.contains('$')
}

thread_local! {
    /// Shared, because the kit keeps built blocks by the identity of their renderers.
    static WITH_FORMULAS: MarkdownRenderers = MarkdownRenderers::new()
        .with_fence("latex", |_, _| None)
        .with_fence(ARRIVING, |tex, ctx| Some(source(tex, ctx)))
        .with_fence("math", |tex, ctx| Some(display(tex, ctx)));
    static CODE_ONLY: MarkdownRenderers =
        MarkdownRenderers::new().with_fence("latex", |_, _| None).with_fence("math", |_, _| None);
    /// Tells [`display`] that the kit had no typeset formula to draw.
    static NOT_TYPESET: MarkdownRenderers = MarkdownRenderers::new().with_fence_placeholder("math", |_, _| {
        TYPESET.set(false);
        Some(el())
    });
    static TYPESET: Cell<bool> = const { Cell::new(true) };
}

/// How the kit draws the blocks of `prepared` ([`kit_source`] of a message) it could take for
/// formulas, or `None` when it has none. As in Electron a `latex` fence is code, and a `math` fence
/// is a formula only in a message that has a `$`, since only that one loads KaTeX.
pub(crate) fn renderers(prepared: &str, dollars: bool) -> Option<MarkdownRenderers> {
    if dollars && (prepared.contains("$$") || prepared.contains(ARRIVING))
        || rune_kit::math::may_have_math_fence(prepared)
    {
        let set = if dollars { &WITH_FORMULAS } else { &CODE_ONLY };
        return Some(set.with(Clone::clone));
    }
    None
}

/// A display formula: centred, or scrolling sideways on its own when it is wider than the reply.
///
/// The kit chooses between the two by a width it is told, which nobody knows before the first
/// layout. So it is always asked for the scrolling one, in a box that hugs the formula.
fn display(tex: &str, ctx: &FenceContext<'_>) -> El {
    if ctx.open {
        return source(tex, ctx);
    }
    TYPESET.set(true);
    let style = ctx.style.clone().text(ctx.ink).text_width(1.0);
    let formula =
        Markdown::new(format!("~~~~~~math\n{tex}\n~~~~~~")).renderers(NOT_TYPESET.with(Clone::clone)).render(&style);
    if !TYPESET.get() {
        return source(tex, ctx);
    }
    row().w_full().justify_center().child(col().min_w(0.0).max_w_full().child(formula))
}

/// A display formula that isn't typeset (still arriving, not ready yet, or not TeX the engine
/// knows): its source, as prose.
fn source(tex: &str, ctx: &FenceContext<'_>) -> El {
    text(tex.trim().to_owned()).font(ctx.style.body_text_style()).color(ctx.ink).selectable(true).wrap().w_full()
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

/// `content` as the kit has to read it for only `$` to start a formula, borrowed when that is how it
/// stands:
///
/// - `\[x\]` and `\(x\)` stay the CommonMark escapes remark reads (`[x]`, `(x)`), outside formulas;
/// - a `$$` block the kit would not take (TeX beside its `$$`, or a blank line in it) gets its `$$` on
///   lines of their own;
/// - a `$$` block still open at the end of a `streaming` reply is held together, so that its TeX
///   isn't read as headings and lists;
/// - `$ x^2 $` loses the spaces that keep the kit from reading it, if it is TeX and not a price;
/// - `$f[x](t)$` gets the space that keeps it from being a link.
///
/// Code keeps its text, fenced or indented: an escape would show there.
pub(crate) fn kit_source(content: &str, streaming: bool) -> Cow<'_, str> {
    if !content_may_contain_math(content) && !content.contains("\\[") && !content.contains("\\(") {
        return Cow::Borrowed(content);
    }
    let bytes = content.as_bytes();
    let fences = fenced_code_ranges(content);
    let mut out = String::new();
    let (mut i, mut copied) = (0, 0);
    let mut lines = Lines { after_blank: true, item: 0 };
    while i < bytes.len() {
        if let Some(&(_, end)) = fences.iter().find(|(start, _)| *start == i) {
            lines.after_blank = true;
            i = end;
            continue;
        }
        if i == 0 || bytes[i - 1] == b'\n' {
            let end = line_end(content, i);
            if lines.is_code(&content[i..end]) {
                i = end;
                continue;
            }
            if let Some(block) = display_block(content, i, streaming) {
                if let Some(rewritten) = block.rewritten {
                    out.push_str(&content[copied..i]);
                    out.push_str(&rewritten);
                    copied = block.end;
                }
                i = block.end;
                continue;
            }
        }
        let replacement = match (bytes[i], bytes.get(i + 1)) {
            (b'`', _) => {
                let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                let limit = fences.iter().map(|(start, _)| *start).find(|start| *start > i).unwrap_or(bytes.len());
                i = code_span_end(bytes, i + run, run, limit).unwrap_or(i + run);
                continue;
            }
            (b'$', _) => {
                let formula = inline_formula(content, i);
                if let Some(rewritten) = formula.rewritten {
                    out.push_str(&content[copied..i]);
                    out.push_str(&rewritten);
                    copied = formula.end;
                }
                i = formula.end;
                continue;
            }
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
    if copied == 0 {
        return Cow::Borrowed(content);
    }
    out.push_str(&content[copied..]);
    Cow::Owned(out)
}

/// What [`kit_source`] remembers from line to line to tell indented code from a list's text.
struct Lines {
    /// The last line was blank or code, so an indented one may be code.
    after_blank: bool,
    /// Where the text of the list item the line may belong to starts; 0 outside lists.
    item: usize,
}

impl Lines {
    /// Whether `line` is indented code, which needs four columns more than the text around it.
    fn is_code(&mut self, line: &str) -> bool {
        let text = line.trim_start_matches([' ', '\t']);
        if text.trim_end().is_empty() {
            self.after_blank = true;
            return false;
        }
        let indent: usize = line[..line.len() - text.len()].bytes().map(|b| if b == b'\t' { 4 } else { 1 }).sum();
        if self.after_blank && indent >= self.item + 4 {
            return true;
        }
        let lead = container_lead(line);
        if line[..lead].contains(|c: char| c != ' ' && c != '>') {
            self.item = lead;
        } else if indent == 0 && self.after_blank {
            self.item = 0;
        }
        self.after_blank = false;
        false
    }
}

/// Just past the line that holds `at`.
fn line_end(content: &str, at: usize) -> usize {
    content[at..].find('\n').map_or(content.len(), |rel| at + rel + 1)
}

struct DisplayBlock {
    /// Just past the block's last line.
    end: usize,
    /// The block as the kit reads it, when that isn't how it stands.
    rewritten: Option<String>,
}

/// The `$$` block whose first line starts at `start`: closed by a line that ends in `$$`, or open
/// to the end of a `streaming` reply.
fn display_block(content: &str, start: usize, streaming: bool) -> Option<DisplayBlock> {
    let first_end = line_end(content, start);
    let first = &content[start..first_end];
    let lead = container_lead(first);
    let beside = first[lead..].strip_prefix("$$")?.trim();
    if beside.contains('$') {
        return None;
    }
    // What the lines after the first start with in the same quote or list item.
    let next: String = first[..lead].chars().map(|c| if c == '>' { '>' } else { ' ' }).collect();
    let quoted = next.contains('>');
    let mut stands = beside.is_empty();
    let mut body = String::new();
    if !stands {
        body.extend([next.as_str(), beside, "\n"]);
    }
    let mut at = first_end;
    while at < content.len() {
        let end = line_end(content, at);
        let line = &content[at..end];
        let tex = line.trim_start_matches([' ', '\t', '>']).trim_end();
        if quoted && !line.trim_start().starts_with('>') || tex.starts_with("```") || tex.starts_with("~~~") {
            return None;
        }
        if let Some(last) = tex.strip_suffix("$$") {
            if last.contains("$$") || last.is_empty() && body.is_empty() {
                return None;
            }
            if !last.trim_end().is_empty() {
                stands = false;
                body.extend([next.as_str(), last.trim_end(), "\n"]);
            }
            let newline = if line.ends_with('\n') { "\n" } else { "" };
            let rewritten = (!stands).then(|| format!("{}$$\n{body}{next}$${newline}", &first[..lead]));
            return Some(DisplayBlock { end, rewritten });
        }
        if tex.contains("$$") {
            return None;
        }
        if tex.is_empty() {
            // Beside its `$$` only a paragraph's worth is TeX: prose may start with `$$` too.
            if !beside.is_empty() {
                return None;
            }
            stands = false;
        } else {
            body.push_str(line);
        }
        at = end;
    }
    let rewritten = streaming.then(|| format!("{}~~~~{ARRIVING}\n{body}", &first[..lead]))?;
    Some(DisplayBlock { end: content.len(), rewritten: Some(rewritten) })
}

/// The length of the quote and list markers `line` starts with.
fn container_lead(line: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = line[at..].trim_start_matches([' ', '>']);
        at = line.len() - rest.len();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let marker = match rest.as_bytes().get(digits) {
            Some(b'-' | b'*' | b'+') if digits == 0 => 1,
            Some(b'.' | b')') if (1..=9).contains(&digits) => digits + 1,
            _ => return at,
        };
        if !rest[marker..].starts_with(' ') {
            return at;
        }
        at += marker;
    }
}

struct InlineFormula {
    /// Where reading goes on: past the formula, or past the `$` that starts none.
    end: usize,
    /// The formula as the kit reads it, when that isn't how it stands.
    rewritten: Option<String>,
}

/// The formula the `$` at `at` starts on its line, by the kit's rule for prices (`$5 and $6` is
/// text): no space inside either `$`, no letter or digit before it, no digit after it.
fn inline_formula(content: &str, at: usize) -> InlineFormula {
    let line = content[at..line_end(content, at)].trim_end_matches('\n');
    let open = line.bytes().take_while(|b| *b == b'$').count();
    let none = InlineFormula { end: at + open, rewritten: None };
    let marks = &line[..open];
    if open > 2 {
        return none;
    }
    let bytes = line.as_bytes();
    let mut j = open;
    while j < bytes.len() && !line[j..].starts_with(marks) {
        match bytes[j] {
            b'\\' => j += 1 + line[j + 1..].chars().next().map_or(0, char::len_utf8),
            // Code outranks a formula.
            b'`' => return none,
            _ => j += line[j..].chars().next().map_or(1, char::len_utf8),
        }
    }
    let Some(written) = line.get(open..j).filter(|tex| j < line.len() && !tex.trim().is_empty()) else { return none };
    let end = at + j + open;
    let mut tex = written;
    if open == 1 {
        let before = content[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric());
        if before || content[end..].starts_with(|c: char| c.is_ascii_digit()) {
            return none;
        }
        match (tex.starts_with([' ', '\t']), tex.ends_with([' ', '\t'])) {
            (false, false) => {}
            (true, true) if tex.contains(['\\', '^', '_', '=']) => tex = tex.trim(),
            _ => return none,
        }
    }
    // The kit reads links first: `f[x](t)` is one. TeX doesn't mind the space.
    let unlinked = tex.replace("](", "] (").replace("][", "] [");
    let rewritten = (unlinked != written).then(|| format!("{marks}{unlinked}{marks}"));
    InlineFormula { end, rewritten }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(content: &str) {
        for streaming in [false, true] {
            assert!(matches!(kit_source(content, streaming), Cow::Borrowed(_)), "{:?}", kit_source(content, streaming));
        }
    }

    #[test]
    fn what_the_kit_reads_as_aiden_does_stands_as_written() {
        same("no formula at all");
        same("Euler: $e^{i\\pi} + 1 = 0$, and $\\left(x\\right)$ é");
        same("$$\n\\int_0^1 x\\,dx\n$$\n\nand $$x$$ on a line");
        same("It costs $5 and $10, or $ 5 and $ 10.");
        same("A formula keeps its TeX: $a \\[2pt] \\(b\\)$");
        same("Run `\\[ -f x \\] $ y $`.\n\n```sh\necho \\[ $$ \\]\n```\n\n    test \\(x\\)\n\n    $$\n");
    }

    #[test]
    fn brackets_never_start_a_formula() {
        assert_eq!(kit_source("\\[a\\] and \\(b\\), \\\\(c", false), "&#91;a&#93; and &#40;b&#41;, \\\\(c");
        // A list's text is no code, however deep; code in the list is.
        let list = "1.  one\n\n    \\(b\\)\n    - two\n      \\[c\\]\n\n          \\[ d \\]\n";
        let read = "1.  one\n\n    &#40;b&#41;\n    - two\n      &#91;c&#93;\n\n          \\[ d \\]\n";
        assert_eq!(kit_source(list, false), read);
    }

    #[test]
    fn a_display_block_gets_its_dollars_on_their_own_lines() {
        let aligned = "See\n\n$$\\begin{aligned}\na &= b \\\\[2pt]\n\\end{aligned}$$\n\nafter $x$";
        let read = "See\n\n$$\n\\begin{aligned}\na &= b \\\\[2pt]\n\\end{aligned}\n$$\n\nafter $x$";
        assert_eq!(kit_source(aligned, false), read);
        assert_eq!(kit_source("$$\na\n\nb\n$$\n", false), "$$\na\nb\n$$\n");
        assert_eq!(kit_source("> - $$a\n>   b$$\nend", false), "> - $$\n>   a\n>   b\n>   $$\nend");
        // Prose that starts with `$$` is no block.
        same("$$ is a sign.\n\nSo is $$\n");
    }

    #[test]
    fn a_block_still_arriving_is_held_together() {
        let open = "Sum\n\n$$\n- a\n# b";
        assert_eq!(kit_source(open, true), "Sum\n\n~~~~aiden-arriving-formula\n- a\n# b");
        assert!(matches!(kit_source(open, false), Cow::Borrowed(_)), "a settled one is what was written");
    }

    #[test]
    fn spaces_inside_the_dollars_go_when_it_is_tex() {
        assert_eq!(kit_source("so $ x^2 $ and $ 5 $ or $ 5 and $ 6_a", false), "so $x^2$ and $ 5 $ or $ 5 and $ 6_a");
        assert_eq!(kit_source("$f[x](t)$ [a](b)", false), "$f[x] (t)$ [a](b)");
    }
}

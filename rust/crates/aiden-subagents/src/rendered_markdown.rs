//! What a reader sees of a helper's Markdown: the part of main's `rendererMarkdownIsUnsafe` that
//! needs the parsed text. Dollar signs and image marks inside code are code, as remark reads them.

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

/// `markdownContainsNodeType(tree, DISALLOWED_SNAPSHOT_MARKDOWN_NODES)`: a remote image, or a formula,
/// which KaTeX can turn into letters that the text itself does not show.
pub(crate) fn has_image_or_formula(markdown: &str) -> bool {
    if !markdown.contains("![") && markdown.matches('$').nth(1).is_none() {
        return false;
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut line = InlineRun::default();
    let mut literal_block = false;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { .. }) => return true,
            Event::Html(_) => {}
            Event::Text(_) if literal_block => {}
            Event::InlineHtml(_) | Event::Start(Tag::Link { link_type: LinkType::Autolink | LinkType::Email, .. }) => {
                line.literal.push(range.clone());
                line.extend(range);
            }
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. })
            | Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image)
            | Event::Text(_)
            | Event::Code(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::FootnoteReference(_)
            | Event::TaskListMarker(_) => line.extend(range),
            other => {
                if line.has_formula(markdown) {
                    return true;
                }
                line = InlineRun::default();
                match other {
                    Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => literal_block = true,
                    Event::End(TagEnd::CodeBlock | TagEnd::HtmlBlock) => literal_block = false,
                    Event::Start(Tag::TableCell) => line.within_a_line = true,
                    Event::Start(Tag::Heading { .. }) => {
                        line.within_a_line = markdown[range].trim_start().starts_with('#');
                    }
                    _ => {}
                }
            }
        }
    }
    line.has_formula(markdown)
}

/// The inline text between two block boundaries, such as a paragraph, a heading or a table cell.
#[derive(Default)]
struct InlineRun {
    range: Option<Range<usize>>,
    /// HTML tags and `<https://...>`, in order.
    literal: Vec<Range<usize>>,
    /// It starts after other marks of its line, so it cannot open a `$$` block.
    within_a_line: bool,
}

impl InlineRun {
    fn extend(&mut self, range: Range<usize>) {
        self.range = Some(match self.range.take() {
            Some(run) => run.start.min(range.start)..run.end.max(range.end),
            None => range,
        });
    }

    fn has_formula(&self, markdown: &str) -> bool {
        let Some(mut range) = self.range.clone() else { return false };
        // The parser leaves out the backslash of an escape.
        if markdown[..range.start].ends_with('\\') {
            range.start -= 1;
        }
        let text = &markdown[range.clone()];
        if !text.contains('$') {
            return false;
        }
        (!self.within_a_line && text.lines().any(opens_math_block)) || self.has_inline_formula(text, range.start)
    }

    /// Code and formulas both run to the next mark of the same length, and the first to open wins.
    /// Reads each mark once, so a hostile text costs no more than its length.
    fn has_inline_formula(&self, text: &str, offset: usize) -> bool {
        let bytes = text.as_bytes();
        let mark_length = |at: usize| bytes[at..].iter().take_while(|byte| **byte == bytes[at]).count();
        let mut marks: HashMap<(u8, usize), Vec<usize>> = HashMap::new();
        let mut at = 0;
        while at < bytes.len() {
            let length = mark_length(at);
            if matches!(bytes[at], b'`' | b'$') {
                marks.entry((bytes[at], length)).or_default().push(at);
            }
            at += length;
        }
        let mut literal = self.literal.iter().peekable();
        at = 0;
        // GFM links no bare address after a bracket that is still open.
        let mut open_brackets = 0_usize;
        while at < bytes.len() {
            while literal.next_if(|tag| tag.start < offset + at).is_some() {}
            if let Some(tag) = literal.next_if(|tag| tag.start == offset + at) {
                at = tag.end - offset;
                continue;
            }
            match bytes[at] {
                // An escaped mark opens nothing.
                b'\\' if bytes.get(at + 1).is_some_and(u8::is_ascii_punctuation) => at += 2,
                mark @ (b'`' | b'$') => {
                    let length = mark_length(at);
                    let after = at + length;
                    let closes = marks.get(&(mark, length)).and_then(|starts| {
                        starts.get(starts.partition_point(|start| *start < after)).map(|start| start + length)
                    });
                    match closes {
                        Some(_) if mark == b'$' => return true,
                        Some(end) => at = end,
                        None => at = after,
                    }
                }
                byte => {
                    match byte {
                        b'[' => open_brackets += 1,
                        b']' => open_brackets = open_brackets.saturating_sub(1),
                        _ => {}
                    }
                    let before = at.checked_sub(1).map(|before| bytes[before]);
                    let address = if open_brackets == 0 { web_address_length(&bytes[at..], before) } else { 0 };
                    at += address.max(1);
                }
            }
        }
        false
    }
}

/// The length of a bare web address, such as `https://host/items?$select=id&$top=5`, which GFM links
/// as it stands. 0 when `text` does not start with one.
fn web_address_length(text: &[u8], before: Option<u8>) -> usize {
    let starts =
        |prefix: &str| text.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()));
    let host_start = if starts("www.") {
        if !before.is_none_or(|byte| byte.is_ascii_whitespace() || b"(*_[]~".contains(&byte)) {
            return 0;
        }
        4
    } else if before.is_some_and(|byte| byte.is_ascii_alphabetic()) {
        return 0;
    } else if starts("https://") {
        8
    } else if starts("http://") {
        7
    } else {
        return 0;
    };
    let host = text[host_start..].iter().take_while(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(byte));
    let (length, underscore) = host.fold((0, false), |(length, seen), byte| (length + 1, seen || *byte == b'_'));
    if length == 0 || underscore {
        return 0;
    }
    let ends = |at: usize| {
        text[at].is_ascii_whitespace()
            || text[at] == b'<'
            || (text[at] == b']' && matches!(text.get(at + 1), Some(b'(' | b'[')))
    };
    (0..text.len()).find(|at| ends(*at)).unwrap_or(text.len())
}

/// `$$`, alone or with a word after it, starts a block that runs to the next `$$` or to the end.
fn opens_math_block(line: &str) -> bool {
    line.trim_start_matches([' ', '\t', '>'])
        .strip_prefix("$$")
        .is_some_and(|rest| !rest.trim_start_matches('$').contains('$'))
}

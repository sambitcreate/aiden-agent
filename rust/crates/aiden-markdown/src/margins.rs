//! The outer margins of a chat Markdown document.
//!
//! `rune_kit` drops the first block's top margin and the last block's bottom margin. The browser
//! keeps both, because the reply's column is a flex item and margins never collapse through it
//! (`MARKDOWN_CLASSNAME`, `renderer/components/markdown.tsx:58-75`). Only paragraphs have none.

use crate::theme::{BLOCK_MARGIN, CODE_BLOCK_MARGIN, HEADING_MARGINS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    Paragraph,
    Heading(usize),
    List,
    Quote,
    Table,
    Rule,
    Fence,
}

impl BlockKind {
    /// `(top, bottom)`. A heading's top margin is `MarkdownStyle::lead_heading_margin`'s.
    fn margins(self) -> (f32, f32) {
        match self {
            BlockKind::Paragraph => (0.0, 0.0),
            BlockKind::Heading(level) => (0.0, HEADING_MARGINS[level.clamp(1, 3) - 1].1),
            BlockKind::List | BlockKind::Quote | BlockKind::Rule => (BLOCK_MARGIN, BLOCK_MARGIN),
            BlockKind::Table | BlockKind::Fence => (CODE_BLOCK_MARGIN, CODE_BLOCK_MARGIN),
        }
    }
}

/// `(marker, run length, info is blank)` of a code fence line.
fn fence(line: &str) -> Option<(char, usize, bool)> {
    let marker = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = line.chars().take_while(|c| *c == marker).count();
    (run >= 3).then(|| (marker, run, line[run..].trim().is_empty()))
}

fn is_list_item(line: &str) -> bool {
    let rest = match line.strip_prefix(['-', '*', '+']) {
        Some(rest) => rest,
        None => {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=9).contains(&digits) {
                return false;
            }
            match line[digits..].strip_prefix(['.', ')']) {
                Some(rest) => rest,
                None => return false,
            }
        }
    };
    rest.is_empty() || rest.starts_with([' ', '\t'])
}

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    marks.next().is_some_and(|first| {
        matches!(first, '-' | '*' | '_') && marks.clone().all(|c| c == first) && marks.count() >= 2
    })
}

fn is_delimiter_row(line: &str) -> bool {
    line.contains('-') && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// The block `line` starts, or `None` when it is paragraph text.
fn starts(line: &str) -> Option<BlockKind> {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) && matches!(line.as_bytes().get(hashes), None | Some(b' ' | b'\t')) {
        Some(BlockKind::Heading(hashes))
    } else if line.starts_with('>') {
        Some(BlockKind::Quote)
    } else if is_rule(line) {
        Some(BlockKind::Rule)
    } else if is_list_item(line) {
        Some(BlockKind::List)
    } else {
        None
    }
}

/// `(fences opened, top margin, bottom margin)` of `src`.
pub(crate) fn scan(src: &str) -> (usize, f32, f32) {
    let mut fences = 0;
    let mut open: Option<(char, usize)> = None;
    let mut first: Option<BlockKind> = None;
    let mut last = BlockKind::Paragraph;
    let mut after_blank = true;
    let mut lines = src.lines().peekable();
    while let Some(line) = lines.next() {
        let text = line.trim_start();
        let nested = last == BlockKind::List && line.len() - text.len() >= 2;
        if let Some((marker, len)) = open {
            if fence(text).is_some_and(|(c, run, bare)| c == marker && run >= len && bare) {
                open = None;
                after_blank = true;
            }
            continue;
        }
        if text.is_empty() {
            after_blank = true;
            continue;
        }
        let kind = if let Some((marker, run, _)) = fence(text) {
            open = Some((marker, run));
            fences += 1;
            Some(BlockKind::Fence)
        } else if last == BlockKind::Paragraph && !after_blank && matches!(text.trim_end(), "-" | "=")
            || last == BlockKind::Paragraph
                && !after_blank
                && text.trim_end().len() > 1
                && (text.trim_end().bytes().all(|b| b == b'-') || text.trim_end().bytes().all(|b| b == b'='))
        {
            // A setext underline turns the paragraph above it into a heading.
            Some(BlockKind::Heading(if text.starts_with('=') { 1 } else { 2 }))
        } else if text.contains('|') && lines.peek().is_some_and(|next| next.contains('|') && is_delimiter_row(next)) {
            Some(BlockKind::Table)
        } else {
            starts(text)
        };
        if !nested {
            match kind {
                Some(kind) => last = kind,
                // Text right under an item, a quote or a table row continues it.
                None if after_blank || matches!(last, BlockKind::Heading(_) | BlockKind::Rule) => {
                    last = BlockKind::Paragraph;
                }
                None => {}
            }
        }
        first.get_or_insert(last);
        after_blank = false;
    }
    (fences, first.unwrap_or(BlockKind::Paragraph).margins().0, last.margins().1)
}

#[cfg(test)]
mod tests {
    use super::scan;

    #[test]
    fn the_first_and_last_blocks_keep_the_margins_the_browser_gives_them() {
        for (src, expected) in [
            ("plain\n\ntext", (0, 0.0, 0.0)),
            ("## Title\n\ntext", (0, 0.0, 0.0)),
            ("text\n\n### Last", (0, 0.0, 6.0)),
            ("Title\n---\ntext", (0, 0.0, 0.0)),
            ("text\n\nTitle\n---", (0, 0.0, 8.0)),
            ("- a\n- b\n\n  more\n\n- c", (0, 12.0, 12.0)),
            ("1. a\n\nafter", (0, 12.0, 0.0)),
            ("> quote\nstill the quote", (0, 12.0, 12.0)),
            ("text\n\n| a | b |\n| - | - |\n| 1 | 2 |", (0, 0.0, 8.0)),
            ("text\n\n---", (0, 0.0, 12.0)),
            ("text\n```sh\n# not a heading\n\n- nor a list\n```\n", (1, 0.0, 8.0)),
            ("```\nopen", (1, 8.0, 8.0)),
            ("```\na\n```\nafter", (1, 8.0, 0.0)),
            ("**bold** a | b", (0, 0.0, 0.0)),
            ("", (0, 0.0, 0.0)),
        ] {
            assert_eq!(scan(src), expected, "{src:?}");
        }
    }

    #[test]
    fn a_fence_inside_a_list_item_is_counted_and_belongs_to_the_list() {
        assert_eq!(scan("- a\n\n  ```\n  x\n  ```"), (1, 12.0, 12.0));
    }
}

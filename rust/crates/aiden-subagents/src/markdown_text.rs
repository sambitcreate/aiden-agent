//! What the renderer shows of a Markdown text: `markdownToString` of the tree that main reads with `remark-parse`,
//! `remark-gfm` and `remark-math`. The parts follow each other with nothing between them, as they do in main.

use std::sync::LazyLock;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use regex::Regex;

pub(crate) struct Rendered {
    pub text: String,
    /// The addresses and titles of links, autolinks and definitions.
    pub addresses: Vec<String>,
    /// An image or a formula, which a saved text may not hold.
    pub disallowed: bool,
}

/// The text of a code span. The tree of main keeps its line breaks, and the parser makes blanks of them.
fn code_with_breaks(source: &str, text: &str) -> String {
    let inner = source.trim_matches('`');
    let has_edges = inner.starts_with([' ', '\n']) && inner.ends_with([' ', '\n']) && !inner.trim().is_empty();
    let inner = if has_edges { &inner[1..inner.len() - 1] } else { inner };
    if inner.replace('\n', " ") == text { inner.to_owned() } else { text.to_owned() }
}

pub(crate) fn rendered(value: &str) -> Rendered {
    static ADDRESS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)(?:https?://|www\.)[^\s<]+").ok());
    static FORMULA: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?s)\$[^$]+\$|(?m:^[ \t>]*\$\$)").ok());
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES;
    let parser = Parser::new_ext(value, options);
    let mut shown = Rendered { text: String::with_capacity(value.len()), addresses: Vec::new(), disallowed: false };
    for (_, definition) in parser.reference_definitions().iter() {
        shown.addresses.push(definition.dest.to_string());
        shown.addresses.extend(definition.title.as_ref().map(ToString::to_string));
    }
    let (mut in_code, mut last_block) = (false, None);
    // The text of one paragraph outside code, where a formula may stand.
    let mut prose = String::new();
    let ends_prose = |prose: &mut String, shown: &mut Rendered| {
        shown.disallowed |= prose.contains('$') && FORMULA.as_ref().is_none_or(|formula| formula.is_match(prose));
        prose.clear();
    };
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Text(text) => {
                shown.text.push_str(&text);
                if !in_code {
                    prose.push_str(&text);
                }
            }
            Event::Code(text) => {
                shown.text.push_str(&code_with_breaks(&value[range], &text));
                prose.push(' ');
            }
            Event::Html(text) | Event::InlineHtml(text) => {
                shown.text.push_str(&text);
                prose.push_str(&text);
            }
            Event::SoftBreak => {
                shown.text.push('\n');
                prose.push('\n');
            }
            Event::Start(Tag::Image { .. }) | Event::InlineMath(_) | Event::DisplayMath(_) => shown.disallowed = true,
            Event::Start(Tag::Link { link_type, dest_url, title, .. }) if link_type != LinkType::Email => {
                shown.addresses.push(dest_url.to_string());
                shown.addresses.push(title.to_string());
            }
            Event::Start(Tag::CodeBlock(_)) => {
                in_code = true;
                last_block = Some(shown.text.len());
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code = false;
                // The tree holds the lines of a block without the last line break.
                if last_block.is_some_and(|from| shown.text.len() > from) && shown.text.ends_with('\n') {
                    shown.text.pop();
                }
            }
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableCell | TagEnd::HtmlBlock,
            ) => {
                ends_prose(&mut prose, &mut shown);
            }
            _ => {}
        }
    }
    ends_prose(&mut prose, &mut shown);
    if let Some(address) = ADDRESS.as_ref() {
        let found = address.find_iter(value).map(|found| {
            let address = found.as_str().trim_end_matches(['?', '!', '.', ',', ':', '*', '_', '~', '\'', '"', ')']);
            if address.get(..4).is_some_and(|head| head.eq_ignore_ascii_case("www.")) {
                format!("http://{address}")
            } else {
                address.to_owned()
            }
        });
        shown.addresses.extend(found);
    }
    shown
}

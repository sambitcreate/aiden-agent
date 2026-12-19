//! port-of: renderer/design/rich-text-dom.test.ts

use aiden_design_core::rich_text::{rich_text_html, serialize_rich_text};
use aiden_feature_design_mode::canvas_core::rich_text_dom::{parse_html_fragment, read_rich_dom};
use pretty_assertions::assert_eq;

fn read(html: &str) -> String {
    serialize_rich_text(&read_rich_dom(&parse_html_fragment(html)))
}

/// ts: what an editor starts from reads back as the same Markdown
#[test]
fn what_an_editor_starts_from_reads_back_as_the_same_markdown() {
    for source in [
        "Plain",
        "**Bold**, *italic* and <u>underlined</u> words",
        "A [link](https://example.com/a) here",
        "Heading\n\n- one\n- two\n1. first\n2. second",
        "Tricky \\*stars\\* and \\<u\\> \\[brackets\\]",
    ] {
        assert_eq!(read(&rich_text_html(source)), source);
    }
}

/// ts: typing lines: text straight in the editor, then a div for each Enter
#[test]
fn typing_lines_text_straight_in_the_editor_then_a_div_for_each_enter() {
    assert_eq!(read("first<div>second</div><div><br></div><div>fourth</div>"), "first\nsecond\n\nfourth");
    assert_eq!(read("one<br>two<br>"), "one\ntwo");
    assert_eq!(read("<div>a<br></div><div>b</div>"), "a\nb");
    assert_eq!(read("<br>"), "");
}

/// ts: bold, italic and underline from tags or from styles, and spaces Chromium keeps as nbsp
#[test]
fn bold_italic_and_underline_from_tags_or_from_styles_and_spaces_chromium_keeps_as_nbsp() {
    assert_eq!(
        read("<div><strong>s</strong> <em>e</em> <span style=\"font-weight: 700\">w</span></div>"),
        "**s** *e* **w**"
    );
    assert_eq!(
        read(r#"<div><span style="font-style: italic; text-decoration: underline">x</span></div>"#),
        "*<u>x</u>*"
    );
    assert_eq!(read("<div>a\u{00a0}\u{00a0}b</div>"), "a  b");
}

/// ts: links keep only safe addresses, and pasted markup keeps only what notes can hold
#[test]
fn links_keep_only_safe_addresses_and_pasted_markup_keeps_only_what_notes_can_hold() {
    assert_eq!(
        read(r#"<a href="https://example.com/">ok</a> <a href="javascript:alert(1)">bad</a>"#),
        "[ok](https://example.com/) bad"
    );
    assert_eq!(
        read(r#"<h1>Title</h1><p>Body <code>x</code><script>alert(1)</script></p><img src="x">"#),
        "Title\nBody x"
    );
}

/// ts: lists, including nested ones, become flat bullets or numbers
#[test]
fn lists_including_nested_ones_become_flat_bullets_or_numbers() {
    assert_eq!(read("<ul><li>a</li><li>b<ul><li>c</li></ul></li></ul><ol><li>one</li></ol>"), "- a\n- b\n- c\n1. one");
    assert_eq!(read("<ul><li><b>bold</b> item</li></ul>after"), "- **bold** item\nafter");
}

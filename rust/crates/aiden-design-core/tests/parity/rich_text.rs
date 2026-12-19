//! port-of: renderer/shared/design-canvas/rich-text.test.ts

use std::collections::BTreeSet;

use aiden_design_core::rich_text::{
    RichBlock, RichMarks, RichSpan, link_from_input, parse_inline, parse_rich_text, rich_text_html, rich_text_plain,
    safe_link_href, serialize_rich_text,
};
use regex::Regex;

fn span(text: &str, marks: RichMarks) -> RichSpan {
    RichSpan { text: text.into(), marks }
}

/// ts: bold, italic, underline and links read as marked runs of words
#[test]
fn bold_italic_underline_and_links_read_as_marked_runs_of_words() {
    assert_eq!(
        parse_inline("a **bold** *it* <u>under</u> [site](https://example.com/x)"),
        vec![
            span("a ", RichMarks::default()),
            span("bold", RichMarks { bold: Some(true), ..Default::default() }),
            span(" ", RichMarks::default()),
            span("it", RichMarks { italic: Some(true), ..Default::default() }),
            span(" ", RichMarks::default()),
            span("under", RichMarks { underline: Some(true), ..Default::default() }),
            span(" ", RichMarks::default()),
            span("site", RichMarks { href: Some("https://example.com/x".into()), ..Default::default() }),
        ]
    );
    assert_eq!(
        parse_inline("***both***"),
        vec![span("both", RichMarks { bold: Some(true), italic: Some(true), ..Default::default() })]
    );
    assert_eq!(
        parse_inline("**bold *and italic***"),
        vec![
            span("bold ", RichMarks { bold: Some(true), ..Default::default() }),
            span("and italic", RichMarks { bold: Some(true), italic: Some(true), ..Default::default() }),
        ]
    );
}

/// ts: what is not a mark stays as its words
#[test]
fn what_is_not_a_mark_stays_as_its_words() {
    assert_eq!(parse_inline("2 * 3 * 4"), vec![span("2 * 3 * 4", RichMarks::default())]);
    assert_eq!(parse_inline("snake_case_name"), vec![span("snake_case_name", RichMarks::default())]);
    assert_eq!(parse_inline("**unclosed"), vec![span("**unclosed", RichMarks::default())]);
    assert_eq!(parse_inline("\\*not italic\\*"), vec![span("*not italic*", RichMarks::default())]);
    assert_eq!(parse_inline("<b>tag</b>"), vec![span("<b>tag</b>", RichMarks::default())]);
}

/// ts: a link to anything but http, https or mailto keeps only its words
#[test]
fn a_link_to_anything_but_http_https_or_mailto_keeps_only_its_words() {
    for bad in ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "aiden-design://x/y", "vbscript:x"] {
        assert_eq!(safe_link_href(bad), None, "{bad}");
        let spans = parse_inline(&format!("[go]({bad})"));
        assert!(spans.iter().all(|s| s.marks.href.is_none()), "{bad}");
    }
    assert_eq!(safe_link_href("mailto:a@b.co").as_deref(), Some("mailto:a@b.co"));
    assert_eq!(link_from_input("example.com/pricing").as_deref(), Some("https://example.com/pricing"));
    assert_eq!(link_from_input("sam@example.com").as_deref(), Some("mailto:sam@example.com"));
    assert_eq!(link_from_input("javascript:alert(1)"), None);
    assert_eq!(link_from_input("   "), None);
}

/// ts: each line is a paragraph, and runs of - or 1. lines are lists
#[test]
fn each_line_is_a_paragraph_and_runs_of_dash_or_1_dot_are_lists() {
    assert_eq!(
        parse_rich_text("Title\n- one\n- **two**\n\n1. first\n2. second\nend"),
        vec![
            RichBlock::Paragraph { spans: vec![span("Title", RichMarks::default())] },
            RichBlock::Bullets {
                items: vec![
                    vec![span("one", RichMarks::default())],
                    vec![span("two", RichMarks { bold: Some(true), ..Default::default() })],
                ],
            },
            RichBlock::Paragraph { spans: vec![] },
            RichBlock::Numbers {
                items: vec![vec![span("first", RichMarks::default())], vec![span("second", RichMarks::default())]],
            },
            RichBlock::Paragraph { spans: vec![span("end", RichMarks::default())] },
        ]
    );
}

/// ts: writing back gives the same Markdown, and reading that gives the same document
#[test]
fn writing_back_gives_the_same_markdown_and_reading_that_gives_the_same_document() {
    let sources = [
        "Plain words",
        "**Bold** then *italic* and <u>underline</u>",
        "A [link](https://example.com/a) and [**bold link**](https://example.com/b)",
        "- one\n- two\n\n1. first\n2. second",
        "Escapes: 2 \\* 3, \\[not a link\\], a\\_b and \\<u\\>",
        "\\- not a bullet\n3\\. not a number",
    ];
    for source in sources {
        let blocks = parse_rich_text(source);
        let written = serialize_rich_text(&blocks);
        assert_eq!(parse_rich_text(&written), blocks, "{source}");
    }
    assert_eq!(serialize_rich_text(&parse_rich_text("**a** *b* <u>c</u>")), "**a** *b* <u>c</u>");
}

/// ts: marks wrap words, not the spaces around them
#[test]
fn marks_wrap_words_not_the_spaces_around_them() {
    let written = serialize_rich_text(&[RichBlock::Paragraph {
        spans: vec![
            span("hello ", RichMarks { bold: Some(true), ..Default::default() }),
            span("world", RichMarks::default()),
        ],
    }]);
    assert_eq!(written, "**hello** world");
}

/// ts: the plain words drop every mark
#[test]
fn the_plain_words_drop_every_mark() {
    assert_eq!(rich_text_plain("**Plan** for [the site](https://x.co)\n- *one*\n- two"), "Plan for the site\none\ntwo");
}

/// ts: the editor's starting HTML escapes every word and writes only its own tags
#[test]
fn the_editors_starting_html_escapes_every_word_and_writes_only_its_own_tags() {
    let html = rich_text_html("<img src=x onerror=\"alert(1)\"> & **bold** [x](https://e.com/?a=\"b\")\n- item");
    assert!(!html.contains("<img"), "{html}");
    assert!(html.contains("&lt;img"), "{html}");
    assert!(html.contains("<b>bold</b>"), "{html}");
    assert!(html.contains("<ul><li>item</li></ul>"), "{html}");
    let tag_re = Regex::new(r"</?([a-z]+)").unwrap();
    let tags: BTreeSet<&str> = tag_re.captures_iter(&html).map(|c| c.get(1).unwrap().as_str()).collect();
    assert_eq!(tags.into_iter().collect::<Vec<_>>(), vec!["a", "b", "div", "li", "ul"]);
    assert_eq!(rich_text_html("a\n\nb"), "<div>a</div><div><br></div><div>b</div>");
}

/// ts: a mark that starts inside another one writes back to the same runs
#[test]
fn a_mark_that_starts_inside_another_one_writes_back_to_the_same_runs() {
    let blocks = vec![RichBlock::Paragraph {
        spans: vec![
            span("ab", RichMarks { bold: Some(true), ..Default::default() }),
            span("cd", RichMarks { bold: Some(true), italic: Some(true), ..Default::default() }),
            span("ef", RichMarks { italic: Some(true), ..Default::default() }),
            span("gh", RichMarks { underline: Some(true), italic: Some(true), ..Default::default() }),
        ],
    }];
    assert_eq!(parse_rich_text(&serialize_rich_text(&blocks)), blocks);
}

/// ts: any run of marked words, special characters included, survives writing and reading
#[test]
fn any_run_of_marked_words_special_characters_included_survives_round_trip() {
    let mut seed: u64 = 7;
    let mut random = || -> f64 {
        seed = (seed * 1_103_515_245 + 12345) % 2_147_483_648;
        seed as f64 / 2_147_483_648.0
    };
    let alphabet = ["a", "b", "c", "*", "_", "[", "]", "(", ")", "<", ">", "\\", "u", "1", "."];
    let links = ["https://example.com/a", "https://example.com/b"];
    for _ in 0..400 {
        let mut spans: Vec<RichSpan> = Vec::new();
        let count = 1 + (random() * 5.0).floor() as usize;
        for _ in 0..count {
            let mut text = String::new();
            let length = 1 + (random() * 4.0).floor() as usize;
            for _ in 0..length {
                text.push_str(alphabet[(random() * alphabet.len() as f64).floor() as usize]);
            }
            let marks = RichMarks {
                bold: (random() < 0.4).then_some(true),
                italic: (random() < 0.4).then_some(true),
                underline: (random() < 0.3).then_some(true),
                href: (random() < 0.2).then(|| links[(random() * links.len() as f64).floor() as usize].to_owned()),
            };
            if let Some(last) = spans.last_mut()
                && last.marks == marks
            {
                last.text.push_str(&text);
            } else {
                spans.push(RichSpan { text, marks });
            }
        }
        let blocks = vec![RichBlock::Paragraph { spans }];
        let written = serialize_rich_text(&blocks);
        assert_eq!(parse_rich_text(&written), blocks, "{written}");
    }
}

// rust-only: escaped multibyte UTF-8 characters inside bold/italic runs do not panic and match TS output
#[test]
fn escaped_multibyte_characters_in_emphasis_match_ts() {
    assert_eq!(rich_text_html("**a\\é b**"), "<div><b>a\\é b</b></div>");
    assert_eq!(serialize_rich_text(&parse_rich_text("**a\\é b**")), "**a\\\\é b**");

    assert_eq!(rich_text_html("*\\é*"), "<div><i>\\é</i></div>");
    assert_eq!(serialize_rich_text(&parse_rich_text("*\\é*")), "*\\\\é*");

    assert_eq!(rich_text_html("**\\😀**"), "<div><b>\\😀</b></div>");
    assert_eq!(serialize_rich_text(&parse_rich_text("**\\😀**")), "**\\\\😀**");
}

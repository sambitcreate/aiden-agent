//! port-of: renderer/components/markdown-math.test.tsx
//!
//! The engine's own rules run here; the three typesetting cases that ask for view-level
//! behaviour are ported through the transcript view in
//! `features/transcript/tests/parity/markdown_math.rs` (`ChatMarkdown::math`).

use aiden_markdown::math::{MathTypesetter, TYPESET_FORMULA_CACHE_LIMIT, content_may_contain_math};

use crate::support::{Doc, mount, texts};

/// ts: messages without math delimiters never use the math plugins
#[test]
fn messages_without_math_delimiters_never_use_the_math_plugins() {
    let h = mount(Doc { source: "| a | b |\n| - | - |\n| 1 | 2 |\n\nCosts 5 USD.".into(), ..Doc::default() });
    let all = texts(&h);
    assert!(h.all_by_role("table").len() == 1 || h.all_by_role("grid").len() == 1, "renders a table");
    assert!(all.iter().any(|t| t.contains("Costs 5 USD.")), "prose stays prose");
}

/// ts: ordinary chat Markdown requires image consent while links retain their targets
#[test]
fn ordinary_chat_markdown_requires_image_consent_while_links_retain_their_targets() {
    let mut h = mount(Doc {
        source: "![chart](https://example.test/chart.png) [docs](https://example.test/docs)".into(),
        ..Doc::default()
    });
    assert!(h.all_by_role("image").is_empty(), "nothing is drawn or fetched");
    assert!(h.by_role("button", "Load image").is_some());
    let link = h.all_by_role("link").into_iter().find(|n| n.name() == Some("docs")).expect("the docs link");
    h.click_node(&link);
    assert_eq!(h.state().events, vec![aiden_markdown::MarkdownEvent::OpenLink("https://example.test/docs".into())]);
}

/// An engine that never loaded leaves formulas as typed, and `render_content` is a no-op.
#[test]
fn an_unloaded_engine_leaves_formulas_as_typed() {
    let h = mount(Doc { source: "Euler: $e^{i\\pi} + 1 = 0$\n\n$$\n\\int_0^1 x\\,dx\n$$\n".into(), ..Doc::default() });
    let all = texts(&h).join("\n");
    assert!(all.contains("e^{i\\pi} + 1 = 0"), "{all}");
    // CommonMark drops the backslash of `\,`, as remark does before KaTeX loads.
    assert!(all.contains("\\int_0^1 x,dx"), "{all}");

    let mut engine = MathTypesetter::new();
    assert_eq!(engine.render_content("Euler: $e^{i\\pi}$", false), "Euler: $e^{i\\pi}$");
    assert!(engine.typeset_document("Euler: $e^{i\\pi}$", false).is_none());
    assert!(!content_may_contain_math("no formulas here"));
}

/// A loaded engine replaces the whole delimited formula, display delimiters included.
#[test]
fn a_loaded_engine_replaces_display_delimiters_too() {
    let mut engine = MathTypesetter::new();
    engine.load();
    let rendered = engine.render_content("Euler: $e^{i\\pi}$\n\n$$\n\\int_0^1 x\\,dx\n$$", false);
    assert!(!rendered.contains('$'), "{rendered}");
    assert!(rendered.contains('π'), "{rendered}");
    assert!(rendered.contains('∫'), "{rendered}");

    // The cache holds each formula once and a re-parse typesets nothing.
    assert_eq!(engine.typeset_calls(), 2);
    engine.render_content("Euler: $e^{i\\pi}$\n\n$$\n\\int_0^1 x\\,dx\n$$", false);
    assert_eq!(engine.typeset_calls(), 2);
    assert_eq!(TYPESET_FORMULA_CACHE_LIMIT, 500);
}

/// Code is never math: `$` in a fenced block or an inline code span stays as typed (remark-math
/// never reads inside code), while the prose formula beside it still typesets.
#[test]
fn a_loaded_engine_leaves_dollars_in_code_as_typed() {
    let mut engine = MathTypesetter::new();
    engine.load();
    let source = "Run `echo $HOME $PATH` then $\\pi$.\n\n```sh\nexport A=$HOME B=$PATH\n```\n\n~~~\n$$\\alpha$$\n~~~\n";
    let rendered = engine.render_content(source, false);
    assert!(rendered.contains("`echo $HOME $PATH`"), "inline code keeps its dollars: {rendered}");
    assert!(rendered.contains("export A=$HOME B=$PATH"), "a fenced block keeps its dollars: {rendered}");
    assert!(rendered.contains("$$\\alpha$$"), "a tilde fence keeps its formula as typed: {rendered}");
    assert!(rendered.contains('π') && !rendered.contains("$\\pi$"), "the prose formula typesets: {rendered}");
    assert_eq!(engine.typeset_calls(), 1, "only the prose formula typesets");

    // A streaming reply's open fence is code to the end too.
    let open = engine.render_content("```sh\necho $A $B", true);
    assert_eq!(open, "```sh\necho $A $B");
}

/// Typeset output reads as typeset: Markdown punctuation inside a formula never becomes a link,
/// emphasis or an image (KaTeX output is never re-read as Markdown).
#[test]
fn a_typeset_formula_is_never_re_read_as_markdown() {
    let mut engine = MathTypesetter::new();
    engine.load();
    let mut h = mount(Doc { source: "Inline $[x](https://example.test/x) a*b*c$ end".into(), ..Doc::default() });
    // Unloaded: the view renders the text as typed Markdown (a link), as TS does before KaTeX.
    assert_eq!(h.all_by_role("link").len(), 1);
    h = mount(Doc {
        source: engine.render_content("Inline $[x](https://example.test/x) a*b*c$ end", false),
        ..Doc::default()
    });
    assert!(h.all_by_role("link").is_empty(), "a formula is never a link");
    let all = texts(&h).join("\n");
    assert!(all.contains("[x](https://example.test/x) a*b*c"), "the formula reads as typeset: {all}");
}

/// `\[` and `\(` are CommonMark escapes, as remark-math leaves them: Rune Markdown's own bracket
/// math never draws them. Code keeps every character.
#[test]
fn bracket_escapes_stay_text_and_code_keeps_them() {
    let h = mount(Doc {
        source:
            "Set \\[a + b\\] and \\(c\\).\n\n\\[\nd + e\n\\]\n\nRun `\\[ -f x \\] $$`.\n\n```sh\necho \\[ $$ \\]\n```\n"
                .into(),
        ..Doc::default()
    });
    let all = texts(&h).join("\n");
    assert!(all.contains("Set [a + b] and (c)."), "{all}");
    assert!(all.contains("[ d + e ]"), "{all}");
    assert!(all.contains("\\[ -f x \\] $$"), "{all}");
    assert!(all.contains("echo \\[ $$ \\]"), "{all}");
    assert!(!all.to_lowercase().contains("math"), "no kit math block: {all}");
}

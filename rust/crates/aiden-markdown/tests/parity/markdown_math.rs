//! port-of: renderer/components/markdown-math.test.tsx
//!
//! What a reply's formulas look like in the chat Markdown. The cases about a reply that is read
//! again are ported through the transcript in `features/transcript/tests/parity/markdown_math.rs`.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use aiden_markdown::MarkdownEvent;
use aiden_markdown::math::{Client, content_may_contain_math};
use aiden_rune_test::Harness;

use crate::support::{Doc, mount, texts};

/// The kit forgets its pictures once no window is left; the app's is there throughout.
static WINDOW: LazyLock<Client> = LazyLock::new(Client::default);

/// TeX that is long as source and one letter wide when typeset, so that a paragraph with it gets
/// shorter once it is.
fn padded(tex: &str) -> String {
    format!("{}{tex}", "\\mathrm{}".repeat(20))
}

/// Redraws `h` whenever formulas were typeset, as the app's poll does, until `done`.
fn wait_for(h: &mut Harness<Doc>, what: &str, done: impl Fn(&Harness<Doc>) -> bool) {
    LazyLock::force(&WINDOW);
    let client = Client::default();
    let (wake, woken) = std::sync::mpsc::channel();
    client.set_waker(Arc::new(move || wake.send(()).unwrap_or_default()));
    let mut rounds = 0;
    h.update(|_, _| {});
    while !done(h) {
        rounds += 1;
        assert!(rounds < 12_000, "{what}: {:?}", shown(h));
        woken.recv_timeout(Duration::from_millis(5)).unwrap_or_default();
        if client.changed() {
            h.update(|_, _| {});
            h.settle();
        }
    }
}

/// Each text with its height.
fn shown(h: &Harness<Doc>) -> Vec<(String, f32)> {
    h.elements().into_iter().filter_map(|e| Some((e.text?, e.rect[3]))).collect()
}

fn doc(source: &str) -> Harness<Doc> {
    mount(Doc { source: source.to_owned(), ..Doc::default() })
}

/// The TeX of the typeset display formulas.
fn displayed(h: &Harness<Doc>) -> Vec<String> {
    h.all_by_role("img").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn height_of(h: &Harness<Doc>, text: &str) -> f32 {
    let drawn = h.elements().into_iter().find(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.contains(text)));
    drawn.unwrap_or_else(|| panic!("{text:?} is drawn: {:?}", texts(h))).rect[3]
}

/// Whether the paragraph with `text` is one line: its padded formulas are typeset.
fn one_line(h: &Harness<Doc>, text: &str) -> bool {
    height_of(h, text) < 34.0
}

/// ts: messages without math delimiters never use the math plugins
#[test]
fn messages_without_math_delimiters_never_use_the_math_plugins() {
    let h = doc("| a | b |\n| - | - |\n| 1 | 2 |\n\nCosts 5 USD.\n\n```math\nx^2\n```\n\n```latex\ny^2\n```");
    let all = texts(&h);
    assert!(h.all_by_role("table").len() == 1 || h.all_by_role("grid").len() == 1, "renders a table");
    assert!(all.iter().any(|t| t.contains("Costs 5 USD.")), "prose stays prose");
    assert!(!content_may_contain_math("no formulas here"));
    // Without a `$` in the message even a math fence is code, with its Copy button.
    assert!(displayed(&h).is_empty());
    assert_eq!(h.all_by_role("button").iter().filter(|b| b.name() == Some("Copy code")).count(), 2);
}

/// ts: ordinary chat Markdown requires image consent while links retain their targets
#[test]
fn ordinary_chat_markdown_requires_image_consent_while_links_retain_their_targets() {
    let mut h = doc("![chart](https://example.test/chart.png) [docs](https://example.test/docs)");
    assert!(h.all_by_role("image").is_empty(), "nothing is drawn or fetched");
    assert!(h.by_role("button", "Load image").is_some());
    let link = h.all_by_role("link").into_iter().find(|n| n.name() == Some("docs")).expect("the docs link");
    h.click_node(&link);
    assert_eq!(h.state().events, vec![MarkdownEvent::OpenLink("https://example.test/docs".into())]);
}

/// Real typesetting, not letters exchanged for signs: `\left`, `\neq` and `\frac` are whole
/// commands. The text under an inline formula stays its source, for copying and searching.
#[test]
fn formulas_are_typeset() {
    let inline = format!("Then ${}$ holds.", padded("\\left(\\frac{a}{b}\\right) \\neq x^2"));
    let mut h = doc(&format!("{inline}\n\n$$\n\\left(\\frac{{a}}{{b}}\\right) \\neq x^2\n$$"));
    wait_for(&mut h, "both are typeset", |h| displayed(h).len() == 1 && height_of(h, "holds.") < 60.0);
    assert_eq!(displayed(&h), ["\\left(\\frac{a}{b}\\right) \\neq x^2"]);
    assert_eq!(texts(&h), [inline], "a display formula's source is only its name");
}

/// A formula that can't be typeset shows its source.
#[test]
fn a_formula_that_cannot_be_typeset_shows_its_source() {
    let mut h = doc("$$\n\\nosuchcommand{x}\n$$\n\n$$\nz_{fine}\n$$");
    wait_for(&mut h, "the good one is typeset", |h| displayed(h) == ["z_{fine}"]);
    assert_eq!(texts(&h), ["\\nosuchcommand{x}"]);
}

/// Every way a model writes a display formula is one: TeX beside the `$$`, blank lines, a quote,
/// a list, and a `math` fence in a message that has a `$`. A `latex` fence is code.
#[test]
fn display_formulas_are_read_as_written() {
    let mut h = doc(concat!(
        "$$\\begin{aligned}\na &= b \\\\\nc &= d\n\\end{aligned}$$\n\n",
        "$$\ne_1\n\n+ e_2\n$$\n\n> $$\n> f_3\n> $$\n\n- one\n  $$\n  g_4\n  $$\n\n",
        "```math\nh_5\n```\n\n```latex\ni_6\n```\n\nafter"
    ));
    wait_for(&mut h, "five formulas", |h| displayed(h).len() == 5);
    let tex: Vec<String> = displayed(&h).iter().map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(tex, ["\\begin{aligned} a &= b \\\\ c &= d \\end{aligned}", "e_1 + e_2", "f_3", "g_4", "h_5"]);
    let all = texts(&h);
    assert!(all.iter().any(|t| t.contains("i_6")) && all.iter().any(|t| t == "after"), "{all:?}");
    assert!(!all.iter().any(|t| t.contains('$')), "{all:?}");
}

/// A formula wider than the reply scrolls sideways on its own; one that fits is centred.
#[test]
fn a_long_display_formula_scrolls_on_its_own() {
    let long = (0..30).map(|i| format!("a_{{{i}}}")).collect::<Vec<_>>().join(" + ");
    let mut h = doc(&format!("$$\n{long}\n$$\n\n$$\nx\n$$"));
    wait_for(&mut h, "both are typeset", |h| displayed(h).len() == 2);
    // The first frame that has them is right already: nothing waits for a second layout.
    let boxes: Vec<[f32; 4]> = h.all_by_role("img").iter().map(|n| n.info.rect).collect();
    let column = h.by_key("md").expect("the document").info.rect;
    assert!(boxes[0][2] > column[2], "{boxes:?} in {column:?}");
    let scroller = h.elements().into_iter().find(|e| e.path.ends_with("/scroll")).expect("the long one's scroller");
    assert!((scroller.rect[2] - column[2]).abs() < 1.0, "{:?} in {column:?}", scroller.rect);
    let centre = |r: [f32; 4]| r[0] + r[2] / 2.0;
    assert!((centre(boxes[1]) - centre(column)).abs() < 1.0, "{boxes:?} in {column:?}");

    let (x, y) = (centre(column), boxes[0][1] + boxes[0][3] / 2.0);
    h.rt.pointer_move(x, y);
    h.rt.wheel_xy(x, y, -200.0, 0.0);
    h.settle();
    let moved = h.all_by_role("img")[0].info.rect;
    assert!(moved[0] < boxes[0][0] - 50.0, "{moved:?} was {:?}", boxes[0]);
}

/// While a reply arrives, a formula shows its source until it is closed: a display one as text of
/// its own, never as the lists and headings its lines look like.
#[test]
fn a_formula_that_is_still_arriving_shows_its_source() {
    let open = format!("So ${}$ and\n\n$$\n- a\n# b", padded("k"));
    let mut h = mount(Doc { source: open, streaming: true, ..Doc::default() });
    wait_for(&mut h, "the closed one is typeset", |h| one_line(h, "So "));
    let all = texts(&h);
    assert!(all.iter().any(|t| t == "- a\n# b"), "{all:?}");
    assert!(h.all_by_role("heading").is_empty() && !all.iter().any(|t| t.contains("$$")), "{all:?}");

    h.update(|s, _| s.source.push_str("\n$$\n\nDone."));
    wait_for(&mut h, "and then the display one", |h| {
        displayed(h) == ["- a\n# b"] || !texts(h).iter().any(|t| t.contains("# b"))
    });
    assert!(texts(&h).iter().any(|t| t == "Done."));
}

/// Code is never math, and neither are prices.
#[test]
fn dollars_in_code_and_prices_stay_as_typed() {
    let long = padded("p");
    let mut h = doc(&format!(
        "Run `echo $HOME $PATH`, then pay $5 and $10.\n\nBut ${long}$ is.\n\n```sh\nexport A=$HOME B=$PATH\n```\n\n~~~\n$$\n\\alpha\n$$\n~~~\n"
    ));
    wait_for(&mut h, "the formula is typeset", |h| one_line(h, "But "));
    let all = texts(&h).join("\n");
    assert!(all.contains("echo $HOME $PATH"), "{all}");
    assert!(all.contains("then pay $5 and $10."), "{all}");
    assert!(all.contains("export A=$HOME B=$PATH") && all.contains("$$\n\\alpha\n$$"), "{all}");
    assert!(displayed(&h).is_empty());
}

/// TeX is never read as Markdown.
#[test]
fn a_formula_is_never_read_as_markdown() {
    let mut h = doc(&format!("Inline ${}$ end", padded("[x](https://example.test/x) a*b*c")));
    wait_for(&mut h, "it is typeset", |h| one_line(h, " end"));
    assert!(h.all_by_role("link").is_empty(), "a formula is never a link");
    let all = texts(&h).join("\n");
    assert!(all.contains("[x] (https://example.test/x) a*b*c$ end"), "{all}");
}

/// The buttons of a code block after a formula are its own: a formula has no Copy or Preview.
#[test]
fn code_blocks_after_a_formula_keep_their_own_actions() {
    let mut h = doc("$$\nq_1\n$$\n\n```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>\n```\n\n```sh\nls\n```");
    wait_for(&mut h, "it is typeset", |h| displayed(h).len() == 1);
    let copies: Vec<_> = h.all_by_role("button").into_iter().filter(|b| b.name() == Some("Copy code")).collect();
    assert_eq!(copies.len(), 2);
    for button in &copies {
        h.click_node(button);
    }
    let blocks: Vec<(usize, String)> = h
        .state()
        .events
        .iter()
        .filter_map(|e| match e {
            MarkdownEvent::Copy { block, text } => Some((*block, text.trim_end().to_owned())),
            _ => None,
        })
        .collect();
    assert_eq!(
        blocks.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>(),
        ["<svg xmlns=\"http://www.w3.org/2000/svg\"/>", "ls"]
    );
    assert_ne!(blocks[0].0, blocks[1].0);
}

/// `\[` and `\(` are CommonMark escapes, as remark-math leaves them: Rune Markdown's own bracket
/// math never draws them. Code keeps every character.
#[test]
fn bracket_escapes_stay_text_and_code_keeps_them() {
    let h = doc(
        "Set \\[a + b\\] and \\(c\\).\n\n\\[\nd + e\n\\]\n\nRun `\\[ -f x \\] $$`.\n\n```sh\necho \\[ $$ \\]\n```\n",
    );
    let all = texts(&h).join("\n");
    assert!(all.contains("Set [a + b] and (c)."), "{all}");
    assert!(all.contains("[ d + e ]"), "{all}");
    assert!(all.contains("\\[ -f x \\] $$"), "{all}");
    assert!(all.contains("echo \\[ $$ \\]"), "{all}");
    assert!(displayed(&h).is_empty() && !all.to_lowercase().contains("math"), "no kit math block: {all}");
}

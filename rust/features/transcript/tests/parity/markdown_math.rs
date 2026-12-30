//! port-of: renderer/components/markdown-math.test.tsx
//!
//! Formulas in the transcript. A settled row keeps what it built, so these fail when a row doesn't
//! hear that its formulas were typeset. KaTeX's cache and its count of renders are the kit's here:
//! what shows of them is that a formula typeset once is there in the first frame that has it.
//! "mutating HAST nodes returned by cachedRehypeMath …" guards a JavaScript object that has no
//! counterpart: the kit hands out finished pictures.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use aiden_feature_transcript::fakes::FakeHost;
use aiden_markdown::math::Client;
use aiden_transcript_core::effects::TranscriptEffect;
use serde_json::json;

use crate::selection_quote::{chat, choose, open_menu_at, select};
use crate::support::{H, all_text, change, mount, wait};

/// The kit forgets its pictures once no window is left; the app's is there throughout.
static WINDOW: LazyLock<Client> = LazyLock::new(Client::default);

/// TeX that is long as source and short when typeset, so that a paragraph with it gets shorter
/// once it is.
fn padded(tex: &str) -> String {
    format!("{}{tex}", "\\mathrm{}".repeat(40))
}

fn assistant(id: &str, content: &str) -> serde_json::Value {
    json!({ "id": id, "role": "assistant", "content": content, "createdAt": 1 })
}

fn host(messages: serde_json::Value) -> FakeHost {
    let mut host = FakeHost::new("math-chat", FakeHost::messages(messages));
    host.reduced = true;
    host
}

/// Lets time pass and redraws `h` whenever formulas were typeset, as the app's poll does, until
/// `done`.
fn wait_for(h: &mut H, what: &str, done: impl Fn(&H) -> bool) {
    LazyLock::force(&WINDOW);
    let client = Client::default();
    let (wake, woken) = std::sync::mpsc::channel();
    client.set_waker(Arc::new(move || wake.send(()).unwrap_or_default()));
    let mut rounds = 0;
    change(h, |_| {});
    while !done(h) {
        rounds += 1;
        assert!(rounds < 12_000, "{what}: {}", all_text(h));
        woken.recv_timeout(Duration::from_millis(5)).unwrap_or_default();
        wait(h, 16.0);
        if client.changed() {
            change(h, |_| {});
        }
    }
}

/// The TeX of the typeset display formulas.
fn displayed(h: &H) -> Vec<String> {
    h.all_by_role("img").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

/// Whether the paragraph with `text` is one line: its padded formulas are typeset.
fn one_line(h: &H, text: &str) -> bool {
    let drawn = h.elements().into_iter().find(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.contains(text)));
    drawn.unwrap_or_else(|| panic!("{text:?} is drawn: {}", all_text(h))).rect[3] < 34.0
}

/// ts: math renders as typed until KaTeX loads, then as KaTeX markup
#[test]
fn math_renders_as_typed_until_katex_loads_then_as_katex_markup() {
    let inline = padded("e^{i\\pi} + 1 = 0");
    let math = format!("Euler: ${inline}$ and\n\n$$\n\\int_0^1 x\\,dx\n$$");
    // The engine takes formulas in turn: with these before them, the two can't be ready at once.
    let earlier: Vec<String> = (0..150).map(|i| format!("$$\n\\frac{{{i}}}{{\\sqrt{{x_{{{i}}}}}}}\n$$")).collect();
    let _busy = mount(host(json!([assistant("earlier", &earlier.join("\n\n"))])));
    let mut h =
        mount(host(json!([assistant("math", &math), assistant("plain", "A long reply with **no** formulas.")])));

    // The first frame has nothing typeset yet: the TeX is there to read.
    let before = all_text(&h);
    assert!(before.contains("e^{i\\pi} + 1 = 0") && before.contains("\\int_0^1 x\\,dx"), "{before}");
    assert!(displayed(&h).is_empty() && !one_line(&h, "Euler"));

    // The rows on screen follow once the formulas are ready.
    wait_for(&mut h, "both formulas are typeset", |h| displayed(h).len() == 1 && one_line(h, "Euler"));
    assert_eq!(displayed(&h), ["\\int_0^1 x\\,dx"]);
    let after = all_text(&h);
    assert!(!after.contains("$$") && !after.contains("\\int"), "{after}");
    assert!(after.contains("A long reply with"), "the plain reply still shows: {after}");
}

/// ts: a re-parsed reply typesets only the formulas it has not typeset before
#[test]
fn a_re_parsed_reply_typesets_only_the_formulas_it_has_not_typeset_before() {
    let first = format!("Area: ${}$\n\n$$\n\\sum_{{k=1}}^{{n}} k_{{cache}}\n$$", padded("\\pi r^{2}_{cache}"));
    let mut h = mount(host(json!([assistant("m1", &first)])));
    let settled = |h: &H| one_line(h, "Area") && displayed(h).contains(&"\\sum_{k=1}^{n} k_{cache}".to_owned());
    wait_for(&mut h, "the first two", settled);
    let first_rendered = all_text(&h);

    // The reply grows by a formula: the two it had never go back to their source.
    let grown = format!("{first}\n\n$$\n\\sqrt{{2}}_{{cache}}\n$$");
    change(&mut h, |s| s.snapshot.messages[0].content = grown.into());
    h.settle();
    assert!(settled(&h), "typeset formulas show at once: {}", all_text(&h));
    wait_for(&mut h, "the new one", |h| displayed(h).len() == 2);

    // Back to the first text: reused formulas render exactly like freshly typeset ones.
    change(&mut h, |s| s.snapshot.messages[0].content = first.into());
    h.settle();
    assert!(settled(&h));
    assert_eq!(all_text(&h), first_rendered);
}

/// ts: a streaming formula that is still being written does not evict settled formulas
#[test]
fn a_streaming_formula_that_is_still_being_written_does_not_evict_settled_formulas() {
    let settled = format!("Settled: ${}$", padded("\\alpha_{kept}"));
    let mut h = mount(host(json!([assistant("settled", &settled)])));
    wait_for(&mut h, "the settled one", |h| one_line(h, "Settled"));

    // A `$$` block that is still open shows its source without the `$$`, and is no formula yet:
    // however long it streams, it takes no room among the typeset ones.
    for release in 0..=500 {
        change(&mut h, |s| s.snapshot.streaming_text = Some(format!("Working\n\n$$\nx^{{{release}}}")));
    }
    let shown = all_text(&h);
    assert!(shown.contains("x^{500}") && !shown.contains("$$"), "{shown}");
    assert!(displayed(&h).is_empty());

    change(&mut h, |s| s.snapshot.streaming_text = Some("Working\n\n$$\nx^{500}\n$$\n\nDone".to_owned()));
    wait_for(&mut h, "the streamed one, closed", |h| displayed(h) == ["x^{500}"]);

    change(&mut h, |s| s.snapshot.streaming_text = None);
    h.settle();
    assert!(one_line(&h, "Settled"), "the settled formula is still typeset, at once");
}

/// A derivation is too large for one picture at the usual sharpness; the engine then draws it at a
/// lower one, up to a size no reply reaches.
#[test]
fn a_long_derivation_is_typeset_like_a_short_one() {
    let line = "\\frac{d}{dx}\\left(\\frac{x^2+1}{\\sqrt{x^2+1}}\\right) &= \\frac{2x\\sqrt{x^2+1} - x}{x^2+1} && \\text{(quotient rule and chain rule)}";
    let derivation =
        |lines: usize| format!("\\begin{{aligned}}\n{}\n\\end{{aligned}}", vec![line; lines].join(" \\\\\n"));
    let all = [4, 8, 12].map(derivation);
    let reply = all.iter().map(|tex| format!("$$\n{tex}\n$$")).collect::<Vec<_>>().join("\n\n");
    let mut h = mount(host(json!([assistant("long", &reply)])));
    wait_for(&mut h, "all three are typeset", |h| displayed(h) == all);
    let height =
        |h: &H, tex: &str| h.all_by_role("img").iter().find(|n| n.name() == Some(tex)).expect("drawn").info.rect[3];
    let (short, long) = (height(&h, &all[0]), height(&h, &all[2]));
    assert!((long / short - 3.0).abs() < 0.1, "as large as the short one, line for line: {short} {long}");
    assert!(!all_text(&h).contains("\\frac"), "{}", all_text(&h));
}

/// `H$_2$O` and `3.5$\times$10$^{6}$`: remark-math has no rule about what stands beside a `$`.
#[test]
fn a_formula_beside_a_letter_or_a_digit_is_typeset_and_copied_as_written() {
    let reply = &format!("Water is H${}$O, 3.5${}$10 of it.", padded("_2"), padded("\\times"));
    let mut h = chat(reply);
    wait_for(&mut h, "both are typeset", |h| one_line(h, "Water is"));
    assert!(!all_text(&h).contains("&#"), "{}", all_text(&h));
    select(&mut h, reply);
    open_menu_at(&mut h, reply);
    choose(&mut h, "Copy");
    assert!(h.state().effects.contains(&TranscriptEffect::CopyText(reply.to_owned())), "{:?}", h.state().effects);
}

/// What a person copies out of a reply is the formula's TeX with its `$`, as the model wrote it.
#[test]
fn copying_a_typeset_formula_copies_its_source() {
    let reply = &format!("Euler wrote ${}$ here.", padded("e^{i\\pi} + 1 = 0"));
    let mut h = chat(reply);
    wait_for(&mut h, "it is typeset", |h| one_line(h, "Euler wrote"));
    select(&mut h, reply);
    open_menu_at(&mut h, reply);
    choose(&mut h, "Copy");
    assert!(h.state().effects.contains(&TranscriptEffect::CopyText(reply.to_owned())), "{:?}", h.state().effects);
}

/// `<Math>` in a visual, inline and `display`.
#[test]
fn a_visuals_math_is_typeset() {
    let math = |k: &str, props: serde_json::Value, tex: &str| json!({ "t": "Math", "k": k, "p": props, "c": [{ "t": "#text", "k": format!("{k}.0"), "s": tex }] });
    let visual = json!({
        "version": 1, "kind": "ui", "id": "ui-math", "toolCallId": "call-ui", "title": "Formulas", "catalogVersion": 1,
        "tree": { "t": "Visual", "k": "0", "c": [
            math("0.0", json!({}), &padded("v_{inline}")),
            math("0.1", json!({ "display": { "op": "lit", "v": true } }), "\\frac{v}{2}")
        ] },
        "fallbackText": "Formulas"
    });
    let mut message = assistant("m1", "Here:");
    message["uiVisuals"] = json!([visual]);
    let mut h = mount(host(json!([message])));
    wait_for(&mut h, "both are typeset", |h| displayed(h) == ["\\frac{v}{2}"] && one_line(h, "v_{inline}"));
}

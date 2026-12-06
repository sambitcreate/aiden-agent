//! port-of: renderer/components/markdown-math.test.tsx
//!
//! The transcript's Markdown renders through [`FakeHost`]'s shared [`MathTypesetter`] exactly as
//! the app's `markdown_math` engine: unloaded formulas show as typed, a loaded engine typesets
//! every formula in the document, and the transcript's re-render reuses the engine's cache.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_markdown::math::TYPESET_FORMULA_CACHE_LIMIT;
use serde_json::json;

use crate::support::{all_text, change, mount};

const MATH: &str = "Euler: $e^{i\\pi} + 1 = 0$ and\n\n$$\n\\int_0^1 x\\,dx\n$$";
const PLAIN: &str = "A long reply with **no** formulas.";

/// ts: math renders as typed until KaTeX loads, then as KaTeX markup
#[test]
fn math_renders_as_typed_until_katex_loads_then_as_katex_markup() {
    let mut host = FakeHost::new(
        "math-chat",
        FakeHost::messages(json!([
            { "id": "math", "role": "assistant", "content": MATH, "createdAt": 1 },
            { "id": "plain", "role": "assistant", "content": PLAIN, "createdAt": 2 }
        ])),
    );
    host.reduced = true;
    let mut h = mount(host);

    // Before the engine loads: the TeX source stays readable as typed; nothing typesets.
    let before = all_text(&h);
    assert!(before.contains("e^{i\\pi} + 1 = 0"), "TeX source stays readable while loading: {before}");
    assert_eq!(h.state().math_typeset_calls(), 0, "nothing typesets before the engine loads");

    // The mounted messages typeset once the engine lands.
    change(&mut h, |s| {
        assert!(s.load_math(), "the first load transitions from unloaded to loaded");
        assert!(!s.load_math(), "a later load is a no-op");
    });
    let after = all_text(&h);
    assert!(!after.contains("e^{i\\pi}"), "the inline formula is no longer TeX: {after}");
    assert!(after.contains('π'), "the inline formula typesets: {after}");
    assert!(!after.contains("$$"), "the display delimiters are gone: {after}");
    assert!(after.contains('∫'), "the display formula typesets: {after}");
    assert!(after.contains("A long reply with"), "the plain reply still shows: {after}");
    assert_eq!(h.state().math_typeset_calls(), 2, "two formulas, two typesets; a plain reply never invokes math");
}

/// ts: a re-parsed reply typesets only the formulas it has not typeset before
#[test]
fn a_re_parsed_reply_typesets_only_the_formulas_it_has_not_typeset_before() {
    let first = "Area: $\\pi r^{2}_{cache}$\n\n$$\n\\sum_{k=1}^{n} k_{cache}\n$$";
    let mut host = FakeHost::new(
        "math-cache",
        FakeHost::messages(json!([
            { "id": "m1", "role": "assistant", "content": first, "createdAt": 1 }
        ])),
    );
    host.reduced = true;
    assert!(host.load_math());
    let mut h = mount(host);
    let first_rendered = all_text(&h);
    assert_eq!(h.state().math_typeset_calls(), 2, "two new formulas, two typesets");

    // The reply grows by one formula: the transcript re-parses the document, the engine hits
    // its cache for the two it already typeset.
    let grown = format!("{first}\n\nAnd $\\sqrt{{2}}_{{cache}}$");
    change(&mut h, |s| {
        s.snapshot.messages[0].content = grown.clone().into();
    });
    let grown_rendered = all_text(&h);
    assert_eq!(h.state().math_typeset_calls(), 3, "the next release typesets only the new formula");
    assert_eq!(grown_rendered.matches('π').count(), 1, "every formula still shows: {grown_rendered}");
    assert!(grown_rendered.contains('∫') || grown_rendered.contains('∑'), "{grown_rendered}");
    assert!(grown_rendered.contains('√'), "the new formula shows: {grown_rendered}");

    // Back to the first text: reused formulas render exactly like freshly typeset ones.
    change(&mut h, |s| {
        s.snapshot.messages[0].content = first.to_owned().into();
    });
    assert_eq!(all_text(&h), first_rendered, "reused formulas render exactly like freshly typeset ones");
    assert_eq!(h.state().math_typeset_calls(), 3);
}

/// ts: a streaming formula that is still being written does not evict settled formulas
#[test]
fn a_streaming_formula_that_is_still_being_written_does_not_evict_settled_formulas() {
    let settled = "Settled: $\\alpha_{kept}$";
    let mut host = FakeHost::new(
        "math-stream",
        FakeHost::messages(json!([
            { "id": "settled", "role": "assistant", "content": settled, "createdAt": 1 }
        ])),
    );
    host.reduced = true;
    assert!(host.load_math());
    let mut h = mount(host);
    assert_eq!(h.state().math_typeset_calls(), 1, "the settled formula typeset once");
    let settled_rendered = all_text(&h);
    assert!(settled_rendered.contains('α'), "the settled formula shows: {settled_rendered}");

    // Each release of an open `$$` block is a new partial formula; every one still shows,
    // uncached, so none of them evicts the settled formula.
    for release in 0..=TYPESET_FORMULA_CACHE_LIMIT {
        change(&mut h, |s| {
            s.snapshot.streaming_text = Some(format!("Working\n\n$$\nx^{{{release}}}"));
        });
        if release == 0 {
            let shown = all_text(&h);
            assert!(shown.contains("x^{0}"), "the partial formula shows typeset, without `$$`: {shown}");
            assert!(!shown.contains("$$"), "{shown}");
        }
    }
    let partial_renders = h.state().math_typeset_calls();
    assert_eq!(partial_renders, TYPESET_FORMULA_CACHE_LIMIT + 2, "each partial is its own typeset");

    // The settled reply renders again: still a cache hit, so the count does not move.
    change(&mut h, |s| {
        s.snapshot.streaming_text = None;
    });
    assert!(all_text(&h).contains('α'), "the settled formula still shows");
    assert_eq!(h.state().math_typeset_calls(), partial_renders, "the settled formula is still a cache hit");
}

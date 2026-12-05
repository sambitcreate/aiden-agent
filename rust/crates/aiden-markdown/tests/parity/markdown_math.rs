//! port-of: renderer/components/markdown-math.test.tsx
//!
//! v0.1 has no TeX layout (master plan 8.3): formulas show as typed, the TS presentation before
//! KaTeX loads. The typesetting and formula-cache cases are excluded to v0.2 in the ledger.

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

#[test]
fn formulas_show_as_typed_until_typesetting_ships() {
    let h = mount(Doc { source: "Euler: $e^{i\\pi} + 1 = 0$\n\n$$\n\\int_0^1 x\\,dx\n$$\n".into(), ..Doc::default() });
    let all = texts(&h).join("\n");
    assert!(all.contains("e^{i\\pi} + 1 = 0"), "{all}");
    // CommonMark drops the backslash of `\,`, as remark does before KaTeX loads.
    assert!(all.contains("\\int_0^1 x,dx"), "{all}");
}

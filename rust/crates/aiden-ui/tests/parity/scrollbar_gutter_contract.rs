//! port-of: renderer/lib/scrollbar-gutter-contract.test.ts
//!
//! `scrollbar-gutter: stable` as behaviour: a scroll area's content keeps one width whether or
//! not it overflows.

use aiden_rune_test::Harness;
use aiden_ui::components::shell::{SCROLLBAR_GUTTER, scroll_area};

fn view(rows: &usize, _: &mut rune::Cx<usize>) -> rune::El {
    let content = rune::col()
        .key("content")
        .children((0..*rows).map(|i| rune::el().h(40.0).child(rune::text(format!("Row {i}")))));
    rune::col().size(300.0, 200.0).child(scroll_area("scroller", content))
}

/// ts: global scrolling utilities reserve a stable vertical gutter for every scroll container
#[test]
fn global_scrolling_utilities_reserve_a_stable_vertical_gutter_for_every_scroll_container() {
    let mut h = Harness::mount(2_usize, view, (300.0, 200.0), false);
    let short = h.by_key("content").expect("content").info.rect[2];
    let viewport = h.by_key("scroller").expect("scroller").info.rect[2];
    assert!((viewport - short - SCROLLBAR_GUTTER).abs() <= 0.5, "the gutter is reserved before overflow");
    h.update(|s, _| *s = 40);
    let long = h.by_key("content").expect("content").info.rect[2];
    assert!(h.by_key("scroller").expect("scroller").info.scroll_axes[1], "it scrolls vertically");
    assert!((short - long).abs() <= 0.5, "content width is stable: {short} vs {long}");
}

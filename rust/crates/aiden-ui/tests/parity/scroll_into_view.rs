//! port-of: renderer/lib/scroll-into-view.test.ts
//!
//! The TS test steps a fake `requestAnimationFrame` over a fake scrollport; here a real Rune page
//! lays out, glides and takes the wheel.

use aiden_rune_test::Harness;
use aiden_ui::scroll_into_view::glide_into_view;
use rune::{ScrollSpec, col, el};

const PAGE: &str = "page";
const ROW: &str = "row";
/// A 200 pt page over 1000 pt of content whose 40 pt row starts at 400: centred at 320.
const MIDDLE: f32 = 320.0;

fn view(_: &(), _: &mut rune::Cx<()>) -> rune::El {
    col()
        .key(PAGE)
        .w(300.0)
        .h(200.0)
        .scroll(ScrollSpec::default())
        .child(col().w_full().h(1000.0).child(el().w_full().h(400.0)).child(el().key(ROW).w_full().h(40.0)))
}

fn page() -> Harness<()> {
    Harness::mount((), view, (300.0, 200.0), false)
}

/// How far the page is scrolled.
fn offset(h: &Harness<()>) -> f32 {
    let top = |key: &str| h.by_key(key).expect(key).info.rect[1];
    400.0 - (top(ROW) - top(PAGE))
}

fn glide(h: &mut Harness<()>, reduced: bool) {
    h.update(move |(), tx| glide_into_view(tx, ROW, reduced));
}

fn close(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.75
}

/// ts: glides from where the page is to where the row sits in the middle, then stops
#[test]
fn glides_from_where_the_page_is_to_where_the_row_sits_in_the_middle_then_stops() {
    let mut h = page();
    h.update(|(), tx| tx.scroll_to_instant(PAGE, 0.0, 100.0));
    assert!(close(offset(&h), 100.0), "the page starts at 100, not {}", offset(&h));
    glide(&mut h, false);
    assert!(close(offset(&h), 100.0), "nothing moves before the first frame");

    let mut seen = Vec::new();
    for _ in 0..8 {
        h.advance(1000.0 / 60.0);
        seen.push(offset(&h));
    }
    assert!(seen.windows(2).all(|pair| pair[1] >= pair[0] - 0.01), "it never moves back: {seen:?}");
    let between = seen.iter().filter(|at| **at > 100.5 && **at < MIDDLE - 0.5).count();
    assert!(between > 2, "it passes through the offsets in between: {seen:?}");
    h.advance(1500.0);
    assert!(close(offset(&h), MIDDLE), "it lands centred, not at {}", offset(&h));
    h.advance(500.0);
    assert!(close(offset(&h), MIDDLE), "and stays there");
}

/// ts: stopping it mid-glide leaves the page where something else put it
#[test]
fn stopping_it_mid_glide_leaves_the_page_where_something_else_put_it() {
    let mut h = page();
    glide(&mut h, false);
    h.advance(100.0);
    assert!(offset(&h) > 0.0);
    h.update(|(), tx| tx.scroll_to_instant(PAGE, 0.0, 0.0));
    h.advance(1000.0);
    assert!(close(offset(&h), 0.0), "the glide is gone, not at {}", offset(&h));
}

/// ts: a person scrolling mid-glide takes over
#[test]
fn a_person_scrolling_mid_glide_takes_over() {
    let mut h = page();
    glide(&mut h, false);
    h.advance(60.0);
    let before = offset(&h);
    assert!(before > 0.0 && before < MIDDLE, "mid-glide at {before}");
    assert!(h.wheel(PAGE, 400.0), "the wheel reaches the page");
    h.advance(1500.0);
    assert!(close(offset(&h), 0.0), "the person's scroll to the top holds, not {}", offset(&h));
}

/// ts: without animation, or with the row already in the middle, it lands at once
#[test]
fn without_animation_or_with_the_row_already_in_the_middle_it_lands_at_once() {
    let mut h = page();
    glide(&mut h, true);
    assert!(close(offset(&h), MIDDLE), "reduced motion lands in the same frame, not at {}", offset(&h));

    glide(&mut h, false);
    for _ in 0..10 {
        assert!(close(offset(&h), MIDDLE), "a centred row does not move");
        h.advance(1000.0 / 60.0);
    }
}

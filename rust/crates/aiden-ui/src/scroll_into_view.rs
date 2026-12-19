//! Bringing a row to the middle of its page (`renderer/lib/scroll-into-view.ts`).

use rune::Tx;

/// Scrolls the element keyed `key` to the middle of its scroll viewport, gliding there unless
/// `reduced` is set (`glideIntoView`).
///
/// Rune owns the glide, so nothing is left in flight once something else moves the page: the
/// wheel, a fling or another scroll request takes over where the page is.
pub fn glide_into_view(tx: &mut Tx, key: &str, reduced: bool) {
    if reduced {
        tx.instant();
    }
    tx.scroll_center(key);
}

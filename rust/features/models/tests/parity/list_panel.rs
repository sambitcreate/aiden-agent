//! port-of: renderer/components/model-list-panel.test.tsx
//!
//! What main tests on the list panel beyond the cases of its older `model-picker.test.tsx`, which are
//! in [`crate::model_picker`] and open the same list.

use aiden_feature_models::popover::PICKER_TRIGGER_KEY;

use crate::model_picker::{action_announcement, is_open, open_list, server};

/// ts: changing pageKey clears the prior pin announcement on a fresh showing
#[test]
fn a_fresh_showing_of_the_list_does_not_repeat_what_was_pinned_before() {
    let mut h = open_list(server(&[], &[]));
    h.press("ArrowUp");
    h.press("mod+shift+p");
    assert_eq!(action_announcement(&h), "Pinned Placed Two");
    h.press("Escape");
    assert!(!is_open(&h));
    h.click(PICKER_TRIGGER_KEY);
    assert!(is_open(&h));
    assert_eq!(action_announcement(&h), "");
}

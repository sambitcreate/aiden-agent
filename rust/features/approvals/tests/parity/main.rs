//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod agent_approval_card;
mod assistant;
mod chat_approval_card;
mod classifier_approval;
mod computer_use_access_approval;
mod form_fill_approval;
mod subagent_shell_approval;
mod switch_to_auto;

use aiden_rune_test::Harness;
use rune::runtime::ElementInfo;

/// Whether element `i` lies inside the element keyed `key` (or is it).
fn inside(all: &[ElementInfo], mut i: usize, key: &str) -> bool {
    loop {
        if all[i].key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return true;
        }
        match all[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// Accessible names of the buttons inside `key`, in order.
pub fn button_names<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| all[i].role == "button" && !all[i].inert && inside(&all, i, key))
        .filter_map(|i| all[i].label.clone().or_else(|| all[i].text.clone()))
        .collect()
}

/// Every text shown inside `key`, in order.
pub fn subtree_texts<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    let all = h.elements();
    (0..all.len()).filter(|&i| !all[i].inert && inside(&all, i, key)).filter_map(|i| all[i].text.clone()).collect()
}

/// The accessible names of `key`'s descendants (labels first, then text), as the tree shows them.
pub fn subtree_names<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    let all = h.elements();
    (0..all.len())
        .filter(|&i| !all[i].inert && inside(&all, i, key))
        .filter_map(|i| all[i].label.clone().or_else(|| all[i].text.clone()))
        .collect()
}

/// Whether the card region is named `name`.
pub fn card_named<S>(h: &Harness<S>, name: &str) -> bool {
    h.by_role("region", name).is_some_and(|n| n.key().ends_with(aiden_feature_approvals::CARD_KEY))
}

//! port-of: renderer/lib/onboarding-state.test.ts

use std::collections::HashMap;

use aiden_settings_core::onboarding::*;

#[derive(Default)]
struct Storage(HashMap<String, String>);

impl UiStateStorage for Storage {
    fn get_item(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_item(&mut self, key: &str, value: &str) {
        self.0.insert(key.to_owned(), value.to_owned());
    }
    fn remove_item(&mut self, key: &str) {
        self.0.remove(key);
    }
}

fn storage(initial: Option<&str>) -> Storage {
    let mut s = Storage::default();
    if let Some(v) = initial {
        s.set_item(ONBOARDING_COMPLETE_STORAGE_KEY, v);
    }
    s
}

/// ts: onboarding is shown until its completion marker is set
#[test]
fn shown_until_marker_set() {
    let mut values = storage(None);
    assert!(should_show_onboarding(&values));
    mark_onboarding_complete(&mut values);
    assert!(!should_show_onboarding(&values));
}

/// ts: the compatibility marker can be removed for non-destructive re-entry and restores get started
#[test]
fn marker_can_be_removed() {
    let mut values = storage(Some("true"));
    clear_legacy_onboarding_completion(&mut values);
    assert!(should_show_onboarding(&values));
}

/// ts: only the exact current completion marker skips onboarding
#[test]
fn only_exact_marker_skips() {
    assert!(should_show_onboarding(&storage(Some("false"))));
    assert!(should_show_onboarding(&storage(Some("1"))));
    assert!(!should_show_onboarding(&storage(Some("true"))));
}

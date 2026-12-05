//! port-of: renderer/components/composer-attachments-mounted.test.tsx

use aiden_composer_core::placeholder::BACKGROUND_RESPONSE_READINESS_MESSAGE;
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_composer::fake::FakeComposerHost;
use pretty_assertions::assert_eq;

use super::mount;

/// ts: a blocked Composer shows its readiness message exactly once
#[test]
fn a_blocked_composer_shows_its_readiness_message_exactly_once() {
    for readiness in [BACKGROUND_RESPONSE_READINESS_MESSAGE, "Loading chat…"] {
        let mut host = FakeComposerHost::new();
        host.snap.chat_id = "blocked-chat".to_owned();
        host.snap.ready = false;
        host.snap.readiness_message = Some(readiness.to_owned());
        host.snap.has_messages = true;
        let h = mount(host);
        // Everything a reader or screen reader is offered: visible text plus the placeholder.
        let mut surface: Vec<String> = h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text).collect();
        let input = h.by_key(COMPOSER_INPUT_KEY).expect("the message box");
        let a11y = h.a11y().to_string();
        let placeholder = placeholder_of(&a11y);
        surface.push(placeholder.clone());
        let occurrences = surface.iter().map(|s| s.matches(readiness).count()).sum::<usize>();
        assert_eq!(occurrences, 1, "{readiness} should appear once");
        let status = h.by_key("composer-readiness").expect("the readiness status");
        assert_eq!(status.info.role, "status", "the readiness message stays in the status region");
        assert!(!placeholder.is_empty(), "the message box keeps a placeholder");
        assert_eq!(input.info.role, "textbox");
    }
}

/// The message box's placeholder as AccessKit reports it.
fn placeholder_of(a11y: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(a11y).unwrap_or_default();
    fn walk(v: &serde_json::Value) -> Option<String> {
        if let Some(p) = v.get("placeholder").and_then(|p| p.as_str()) {
            return Some(p.to_owned());
        }
        v.get("children").and_then(|c| c.as_array()).and_then(|c| c.iter().find_map(walk))
    }
    walk(&value).unwrap_or_default()
}

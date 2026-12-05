//! port-of: renderer/lib/composer-attach.test.ts

use aiden_composer_core::attach::{ImageAttachRegistry, ImageReceiver};

fn receiver(chat_id: &str, available: bool) -> ImageReceiver {
    ImageReceiver { chat_id: chat_id.to_owned(), available }
}

/// ts: images reach the single available composer for that chat
#[test]
fn images_reach_the_single_available_composer_for_that_chat() {
    let mut registry = ImageAttachRegistry::default();
    let _a = registry.register(receiver("a", true));
    let b = registry.register(receiver("b", true));
    assert_eq!(registry.deliver("b", 1), Some(b));
}

/// ts: delivery refuses missing, hidden, duplicate, or empty targets
#[test]
fn delivery_refuses_missing_hidden_duplicate_or_empty_targets() {
    let mut registry = ImageAttachRegistry::default();
    assert_eq!(registry.deliver("a", 1), None);
    let hidden = registry.register(receiver("a", false));
    assert_eq!(registry.deliver("a", 1), None);
    registry.unregister(hidden);
    let shown = registry.register(receiver("a", true));
    assert_eq!(registry.deliver("a", 0), None);
    let duplicate = registry.register(receiver("a", true));
    assert_eq!(registry.deliver("a", 1), None);
    registry.unregister(duplicate);
    assert_eq!(registry.deliver("a", 1), Some(shown));
}

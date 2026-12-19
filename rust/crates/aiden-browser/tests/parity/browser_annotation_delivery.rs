//! port-of: renderer/lib/browser-annotation-delivery.test.ts

use aiden_browser::composer_delivery::{ComposerDeliveryRegistry, MountedComposer};

const ANNOTATION: &str = "Please update this";

fn composer(chat_id: &str) -> MountedComposer {
    MountedComposer { workspace_id: "workspace".to_owned(), chat_id: chat_id.to_owned() }
}

fn visible(_: &MountedComposer) -> bool {
    true
}

fn hidden(_: &MountedComposer) -> bool {
    false
}

/// ts: an absent composer, including a question replacing it, cannot acknowledge delivery
#[test]
fn an_absent_composer_cannot_acknowledge_delivery() {
    let mut registry = ComposerDeliveryRegistry::default();
    assert!(registry.capture("workspace", visible).is_none());
    registry.register(composer("chat"));
    assert!(registry.capture("workspace", hidden).is_none());
}

/// ts: a selected visible composer acknowledges exactly one draft write
#[test]
fn a_visible_composer_acknowledges_exactly_one_draft_write() {
    let mut registry = ComposerDeliveryRegistry::default();
    registry.register(composer("chat"));
    assert!(registry.capture("other-workspace", visible).is_none());
    let mut recipient = registry.capture("workspace", visible).unwrap();
    assert_eq!(recipient.chat_id(), "chat");
    let mut received = Vec::new();
    let mut receive = || {
        received.push(ANNOTATION);
        true
    };
    assert!(recipient.deliver(&registry, visible, &mut receive));
    assert!(!recipient.deliver(&registry, visible, &mut receive));
    assert_eq!(received, [ANNOTATION]);
}

/// ts: composer replacement during async preparation retains the selection instead of rerouting it
#[test]
fn a_replaced_composer_is_refused_instead_of_rerouted() {
    let mut registry = ComposerDeliveryRegistry::default();
    let first = registry.register(composer("first"));
    let mut recipient = registry.capture("workspace", visible).unwrap();
    registry.unregister(first);
    registry.register(composer("second"));
    let mut writes = 0;
    let mut receive = || {
        writes += 1;
        true
    };
    assert!(!recipient.deliver(&registry, visible, &mut receive));
    // A new, explicit attempt can select the newly mounted composer.
    let mut second = registry.capture("workspace", visible).unwrap();
    assert_eq!(second.chat_id(), "second");
    assert!(second.deliver(&registry, visible, &mut receive));
    assert_eq!(writes, 1);
}

/// ts: an in-flight recipient must still be visible and writable when main returns
#[test]
fn an_in_flight_recipient_must_still_be_available() {
    let mut registry = ComposerDeliveryRegistry::default();
    registry.register(composer("chat"));
    let mut recipient = registry.capture("workspace", visible).unwrap();
    assert!(!recipient.deliver(&registry, hidden, || panic!("a hidden composer received context")));
}

/// ts: multiple eligible composers fail closed and a declined receipt is not success
#[test]
fn several_composers_fail_closed_and_a_declined_receipt_is_not_success() {
    let mut registry = ComposerDeliveryRegistry::default();
    registry.register(composer("one"));
    let second = registry.register(composer("two"));
    assert!(registry.capture("workspace", visible).is_none());
    registry.unregister(second);
    assert!(!registry.capture("workspace", visible).unwrap().deliver(&registry, visible, || false));
}

/// rust-only: the window's one composer keeps its mount across frames and loses it on a chat switch
#[test]
fn showing_the_same_composer_again_keeps_its_recipient() {
    let mut registry = ComposerDeliveryRegistry::default();
    registry.show_only(composer("first"));
    let mut kept = registry.capture("workspace", visible).unwrap();
    registry.show_only(composer("first"));
    assert!(kept.deliver(&registry, visible, || true));
    let mut left = registry.capture("workspace", visible).unwrap();
    registry.show_only(composer("second"));
    assert!(!left.deliver(&registry, visible, || true));
}

//! port-of: renderer/components/composer-attachments-mounted.test.tsx
//!
//! Pictures and a model that can't see them.

use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_feature_composer::fake::FakeComposerHost;
use pretty_assertions::assert_eq;

use crate::composer_attachments_mounted::image_attachment;
use crate::mount;

/// rust-only: a picture attached before the chat got a model that can't see is not sent, and the box
/// says why (renderer/components/composer.tsx:3410)
#[test]
fn a_picture_waits_for_a_model_that_can_see_it() {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "chat-1".to_owned();
    host.snap.has_messages = true;
    host.state.attachments = vec![image_attachment("img", "plan.png", 1024.0)];
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("What is this?");
    // While a reply runs the message would wait in the queue; it does not get there either.
    for generating in [false, true] {
        h.update(|host, _| {
            host.snap.text_only_model = true;
            host.snap.is_generating = generating;
        });
        h.press("Enter");
        h.settle();
        assert!(h.state().sent.is_empty());
        let status = h.by_key("composer-send-blocked").expect("the reason");
        assert_eq!(status.info.text.as_deref(), Some("Switch to a vision-capable model before sending these images."));
        assert_eq!((h.state().draft(), h.state().state.attachments.len()), ("What is this?", 1));
    }

    // Without the picture nothing is left to say.
    let blocked = h.state().state.attachments.clone();
    let remove = h.by_role("button", "Remove plan.png").expect("the chip's button");
    h.click_node(&remove);
    h.settle();
    assert!(h.by_key("composer-send-blocked").is_none());

    h.update(move |host, _| {
        host.state.attachments = blocked;
        host.snap.text_only_model = false;
        host.snap.is_generating = false;
    });
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.attachments.len(), 1);
}

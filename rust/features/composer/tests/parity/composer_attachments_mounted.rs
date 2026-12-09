//! port-of: renderer/components/composer-attachments-mounted.test.tsx

use aiden_composer_core::attach::{ImageAttachRegistry, ImageReceiver};
use aiden_composer_core::draft_store::{DraftDelivery, StageOptions};
use aiden_composer_core::placeholder::BACKGROUND_RESPONSE_READINESS_MESSAGE;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    COMPOSER_INPUT_KEY, attachment_intake_blocked, deliver_composer_images, deliver_draft, receive_dropped_paths,
    request_attach, settle_send,
};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::{MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE};
use pretty_assertions::assert_eq;
use rune::{ClipboardContent, ClipboardImage};
use std::path::PathBuf;

use super::{mount, states};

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

fn text_attachment(id: &str, name: &str) -> Attachment {
    Attachment {
        id: id.to_owned(),
        name: name.into(),
        mime_type: "text/plain".to_owned(),
        kind: AttachmentKind::Text,
        size: 5.0,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: Some("hello".into()),
        extra: Default::default(),
    }
}

fn image_attachment(id: &str, name: &str, size: f64) -> Attachment {
    Attachment {
        id: id.to_owned(),
        name: name.into(),
        mime_type: "image/png".to_owned(),
        kind: AttachmentKind::Image,
        size,
        data: Some("AQID".to_owned()),
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: None,
        extra: Default::default(),
    }
}

/// ts: mounted established Composer blocks attachment intake until failed send restores its payload
#[test]
fn mounted_established_composer_blocks_attachment_intake_until_failed_send_restores_its_payload() {
    let eight_mib = (MAX_ATTACHMENT_INLINE_BYTES / 2) as f64;
    let extra_image = image_attachment("extra-img", "extra.png", 1024.0);
    let twenty_texts: Vec<Attachment> = (1..=MAX_ATTACHMENTS_PER_MESSAGE)
        .map(|i| text_attachment(&format!("t-{i}"), &format!("note-{i:02}.txt")))
        .collect();
    let two_images =
        vec![image_attachment("img-1", "shot-1.png", eight_mib), image_attachment("img-2", "shot-2.png", eight_mib)];

    for (draft_text, initial_batch, remove_label, limit_toast) in [
        ("First", twenty_texts, "Remove note-01.txt", "Up to 20 attachments per message."),
        ("Images", two_images, "Remove shot-1.png", "This message has reached the attachment data limit."),
    ] {
        let mut host = FakeComposerHost::new();
        host.snap.has_messages = true;
        host.next_picked_attachments = initial_batch;
        let expected_count = host.next_picked_attachments.len();
        let mut h = mount(host);
        h.rt.set_viewport((1000.0, 1200.0), 1.0);
        h.rt.frame(0.0);

        let attach_btn = h.by_role("button", "Attach files or images").expect("attach button");
        h.click_node(&attach_btn);
        h.settle();
        assert_eq!(h.state().file_picks, 1);
        assert_eq!(h.state().state.attachments.len(), expected_count);
        assert!(attachment_intake_blocked(h.state()), "initial batch fills attachment budget");

        // Type draft and trigger a deferred (in-flight) send.
        h.focus(COMPOSER_INPUT_KEY);
        h.type_text(draft_text);
        h.rt.state.defer_next_send = true;
        h.press("Enter");

        assert!(h.state().state.sending, "send should remain pending");
        assert!(h.state().state.attachments.is_empty(), "optimistic clear removes chips while sending");
        assert!(
            states(&h, "button", "Attach files or images").contains(&"disabled".to_owned()),
            "attach button is disabled while send is pending"
        );
        assert!(attachment_intake_blocked(h.state()));

        // Every intake channel is fenced while sending is in flight.
        let mut registry = ImageAttachRegistry::default();
        registry.register(ImageReceiver { chat_id: "chat-1".to_owned(), available: true });
        let picks_before = h.state().file_picks;
        h.update(request_attach);
        h.update(|host, _| receive_dropped_paths(host, &[PathBuf::from("/tmp/blocked.txt")]));
        let clipboard_files = ClipboardContent::new("").with_files(vec![PathBuf::from("/tmp/pasted.txt")]);
        h.rt.paste_content(clipboard_files);
        h.rt.frame(0.0);
        let img = ClipboardImage::from_rgba(2, 2, &[255; 16]).expect("rgba");
        let clipboard_image = ClipboardContent::new("").with_image(img);
        h.rt.paste_content(clipboard_image);
        h.rt.frame(0.0);
        let mut accepted_external = false;
        h.update(|host, _| {
            accepted_external =
                deliver_composer_images(host, &registry, "chat-1", std::slice::from_ref(&extra_image), true);
            deliver_draft(
                host,
                DraftDelivery::Staged {
                    text: "Should wait".to_owned(),
                    options: StageOptions { once: false, notice: Some(None) },
                },
            );
        });
        assert!(!accepted_external, "external image delivery must not inject while send is pending");
        assert_eq!(h.state().file_picks, picks_before);
        assert!(h.state().dropped.is_empty());
        assert_eq!(h.state().pasted_images, 0);
        assert!(h.state().draft().is_empty());
        assert!(h.state().state.attachments.is_empty());

        // Settle the send as failed: original payload is restored and budget remains enforced.
        h.update(|host, tx| settle_send(host, Err("Network failed".to_owned()), tx));
        h.settle();
        assert!(!h.state().state.sending);
        assert_eq!(h.state().draft(), draft_text);
        assert_eq!(h.state().state.attachments.len(), expected_count);
        assert_eq!(h.state().state.send_error.as_deref(), Some("Network failed"));
        let err_el = h.by_key("composer-send-error").expect("composer-send-error");
        assert_eq!(err_el.info.text.as_deref(), Some("Network failed"));
        assert!(
            !states(&h, "button", "Attach files or images").contains(&"disabled".to_owned()),
            "attach button re-enables once send settles"
        );

        // A second send observes the restored payload, with no late attachment or staged-text additions.
        let original_sent = h.state().sent[0].0.clone();
        h.rt.state.defer_next_send = true;
        let send = h.by_role("button", "Send message").expect("send");
        h.click_node(&send);
        h.settle();
        let resent = h.state().sent.last().expect("second send").0.clone();
        assert_eq!(resent.attachments, original_sent.attachments);
        assert_eq!(resent.text, draft_text, "pending staged text cannot change the restored draft");
        h.update(|host, tx| settle_send(host, Err("append rejected again".to_owned()), tx));
        h.settle();
        assert_eq!(h.state().state.attachments.len(), expected_count);

        // Pressing attach while still at limit does not open the picker and toasts the limit reason.
        let picks_at_limit = h.state().file_picks;
        let attach_btn = h.by_role("button", "Attach files or images").expect("attach button");
        h.click_node(&attach_btn);
        h.settle();
        assert_eq!(h.state().file_picks, picks_at_limit);
        assert!(h.state().toasts.iter().any(|t| t == limit_toast));

        // Removing one attachment reopens intake so pressing attach opens the picker again.
        let remove = h.by_role("button", remove_label).expect("remove attachment chip button");
        h.click_node(&remove);
        h.settle();
        assert_eq!(h.state().state.attachments.len(), expected_count - 1);
        assert!(!attachment_intake_blocked(h.state()));

        h.rt.state.next_picked_attachments = vec![extra_image.clone()];
        let attach_btn = h.by_role("button", "Attach files or images").expect("attach button");
        h.click_node(&attach_btn);
        h.settle();
        assert_eq!(h.state().file_picks, picks_at_limit + 1);
        assert_eq!(h.state().state.attachments.len(), expected_count);
    }
}

/// ts: mounted Composer fills in an argument command when picked and runs it from Send
#[test]
fn mounted_composer_fills_in_an_argument_command_when_picked_and_runs_it_from_send() {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "slash-chat".into();
    host.snap.has_messages = true;
    host.supports_argument_slash_commands = true;
    let mut h = mount(host);
    h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);

    // Picking Visualize from a partial token fills in the command and waits for the prompt.
    h.type_text("/visua");
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().draft(), "/visualize ");
    assert!(h.state().sent.is_empty());
    assert!(h.state().toasts.is_empty());

    // Send with nothing after the command explains what is missing, once.
    h.press("Enter");
    h.settle();
    assert!(h.state().sent.is_empty());
    assert_eq!(h.state().toasts, ["Add what to visualize after /visualize, then send."]);
    h.update(|s, _| s.toasts.clear());

    // Send with a prompt runs the command instead of sending "/visualize …" as chat text.
    h.type_text("chart sales by month");
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1, "draft was {:?}, toasts {:?}", h.state().draft(), h.state().toasts);
    assert_eq!(h.state().sent[0].0.text, "chart sales by month");
    assert_eq!(h.state().sent_visualize, [true]);
    assert_eq!(h.state().draft(), "");

    // Text that only looks like a command is still an ordinary message.
    h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
    h.type_text("/visualizer is a word I made up");
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 2);
    assert_eq!(h.state().sent[1].0.text, "/visualizer is a word I made up");
    // `options === undefined`: only the command's send carried the visualize option.
    assert_eq!(h.state().sent_visualize, [true], "an ordinary message carries no options");

    // A remote host's chat has no Aiden slash commands, so the text goes to that host as written.
    h.update(|s, _| s.slash_commands_enabled = false);
    h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
    h.type_text("/btw what changed?");
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 3);
    assert_eq!(h.state().sent[2].0.text, "/btw what changed?");
    assert_eq!(h.state().sent_visualize, [true], "the remote host's text carries no options either");
    assert_eq!(h.state().sent[2].1, h.state().sent[1].1, "sent the same way as an ordinary message, not as /btw");
}

/// ts: mounted Composer sets a /until goal only for a chat with folder access, and clears the command once it is set
#[test]
fn mounted_composer_sets_an_until_goal_only_for_a_chat_with_folder_access_and_clears_the_command_once_it_is_set() {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "until-chat".into();
    host.snap.has_messages = true;
    host.supports_argument_slash_commands = true;
    host.has_folder_access = false;
    let mut h = mount(host);

    h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
    h.type_text("/until npm test");
    h.settle();
    h.press("Enter");
    h.settle();
    assert!(h.state().until_goals.is_empty(), "no check is set without folder access");
    assert!(h.state().sent.is_empty(), "and the command is not sent as chat text");
    assert!(
        super::all_texts(&h).iter().any(|t| t.contains("Turn on folder access for this chat first.")),
        "the composer says why"
    );

    h.update(|s, _| s.has_folder_access = true);
    h.settle();
    h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().until_goals, vec![("until-chat".to_owned(), "npm test".to_owned())]);
    assert!(h.state().sent.is_empty());
    assert_eq!(h.state().draft(), "", "the command leaves the composer once the goal is set");
    assert!(h.state().toasts.is_empty(), "the goal bar shows the check, so no toast repeats it");
}

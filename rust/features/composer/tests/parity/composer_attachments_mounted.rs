//! port-of: renderer/components/composer-attachments-mounted.test.tsx

use aiden_composer_core::attach::{ImageAttachRegistry, ImageReceiver};
use aiden_composer_core::draft_store::{DraftDelivery, StageOptions};
use aiden_composer_core::placeholder::BACKGROUND_RESPONSE_READINESS_MESSAGE;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    COMPOSER_INPUT_KEY, SendCommand, attachment_intake_blocked, deliver_composer_images, deliver_draft,
    receive_dropped_paths, request_attach, settle_send,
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
                deliver_composer_images(host, &registry, "chat-1", 1, |_| panic!("no image may be read"));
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
    assert_eq!(h.state().sent_commands, [SendCommand::Visualize]);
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
    assert_eq!(h.state().sent_commands, [SendCommand::Visualize], "an ordinary message carries no options");

    // A remote host's chat has no Aiden slash commands, so the text goes to that host as written.
    h.update(|s, _| s.slash_commands_enabled = false);
    h.focus(aiden_feature_composer::COMPOSER_INPUT_KEY);
    h.type_text("/btw what changed?");
    h.settle();
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 3);
    assert_eq!(h.state().sent[2].0.text, "/btw what changed?");
    assert_eq!(h.state().sent_commands, [SendCommand::Visualize], "the remote host's text carries no options either");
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

/// ts: mounted Composer for a remote chat offers no local attachment or workspace surface and sends plain text
#[test]
fn mounted_composer_for_a_remote_chat_offers_no_local_attachment_or_workspace_surface_and_sends_plain_text() {
    use aiden_feature_composer::{
        ApprovalMode, LOCAL_COMPOSER_SURFACES, WorkspaceApprovals, WorkspaceEntry, composer_surfaces_for,
    };

    let customized_ws = WorkspaceEntry::new("ws", "Site", 1);
    let customized_approvals =
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Ask) };

    // This Mac's own chats keep the attachment button and the approvals chip.
    let mut local_host = FakeComposerHost::new().with_workspaces(vec![customized_ws.clone()], Some("ws"));
    local_host.snap.chat_id = "host-b/chat-1".to_owned();
    local_host.snap.has_messages = true;
    local_host.surfaces = Some(LOCAL_COMPOSER_SURFACES);
    local_host.workspace_approvals = Some(customized_approvals.clone());
    local_host.state.edit = rune::TextEdit::new("Ship it");
    let local_h = mount(local_host);
    assert!(local_h.by_role("button", "Attach files or images").is_some());
    assert!(
        local_h
            .elements()
            .into_iter()
            .any(|e| e.role == "button" && e.label.as_deref().is_some_and(|l| l.starts_with("Approvals:"))),
        "local composer keeps the approvals chip"
    );

    // Remote chat without attach grant: hides attach button and approvals chip, ignores drops/image paste, sends plain text.
    let mut remote_host = FakeComposerHost::new().with_workspaces(vec![customized_ws.clone()], Some("ws"));
    remote_host.snap.chat_id = "host-b/chat-1".to_owned();
    remote_host.snap.has_messages = true;
    remote_host.surfaces = Some(composer_surfaces_for(["send", "cancel", "respondApproval"]));
    remote_host.workspace_approvals = Some(customized_approvals.clone());
    remote_host.state.edit = rune::TextEdit::new("Ship it");
    let mut h = mount(remote_host);
    assert!(h.by_role("button", "Attach files or images").is_none());
    assert!(
        !h.elements()
            .into_iter()
            .any(|e| e.role == "button" && e.label.as_deref().is_some_and(|l| l.starts_with("Approvals:"))),
        "remote composer hides the local approvals chip"
    );

    // A Finder drop is neither accepted nor read from this Mac.
    h.update(|host, _| receive_dropped_paths(host, &[PathBuf::from("/tmp/drop.txt")]));
    assert!(h.state().dropped.is_empty());

    // A pasted image is not read from this Mac's clipboard; the paste stays an ordinary text paste.
    h.focus(COMPOSER_INPUT_KEY);
    let img = ClipboardImage::from_rgba(2, 2, &[255; 16]).expect("rgba");
    h.rt.paste_content(ClipboardContent::new("").with_image(img));
    h.rt.frame(0.0);
    assert_eq!(h.state().pasted_images, 0);

    let send_btn = h.by_role("button", "Send message").expect("send button");
    h.click_node(&send_btn);
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Ship it");
    assert_eq!(h.state().sent[0].0.attachments.len(), 0);
    assert_eq!(h.state().file_picks, 0);
    assert!(h.state().dropped.is_empty());
    assert_eq!(h.state().pasted_images, 0);

    // A host that stages uploads gets the attach button, still without this Mac's approvals chip.
    let mut attach_host = FakeComposerHost::new().with_workspaces(vec![customized_ws], Some("ws"));
    attach_host.snap.chat_id = "host-b/draft:new-chat".to_owned();
    attach_host.snap.has_messages = true;
    attach_host.surfaces = Some(composer_surfaces_for(["send", "attach", "createChat"]));
    attach_host.workspace_approvals = Some(customized_approvals);
    attach_host.next_picked_attachments = vec![text_attachment("att-notes", "notes.txt")];
    attach_host.state.edit = rune::TextEdit::new("Ship it");
    let mut ah = mount(attach_host);
    assert!(ah.by_role("button", "Attach files or images").is_some());
    assert!(
        !ah.elements()
            .into_iter()
            .any(|e| e.role == "button" && e.label.as_deref().is_some_and(|l| l.starts_with("Approvals:"))),
        "remote attaching composer still hides this Mac's approvals chip"
    );
    let attach_btn = ah.by_role("button", "Attach files or images").expect("attach button");
    ah.click_node(&attach_btn);
    ah.settle();
    let send_btn = ah.by_role("button", "Send message").expect("send button");
    ah.click_node(&send_btn);
    ah.settle();
    assert_eq!(ah.state().sent.len(), 1);
    let uploaded_names: Vec<String> = ah.state().sent[0].0.attachments.iter().map(|a| a.name.to_string()).collect();
    assert_eq!(uploaded_names, vec!["notes.txt".to_owned()]);
}

/// ts: mounted Composer reads this Mac's skills only for a local chat, and a remote chat's from its host
#[test]
fn mounted_composer_reads_this_macs_skills_only_for_a_local_chat_and_a_remote_chats_from_its_host() {
    use aiden_feature_composer::{HostSkillCatalog, LOCAL_COMPOSER_SURFACES, WorkspaceEntry, composer_surfaces_for};

    let ws = WorkspaceEntry::new("ws-local", "Local", 1);

    // Local chat reads this Mac's skill catalog for its project.
    let mut local_host = FakeComposerHost::new().with_workspaces(vec![ws.clone()], Some("ws-local"));
    local_host.snap.chat_id = "chat-local".to_owned();
    local_host.snap.has_messages = true;
    local_host.surfaces = Some(LOCAL_COMPOSER_SURFACES);
    let local_h = mount(local_host);
    let local_scopes = local_h.state().local_skill_scopes.borrow().clone();
    assert!(
        local_scopes.iter().any(|s| s.as_deref() == Some("ws-local")),
        "a local chat reads this Mac's catalog for its project: {local_scopes:?}"
    );

    // Remote chat supplies host_skills and never queries this Mac for ws-local's skills.
    let mut remote_host = FakeComposerHost::new().with_workspaces(vec![ws], Some("ws-local"));
    remote_host.snap.chat_id = "host-b/chat-1".to_owned();
    remote_host.snap.has_messages = true;
    remote_host.surfaces = Some(composer_surfaces_for(["send", "skills"]));
    remote_host.host_skills = Some(HostSkillCatalog { scope_id: "host-b/ws-b".to_owned(), skills: Vec::new() });
    let remote_h = mount(remote_host);
    let remote_scopes = remote_h.state().local_skill_scopes.borrow().clone();
    assert!(!remote_scopes.is_empty());
    assert!(
        remote_scopes.iter().all(|s| s.is_none()),
        "a remote chat never asks this Mac for a project's skills: {remote_scopes:?}"
    );
}

/// ts: a reopened remote chat's composer gets a message back only when the host refused it
#[test]
fn a_reopened_remote_chats_composer_gets_a_message_back_only_when_the_host_refused_it() {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use aiden_composer_core::draft_store::{DraftStore, MemoryDraftStorage};
    use aiden_feature_composer::composer_surfaces_for;
    use aiden_peer::hosts::chat_intent_ledger::{ChatIntentLedger, ChatIntentRef};
    use aiden_peer::hosts::chat_session_control::ChatSessionControl;
    use aiden_peer::hosts::host_chat_adapter::{
        ChatRunInputAdmissionResult, HostAvailability, HostChatAdapter, HostChatApprovalInput, HostChatApprovalResult,
        HostChatCancelInput, HostChatCapability, HostChatControlError, HostChatInput, HostChatObserver,
        HostChatQuestionInput, HostChatQuestionResult, HostChatRenameInput, HostChatResult, HostChatSendInput,
        HostChatStatus, HostChatTurnReceipt, HostChatWindowRequest, Unsubscribe,
    };
    use aiden_peer::hosts::remote_chat_mapper::RemoteMessagesWindow;
    use aiden_peer::hosts::remote_composer::remote_composer_send_turn;
    use aiden_peer::hosts::remote_turn_selection::RemoteTurnExtras;
    use aiden_peer::types::{HostResource, host_resource_key};
    use tokio::sync::oneshot;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        Applied,
        Lost,
        Refused,
    }

    struct AnsweringHost {
        turns: Mutex<Vec<HostChatSendInput>>,
        answer_tx: Mutex<Option<oneshot::Sender<Outcome>>>,
    }

    impl AnsweringHost {
        fn new() -> Arc<Self> {
            Arc::new(Self { turns: Mutex::new(Vec::new()), answer_tx: Mutex::new(None) })
        }
        fn give(&self, outcome: Outcome) {
            if let Some(tx) = self.answer_tx.lock().unwrap().take() {
                tx.send(outcome).ok();
            }
        }
    }

    #[async_trait::async_trait]
    impl HostChatAdapter for AnsweringHost {
        fn host_id(&self) -> &str {
            "host-b"
        }
        fn capabilities(&self) -> BTreeSet<HostChatCapability> {
            [HostChatCapability::Send, HostChatCapability::Steer].into_iter().collect()
        }
        async fn ready(&self) {}
        fn status(&self) -> HostChatStatus {
            HostChatStatus { availability: HostAvailability::Online, blocked_reason: None, generation: 1 }
        }
        fn on_status(&self, _listener: Arc<dyn Fn(HostChatStatus) + Send + Sync>) -> Unsubscribe {
            Box::new(|| {})
        }
        fn on_chat_changed(&self, _listener: Arc<dyn Fn(String) + Send + Sync>) -> Unsubscribe {
            Box::new(|| {})
        }
        async fn get_messages_window(
            &self,
            _chat_id: &str,
            _request: HostChatWindowRequest,
        ) -> HostChatResult<RemoteMessagesWindow> {
            unreachable!()
        }
        fn observe(&self, _chat_id: &str, _observer: Arc<dyn HostChatObserver>) -> Unsubscribe {
            Box::new(|| {})
        }
        async fn mark_read(&self, _chat_id: &str, _through_message_id: Option<&str>) -> HostChatResult<()> {
            Ok(())
        }
        async fn send(
            &self,
            _chat_id: &str,
            input: HostChatSendInput,
        ) -> Result<HostChatTurnReceipt, HostChatControlError> {
            let duplicate = {
                let mut turns = self.turns.lock().unwrap();
                let dup = turns.iter().any(|t| t.idempotency_key == input.idempotency_key);
                turns.push(input);
                dup
            };
            if duplicate {
                return Ok(HostChatTurnReceipt { turn_id: "turn-1".to_owned(), stream_id: "run-1".to_owned() });
            }
            let (tx, rx) = oneshot::channel();
            *self.answer_tx.lock().unwrap() = Some(tx);
            match rx.await.expect("outcome") {
                Outcome::Applied => {
                    Ok(HostChatTurnReceipt { turn_id: "turn-1".to_owned(), stream_id: "run-1".to_owned() })
                }
                Outcome::Lost => Err(HostChatControlError::new("outcome_unknown", "The answer was lost.")),
                Outcome::Refused => Err(HostChatControlError::new("invalid_request", "That Mac refused the message.")),
            }
        }
        async fn cancel(&self, _chat_id: &str, _input: HostChatCancelInput) -> Result<bool, HostChatControlError> {
            Ok(false)
        }
        async fn respond_approval(
            &self,
            _chat_id: &str,
            _input: HostChatApprovalInput,
        ) -> Result<HostChatApprovalResult, HostChatControlError> {
            Ok(HostChatApprovalResult::Applied)
        }
        async fn answer_question(
            &self,
            _chat_id: &str,
            _input: HostChatQuestionInput,
        ) -> Result<HostChatQuestionResult, HostChatControlError> {
            Ok(HostChatQuestionResult { status: None })
        }
        async fn submit_input(
            &self,
            _chat_id: &str,
            _input: HostChatInput,
        ) -> Result<ChatRunInputAdmissionResult, HostChatControlError> {
            unreachable!()
        }
        async fn rename(&self, _chat_id: &str, _input: HostChatRenameInput) -> Result<(), HostChatControlError> {
            Ok(())
        }
        async fn remove(&self, _chat_id: &str, _revision: Option<&str>) -> Result<(), HostChatControlError> {
            Ok(())
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let surfaces = composer_surfaces_for(["send", "steer"]);

    for (label, outcome, expected_draft) in [
        ("applied", Outcome::Applied, "Also bump the version"),
        ("lost", Outcome::Lost, ""),
        ("refused", Outcome::Refused, "Tag the build"),
    ] {
        let drafts = Rc::new(RefCell::new(DraftStore::new(MemoryDraftStorage::default())));
        let chat_id = format!("chat-{label}");
        let r = ChatIntentRef::new("host-b", &chat_id);
        let draft_key = host_resource_key(&HostResource { host_id: r.host_id.clone(), resource_id: r.chat_id.clone() })
            .expect("draft key");
        let ledger = Arc::new(ChatIntentLedger::default());
        let host = AnsweringHost::new();
        let adapter: Arc<dyn HostChatAdapter> = host.clone();

        // The earlier pane sends through the same function the app's remote chat does.
        type PendingSendSlot = Rc<RefCell<Option<tokio::task::JoinHandle<Result<(), String>>>>>;
        let earlier = ChatSessionControl::new(adapter.clone(), r.clone(), ledger.clone()).expect("earlier");
        let detach = earlier.attach();
        let pending_send: PendingSendSlot = Rc::new(RefCell::new(None));
        let mut fake = FakeComposerHost::new();
        fake.snap.chat_id = draft_key.clone();
        fake.snap.has_messages = true;
        fake.surfaces = Some(surfaces);
        fake = fake.with_draft_store(Rc::clone(&drafts), Some("Tag the build"));
        let rt_handle = rt.handle().clone();
        let pending_slot = Rc::clone(&pending_send);
        fake.on_send_deferred = Some(Box::new(move |draft, _mode| {
            let control = Arc::clone(&earlier);
            let (text, skill) = (draft.text.clone(), draft.skill.as_ref().map(|s| s.invocation.clone()));
            *pending_slot.borrow_mut() = Some(rt_handle.spawn(async move {
                remote_composer_send_turn(
                    Some(&control),
                    "Studio",
                    &text,
                    Vec::new(),
                    skill,
                    RemoteTurnExtras::default(),
                )
                .await
                .map(drop)
            }));
        }));
        let mut h = mount(fake);

        let send_btn = h.by_role("button", "Send message").expect("send");
        h.click_node(&send_btn);
        h.settle();
        rt.block_on(tokio::task::yield_now());

        if outcome == Outcome::Applied {
            h.focus(COMPOSER_INPUT_KEY);
            h.type_text("Also bump the version");
            h.settle();
        }

        // Navigating away unmounts the earlier pane before the host answers.
        let detached = h.rt.state.unmount_draft_store().expect("in-flight submission detached on unmount");
        drop(h);
        detach();

        // Reopened pane sees the in-flight submission in the shared ledger and waits for it.
        let reopened = ChatSessionControl::new(adapter.clone(), r.clone(), ledger.clone()).expect("reopened");
        let _detach_reopened = reopened.attach();
        let settled = reopened.submissions_settled();
        assert!(settled.is_some(), "{label}: the reopened composer waits for the host's answer");

        // An applied or lost send clears the draft (the banner holds a lost one); only a definite
        // refusal gives the text back.
        host.give(outcome);
        let send_task = pending_send.borrow_mut().take().expect("spawned remote send");
        let send_outcome = rt.block_on(async {
            settled.unwrap().await;
            send_task.await.expect("join")
        });
        detached.settle(&mut drafts.borrow_mut(), &send_outcome);

        // Reopen Composer from the settled DraftStore.
        let mut reopened_fake = FakeComposerHost::new();
        reopened_fake.snap.chat_id = draft_key.clone();
        reopened_fake.snap.has_messages = true;
        reopened_fake.surfaces = Some(surfaces);
        reopened_fake = reopened_fake.with_draft_store(Rc::clone(&drafts), None);
        let reopened_h = mount(reopened_fake);
        assert_eq!(reopened_h.state().draft(), expected_draft, "{label}: the reopened draft");

        if outcome == Outcome::Lost {
            // The notice holds the text; its same-key retry starts no second turn and leaves the draft empty.
            assert_eq!(
                reopened.get_snapshot().unresolved.as_ref().and_then(|u| u.text.as_deref()),
                Some("Tag the build")
            );
            rt.block_on(reopened.retry_unresolved()).expect("retry unresolved");
            assert!(reopened.get_snapshot().unresolved.is_none());
            let unique_keys: BTreeSet<String> =
                host.turns.lock().unwrap().iter().map(|t| t.idempotency_key.clone()).collect();
            assert_eq!(unique_keys.len(), 1);
            assert_eq!(reopened_h.state().draft(), "");
        } else {
            assert_eq!(host.turns.lock().unwrap().len(), 1);
        }
    }
}

/// ts: with Let Live use the open chat off, the composer and Send are the user's alone
#[test]
fn with_let_live_use_the_open_chat_off_the_composer_and_send_are_the_users_alone() {
    let guard_of = |h: &aiden_rune_test::Harness<FakeComposerHost>, key: &str| -> Option<&'static str> {
        let node = h.by_key(key).unwrap_or_else(|| panic!("expected element {key:?}"));
        let (x, y) = node.center();
        h.rt.element_at(x, y).and_then(|picked| aiden_feature_composer::picked_live_guard(&picked))
    };

    let mount_with = |chat_access: Option<bool>| {
        let mut fake = FakeComposerHost::new();
        fake.snap.chat_id = "live-chat".to_owned();
        fake.snap.ready = true;
        fake.snap.has_messages = true;
        fake.live_chat_access = chat_access;
        mount(fake)
    };

    let h = mount_with(Some(false));
    assert_eq!(guard_of(&h, COMPOSER_INPUT_KEY), Some("you"));
    assert_eq!(guard_of(&h, "composer-send"), Some("you"));

    for chat_access in [Some(true), None] {
        let h = mount_with(chat_access);
        assert_eq!(guard_of(&h, COMPOSER_INPUT_KEY), None, "chat access {chat_access:?}");
        assert_eq!(guard_of(&h, "composer-send"), None, "chat access {chat_access:?}");
    }
}

const DESIGN_CROP_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAA=";

fn element_chip(id: &str, component: &str) -> aiden_feature_composer::DesignChip {
    aiden_feature_composer::DesignChip::Element(aiden_feature_composer::DesignElementChip {
        id: id.to_owned(),
        frame_id: "app-1".to_owned(),
        frame_title: "Pricing".to_owned(),
        frame_kind: aiden_feature_composer::DesignFrameKind::App,
        route: Some("/pricing".to_owned()),
        component_file: None,
        export_name: None,
        file: None,
        viewport: Some(aiden_feature_composer::DesignViewportSize { width: 1280, height: 800 }),
        design_width: None,
        look: aiden_feature_composer::DesignLook::Light,
        component: Some(component.to_owned()),
        owners: Vec::new(),
        source: Some("web/src/Pricing.tsx:12".to_owned()),
        selector: format!("#{id}"),
        tag: "section".to_owned(),
        text: "Pro".to_owned(),
    })
}

fn server_error_chip(id: &str, app_root: &str) -> aiden_feature_composer::DesignChip {
    aiden_feature_composer::DesignChip::Error(aiden_feature_composer::DesignErrorChip {
        id: id.to_owned(),
        origin: aiden_feature_composer::DesignErrorOrigin::Server,
        app_root: app_root.to_owned(),
        frame_id: None,
        frame_title: None,
        route: None,
        component_file: None,
        export_name: None,
        viewport: None,
        look: None,
        message: "The app's dev server stopped (exit code 1).".to_owned(),
        source: None,
        more: None,
        logs: vec![
            "Error: listen EADDRINUSE: address already in use :::5173".to_owned(),
            "    at Server.setupListenHandle".to_owned(),
        ],
    })
}

fn button_labels(h: &aiden_rune_test::Harness<FakeComposerHost>) -> Vec<String> {
    h.elements().into_iter().filter(|e| e.role == "button").filter_map(|e| e.label).collect()
}

fn chip_ids(store: &std::rc::Rc<std::cell::RefCell<aiden_feature_composer::DesignElementChipStore>>) -> Vec<String> {
    store.borrow().chips("design-chat").iter().map(|c| c.id().to_owned()).collect()
}

fn design_host(
    store: std::rc::Rc<std::cell::RefCell<aiden_feature_composer::DesignElementChipStore>>,
    design_live: bool,
    design_on: bool,
    tray: Option<aiden_feature_composer::DesignCommentTray>,
) -> FakeComposerHost {
    let mut host = FakeComposerHost::new()
        .with_workspaces(vec![aiden_feature_composer::WorkspaceEntry::new("ws", "Site", 1)], Some("ws"));
    host.snap.chat_id = "design-chat".to_owned();
    host.snap.has_messages = true;
    host.next_picked_attachments = vec![text_attachment("notes", "notes.txt")];
    host.design_live = design_live;
    host.design_mode_controls =
        Some(aiden_feature_composer::DesignModeControls { chat_id: "design-chat".to_owned(), on: design_on });
    host.design_comment_tray = tray;
    host.design_element_chips = Some(store);
    host
}

fn simple_comment_tray(with_crop: bool) -> aiden_feature_composer::DesignCommentTray {
    use aiden_feature_composer::{DesignCommentBlockFn, DesignCommentTray, DesignCrop, DesignTrayComment};
    let mut crops = std::collections::BTreeMap::new();
    if with_crop {
        crops.insert(
            "c1".to_owned(),
            DesignCrop { mime_type: "image/png".to_owned(), data: "iVBORw0KGgoAAAA=".to_owned() },
        );
    }
    DesignCommentTray {
        chat_id: "design-chat".to_owned(),
        comments: vec![DesignTrayComment {
            id: "c1".to_owned(),
            label: "Canvas".to_owned(),
            note: "Bigger".to_owned(),
        }],
        crops,
        block_fn: DesignCommentBlockFn(std::rc::Rc::new(|_| {
            "<attached-design-comments>\n[]\n</attached-design-comments>".to_owned()
        })),
    }
}

/// ts: queued design comments go with the next send as a text block and their pictures, then leave the tray
#[test]
fn queued_design_comments_go_with_the_next_send_as_a_text_block_and_their_pictures_then_leave_the_tray() {
    use aiden_feature_composer::{DesignCommentBlockFn, DesignCommentTray, DesignCrop, DesignTrayComment};
    use std::collections::BTreeMap;

    let make_block = |pictures: &BTreeMap<String, String>| -> String {
        let mut obj = aiden_json::Object::new();
        for (k, v) in pictures {
            obj.insert(k.as_str(), aiden_json::Value::from(v.as_str()));
        }
        format!(
            "<attached-design-comments>\n{}\n</attached-design-comments>",
            aiden_json::to_string(&aiden_json::Value::Object(obj))
        )
    };

    let mut crops = BTreeMap::new();
    crops
        .insert("c1".to_owned(), DesignCrop { mime_type: "image/png".to_owned(), data: "iVBORw0KGgoAAAA=".to_owned() });
    let tray = DesignCommentTray {
        chat_id: "design-chat".to_owned(),
        comments: vec![
            DesignTrayComment { id: "c1".to_owned(), label: "Hero › h1".to_owned(), note: "Bigger".to_owned() },
            DesignTrayComment { id: "c2".to_owned(), label: "Canvas".to_owned(), note: "Add a footer".to_owned() },
        ],
        crops,
        block_fn: DesignCommentBlockFn(std::rc::Rc::new(make_block)),
    };

    let mut sends = Vec::new();
    let mut events = Vec::new();
    for vision_supported in [true, false] {
        let mut host = FakeComposerHost::new();
        host.snap.chat_id = "design-chat".to_owned();
        host.snap.has_messages = true;
        host.snap.text_only_model = !vision_supported;
        host.design_comment_tray = Some(tray.clone());
        let mut h = mount(host);
        let region = h.by_role("region", "Design comments for Aiden").expect("design comment tray region");
        let prefix = format!("{}/", region.info.path);
        let btn = h
            .all_by_role("button")
            .into_iter()
            .find(|n| n.info.path.starts_with(&prefix) && n.name() == Some("Send"))
            .expect("tray Send button inside Design comments for Aiden region");
        h.click_node(&btn);
        h.settle();
        sends.extend(h.state().sent.iter().map(|(d, _)| d.clone()));
        events.extend(h.state().design_comment_events.iter().cloned());
    }

    assert_eq!(sends.len(), 2);
    assert_eq!(
        sends[0].text, "Please make the changes in my design comments.",
        "an empty message still sends the comments"
    );
    let first_pairs: Vec<(&str, AttachmentKind)> =
        sends[0].attachments.iter().map(|a| (a.name.as_str(), a.kind)).collect();
    assert_eq!(
        first_pairs,
        vec![("Design comments.txt", AttachmentKind::Text), ("Design comment 1.png", AttachmentKind::Image)]
    );
    let expected_with_pic = make_block(&BTreeMap::from([("c1".to_owned(), "Design comment 1.png".to_owned())]));
    assert_eq!(
        sends[0].attachments[0].text.as_deref(),
        Some(expected_with_pic.as_str()),
        "the block names the picture of the one comment that has one"
    );
    let second_names: Vec<&str> = sends[1].attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(second_names, vec!["Design comments.txt"], "a model without images gets the words only");
    assert_eq!(
        sends[1].attachments[0].text.as_deref(),
        Some(make_block(&BTreeMap::new()).as_str()),
        "and a block that names no picture"
    );
    assert_eq!(
        events,
        vec!["marked c1,c2", "send", "done", "marked c1,c2", "send", "done"],
        "each send marks its comments sent before the message goes, so Aiden's turn finds them sent"
    );
}

/// ts: a failed send leaves design comments in the tray
#[test]
fn a_failed_send_leaves_design_comments_in_the_tray() {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "design-chat".to_owned();
    host.snap.has_messages = true;
    host.state.edit = rune::TextEdit::new("Also tighten the spacing");
    host.design_comment_tray = Some(simple_comment_tray(false));
    host.fail_next_send = Some("offline".to_owned());
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert_eq!(
        h.state().design_comment_events,
        vec!["marked c1", "send", "undo"],
        "the comments marked sent go back to the tray"
    );
}

/// ts: design comments that could not be saved hold the message back and keep the draft
#[test]
fn design_comments_that_could_not_be_saved_hold_the_message_back_and_keep_the_draft() {
    let mut host = FakeComposerHost::new();
    host.snap.chat_id = "design-chat".to_owned();
    host.snap.has_messages = true;
    host.state.edit = rune::TextEdit::new("Also tighten the spacing");
    host.design_comment_tray = Some(simple_comment_tray(false));
    host.fail_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert_eq!(
        h.state().design_comment_events,
        vec!["marked c1"],
        "nothing is sent while Aiden would still read the comments as drafts"
    );
    assert_eq!(h.state().draft(), "Also tighten the spacing", "the typed message stays");
    assert!(
        super::all_texts(&h).iter().any(|t| t.contains("Couldn't save your design comments, so nothing was sent")),
        "expected refusal message in composer"
    );
}

/// ts: a send carries Design elements.txt with the block and each chip's picture, then clears the chips
#[test]
fn a_send_carries_design_elements_txt_with_the_block_and_each_chips_picture_then_clears_the_chips() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), Some(DESIGN_CROP_URL), None);
    store.borrow_mut().add("design-chat", "ws", element_chip("b", "Hero"), None, None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, None);
    host.state.edit = rune::TextEdit::new("Make these bigger");
    let mut h = mount(host);
    assert!(button_labels(&h).iter().any(|l| l == "Remove PriceCard on /pricing"), "the row shows each chip");

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();

    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Make these bigger");
    let pairs: Vec<(&str, AttachmentKind)> =
        h.state().sent[0].0.attachments.iter().map(|a| (a.name.as_str(), a.kind)).collect();
    assert_eq!(
        pairs,
        vec![("Design elements.txt", AttachmentKind::Text), ("Design element 1.png", AttachmentKind::Image)]
    );
    let block = h.state().sent[0].0.attachments[0].text.as_deref().expect("elements block");
    assert!(block.starts_with("<attached-design-elements>\n"));
    assert!(block.contains("\"source\": \"web/src/Pricing.tsx:12\""), "block was: {block}");
    assert!(block.contains("\"picture\": \"Design element 1.png\""), "block was: {block}");
    assert!(chip_ids(&store).is_empty(), "the chips went with the message");
    assert!(!button_labels(&h).iter().any(|l| l == "Remove PriceCard on /pricing"));
}

/// ts: a failed send puts the chips back and leaves no Design elements.txt or crop in the attachment row
#[test]
fn a_failed_send_puts_the_chips_back_and_leaves_no_design_elements_txt_or_crop_in_the_attachment_row() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    let mut host = design_host(std::rc::Rc::clone(&store), true, true, None);
    host.state.edit = rune::TextEdit::new("Fix it");
    host.fail_next_send = Some("offline".to_owned());
    let mut h = mount(host);

    let attach = h.by_role("button", "Attach files or images").expect("attach");
    h.click_node(&attach);
    h.settle();
    h.update(|_, _| {
        store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), Some(DESIGN_CROP_URL), None);
    });
    h.settle();

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();

    assert_eq!(h.state().send_attempts, 1);
    assert_eq!(chip_ids(&store), vec!["a".to_owned()], "the chip is back");
    assert!(store.borrow().peek("design-chat").and_then(|p| p.crops.get("a").cloned()).is_some(), "with its picture");
    let mut removable: Vec<String> = button_labels(&h).into_iter().filter(|l| l.starts_with("Remove ")).collect();
    removable.sort();
    assert_eq!(
        removable,
        vec!["Remove PriceCard on /pricing".to_owned(), "Remove notes.txt".to_owned()],
        "the chip, and only the person's own file in the attachment row"
    );
}

/// ts: a failed send with design comments leaves no Design comments.txt in the attachment row, and the person's own file comes back once
#[test]
fn a_failed_send_with_design_comments_leaves_no_design_comments_txt_in_the_attachment_row_and_the_persons_own_file_comes_back_once()
 {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    let mut host = design_host(store, true, true, Some(simple_comment_tray(true)));
    host.state.edit = rune::TextEdit::new("Also this");
    host.fail_next_send = Some("offline".to_owned());
    let mut h = mount(host);

    let attach = h.by_role("button", "Attach files or images").expect("attach");
    h.click_node(&attach);
    h.settle();

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();

    assert!(h.state().design_comment_events.iter().any(|e| e == "undo"));
    let removable: Vec<String> = button_labels(&h).into_iter().filter(|l| l.starts_with("Remove ")).collect();
    assert_eq!(removable, vec!["Remove notes.txt".to_owned()]);
}

/// ts: with only chips and no text, Send is offered, Return sends the singular sentence, and ↑ doesn't open prompt history
#[test]
fn with_only_chips_and_no_text_send_is_offered_return_sends_the_singular_sentence_and_arrow_up_doesnt_open_prompt_history()
 {
    use aiden_composer_core::history::{HistoryEntry, ReplyStatus};

    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, None);
    host.history_entries = vec![HistoryEntry {
        id: "h1".to_owned(),
        prompt: "an older prompt".to_owned(),
        prompt_preview: "an older prompt".to_owned(),
        reply_preview: None,
        reply_status: ReplyStatus::Answered,
        attachment_count: None,
        fork_message_id: None,
        created_at: Some(1.0),
    }];
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    // With history open, ↑ would put the older prompt in the draft and Return would send it.
    h.press("ArrowUp");
    h.settle();
    assert!(!states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Please look at the design element I pointed at.");

    h.update(|_, _| {
        store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);
        store.borrow_mut().add("design-chat", "ws", element_chip("b", "Hero"), None, None);
    });
    h.settle();
    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert_eq!(h.state().sent.len(), 2);
    assert_eq!(h.state().sent[1].0.text, "Please look at the design elements I pointed at.");
}

/// ts: Steer leaves the chips for the next send, and an empty-text Steer with chips sends nothing
#[test]
fn steer_leaves_the_chips_for_the_next_send_and_an_empty_text_steer_with_chips_sends_nothing() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, None);
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.snap.busy_mode = aiden_composer_core::submission::BusySendMode::Queue;
    host.state.edit = rune::TextEdit::new("Hurry up");
    let mut h = mount(host);

    h.focus(COMPOSER_INPUT_KEY);
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Hurry up");
    assert_eq!(h.state().sent[0].0.attachments.len(), 0);
    assert_eq!(h.state().sent[0].1, aiden_feature_composer::SendMode::Steer);
    assert_eq!(chip_ids(&store), vec!["a".to_owned()]);

    // Empty-text Steer with chips sends nothing and leaves the chips intact.
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1, "nothing was steered");
    assert_eq!(chip_ids(&store), vec!["a".to_owned()]);
}

/// ts: a queued send carries the chips' Design elements.txt and clears them; a queue that fails puts them back
#[test]
fn a_queued_send_carries_the_chips_design_elements_txt_and_clears_them_a_queue_that_fails_puts_them_back() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), Some(DESIGN_CROP_URL), None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, None);
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    host.snap.busy_mode = aiden_composer_core::submission::BusySendMode::Queue;
    host.state.edit = rune::TextEdit::new("Next, the footer");
    let mut h = mount(host);

    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].1, aiden_feature_composer::SendMode::Queue);
    let names: Vec<&str> = h.state().sent[0].0.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Design elements.txt", "Design element 1.png"]);
    assert!(chip_ids(&store).is_empty(), "the chips went with the queued message");

    store.borrow_mut().add("design-chat", "ws", element_chip("b", "Hero"), None, None);
    h.update(|s, _| {
        s.fail_next_send = Some("offline".to_owned());
        s.state.edit = rune::TextEdit::new("Next, the footer");
    });
    h.settle();
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(chip_ids(&store), vec!["b".to_owned()], "the chip is back after the queue failed");
    assert!(!button_labels(&h).iter().any(|l| l == "Remove Design elements.txt"));
}

/// ts: comments and chips together: comments first, and when the elements don't fit the send blocks with the elements sentence
#[test]
fn comments_and_chips_together_comments_first_and_when_the_elements_dont_fit_the_send_blocks_with_the_elements_sentence()
 {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    let names: Vec<&str> = h.state().sent[0].0.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Design comments.txt", "Design elements.txt"]);
    assert_eq!(h.state().design_comment_events, vec!["marked c1", "send", "done"]);

    // A full attachment row: the comments fit in the last slot (20/20), the elements don't.
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);
    let nineteen_files: Vec<Attachment> =
        (0..19).map(|i| text_attachment(&format!("full-{i}"), &format!("full-{i}.txt"))).collect();
    h.update(|s, _| {
        s.design_comment_events.clear();
        s.next_picked_attachments = nineteen_files;
        s.state.edit = rune::TextEdit::new("Go");
    });
    h.settle();

    let attach = h.by_role("button", "Attach files or images").expect("attach");
    h.click_node(&attach);
    h.settle();
    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();

    assert_eq!(h.state().sent.len(), 1, "nothing was sent");
    assert!(h.state().design_comment_events.is_empty(), "no comment was marked sent");
    assert_eq!(chip_ids(&store), vec!["a".to_owned()], "the chip stays");
    assert!(
        super::all_texts(&h)
            .iter()
            .any(|t| t.contains("Remove some attachments to send the design elements you pointed at.")),
        "expected elements budget refusal sentence"
    );
}

/// ts: a chip added while markSent is pending stays after the send and isn't in that send's Design elements.txt
#[test]
fn a_chip_added_while_mark_sent_is_pending_stays_after_the_send_and_isnt_in_that_sends_design_elements_txt() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    host.defer_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert!(h.state().state.comment_send_pending);
    assert!(h.state().sent.is_empty());

    // A new chip arrives while markSent is still pending.
    store.borrow_mut().add("design-chat", "ws", element_chip("late", "Nav"), None, None);

    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save(
            s,
            Some(aiden_feature_composer::DesignCommentSendToken(1)),
            tx,
        );
    });
    h.settle();

    assert_eq!(h.state().sent.len(), 1);
    let elements = h.state().sent[0]
        .0
        .attachments
        .iter()
        .find(|a| a.name.as_str() == "Design elements.txt")
        .expect("Design elements.txt");
    let block = elements.text.as_deref().expect("elements block");
    assert!(block.contains("\"elementId\": \"a\""), "block was: {block}");
    assert!(!block.contains("\"late\""), "late chip leaked into send: {block}");
    assert_eq!(chip_ids(&store), vec!["late".to_owned()]);
}

/// ts: a send blocked by a failed markSent leaves every chip in place
#[test]
fn a_send_blocked_by_a_failed_mark_sent_leaves_every_chip_in_place() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    host.fail_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();

    assert_eq!(h.state().sent.len(), 0);
    assert_eq!(chip_ids(&store), vec!["a".to_owned()]);
}

/// ts: switching to another chat and back keeps the chips; a chat seen in another workspace loses them
#[test]
fn switching_to_another_chat_and_back_keeps_the_chips_a_chat_seen_in_another_workspace_loses_them() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let mut h = mount(design_host(std::rc::Rc::clone(&store), true, true, None));
    h.update(|s, _| aiden_feature_composer::sync_design_chip_workspace(s));
    // Switch to another chat.
    h.update(|s, _| {
        s.snap.chat_id = "other-chat".to_owned();
        aiden_feature_composer::sync_design_chip_workspace(s);
    });
    h.settle();
    // Switch back to design-chat: chips stay.
    h.update(|s, _| {
        s.snap.chat_id = "design-chat".to_owned();
        aiden_feature_composer::sync_design_chip_workspace(s);
    });
    h.settle();
    assert_eq!(chip_ids(&store), vec!["a".to_owned()]);

    // Seeing design-chat in another workspace clears its chips.
    h.update(|s, _| {
        s.snap.workspaces = vec![aiden_feature_composer::WorkspaceEntry::new("ws-2", "Other", 2)];
        s.snap.active_workspace_id = Some("ws-2".to_owned());
        aiden_feature_composer::sync_design_chip_workspace(s);
    });
    h.settle();
    assert!(chip_ids(&store).is_empty(), "the chips named the old workspace's frames");
}

/// ts: with the flag off or design mode off: no row, and a send carries no elements attachment
#[test]
fn with_the_flag_off_or_design_mode_off_no_row_and_a_send_carries_no_elements_attachment() {
    for (design_live, design_on) in [(false, true), (true, false)] {
        let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
        store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

        let mut host = design_host(std::rc::Rc::clone(&store), design_live, design_on, None);
        host.state.edit = rune::TextEdit::new("Hello");
        let mut h = mount(host);

        assert!(!button_labels(&h).iter().any(|l| l == "Remove PriceCard on /pricing"));
        let send = h.by_role("button", "Send message").expect("send");
        h.click_node(&send);
        h.settle();

        assert_eq!(h.state().sent.len(), 1);
        assert!(h.state().sent[0].0.attachments.is_empty());
        assert_eq!(
            chip_ids(&store),
            vec!["a".to_owned()],
            "the store is untouched; design mode decides when they clear"
        );
    }
}

/// ts: chips of only errors with no text send Please fix this error.
#[test]
fn chips_of_only_errors_with_no_text_send_please_fix_this_error() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", server_error_chip("x1", "web"), None, None);

    let mut h = mount(design_host(std::rc::Rc::clone(&store), true, true, None));
    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "Please fix this error.");

    h.update(|_, _| {
        store.borrow_mut().add("design-chat", "ws", server_error_chip("x1", "web"), None, None);
        store.borrow_mut().add("design-chat", "ws", server_error_chip("x2", "docs"), None, None);
    });
    h.settle();
    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert_eq!(h.state().sent.len(), 2);
    assert_eq!(h.state().sent[1].0.text, "Please fix these errors.");
}

/// ts: a send carries the error entry with its log lines in Design elements.txt
#[test]
fn a_send_carries_the_error_entry_with_its_log_lines_in_design_elements_txt() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", server_error_chip("x1", "web"), None, None);

    let mut host = design_host(store, true, true, None);
    host.state.edit = rune::TextEdit::new("fix it");
    let mut h = mount(host);

    assert!(button_labels(&h).iter().any(|l| l == "Remove web server stopped"));
    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();

    assert_eq!(h.state().sent.len(), 1);
    assert_eq!(h.state().sent[0].0.text, "fix it");
    let names: Vec<&str> = h.state().sent[0].0.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Design elements.txt"]);
    let block = h.state().sent[0].0.attachments[0].text.as_deref().expect("elements block");
    assert!(block.contains("\"note\": \"Fix this error\""), "block was: {block}");
    assert!(block.contains("EADDRINUSE"), "block was: {block}");
    assert!(block.contains("\"origin\": \"server\""), "block was: {block}");
}

#[test]
fn switching_chats_during_pending_design_comment_save_unblocks_new_chat_and_routes_to_original_chat() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let mut host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    host.state.edit = rune::TextEdit::new("for design-chat");
    host.defer_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    // Start sending in design-chat while markSent is pending asynchronously.
    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    assert!(h.state().state.comment_send_pending);
    assert!(h.state().sent_chats.is_empty());

    // Switch to other-chat (detaching the pending submission like desktop `key_composer_to_chat`).
    let mut detached = None;
    h.update(|s, _| {
        detached = aiden_feature_composer::detach_pending_send(s);
        s.snap.chat_id = "other-chat".to_owned();
        s.state.edit = rune::TextEdit::new("hello from other-chat");
    });
    h.settle();
    assert_eq!(
        detached.as_ref().map(|d| (d.chat_id.as_str(), d.submitted_text.as_str())),
        Some(("design-chat", "for design-chat")),
        "detach_pending_send captures the parked design-comment save"
    );
    assert!(!h.state().state.comment_send_pending, "switching chats clears comment_send_pending");

    // (a) The newly opened chat is not blocked and can send its own message.
    assert!(!states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
    let send_other = h.by_role("button", "Send message").expect("send in other-chat");
    h.click_node(&send_other);
    h.settle();
    assert_eq!(h.state().sent_chats.len(), 1);
    assert_eq!(h.state().sent_chats[0].0, "other-chat");
    assert_eq!(h.state().sent_chats[0].1.text, "hello from other-chat");

    // Leave an unsent draft in other-chat and clear recorded persists before design-chat settles.
    h.update(|s, _| {
        s.state.edit = rune::TextEdit::new("unsent draft in other-chat");
        s.persisted_drafts.clear();
    });
    h.settle();

    // Now design-chat's async comment save settles while other-chat is still open.
    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save(
            s,
            Some(aiden_feature_composer::DesignCommentSendToken(1)),
            tx,
        );
    });
    h.settle();

    // (b) The settled design-comment message goes to prepared.chat_id ("design-chat").
    assert_eq!(h.state().sent_chats.len(), 2);
    assert_eq!(h.state().sent_chats[1].0, "design-chat");
    assert_eq!(h.state().sent_chats[1].1.text, "for design-chat");
    let names: Vec<&str> = h.state().sent_chats[1].1.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, vec!["Design comments.txt", "Design elements.txt"]);
    assert!(chip_ids(&store).is_empty(), "design-chat's chip was taken and finished");
    assert!(h.state().design_comment_events.iter().any(|e| e == "done"));

    // (c) other-chat's unsent draft is untouched and persist_draft("") was NOT called for other-chat.
    assert_eq!(h.state().draft(), "unsent draft in other-chat");
    assert!(
        h.state().persisted_drafts.is_empty(),
        "persist_draft(\"\") must not run for other-chat, got: {:?}",
        h.state().persisted_drafts
    );
}

#[test]
fn rendering_composer_does_not_mutably_borrow_design_chip_store() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    store.borrow_mut().add("design-chat", "ws", element_chip("a", "PriceCard"), None, None);

    let host = design_host(std::rc::Rc::clone(&store), true, true, None);
    // Holding an immutable borrow across mount/render proves composer() never calls borrow_mut().
    let _guard = store.borrow();
    let h = mount(host);
    assert!(button_labels(&h).iter().any(|l| l == "Remove PriceCard on /pricing"));
}

#[test]
fn returning_to_original_chat_while_detached_comment_save_settles_keeps_new_draft() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    let mut host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    host.state.edit = rune::TextEdit::new("first message");
    host.defer_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    let send = h.by_role("button", "Send message").expect("send");
    h.click_node(&send);
    h.settle();
    let save_id = h.state().state.pending_comment_save.as_ref().expect("pending save").save_id;

    // Switch A -> B -> A and type new text in A before A's detached save settles.
    h.update(|s, _| {
        let _ = aiden_feature_composer::detach_pending_send(s);
        s.snap.chat_id = "other-chat".to_owned();
    });
    h.update(|s, _| {
        s.snap.chat_id = "design-chat".to_owned();
        s.state.edit = rune::TextEdit::new("new draft typed after return");
        s.persisted_drafts.clear();
    });
    h.settle();

    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save_by_id(
            s,
            save_id,
            Some(aiden_feature_composer::DesignCommentSendToken(1)),
            tx,
        );
    });
    h.settle();

    assert_eq!(h.state().sent_chats.len(), 1);
    assert_eq!(h.state().sent_chats[0].0, "design-chat");
    assert_eq!(h.state().sent_chats[0].1.text, "first message");
    assert_eq!(h.state().draft(), "new draft typed after return");
    assert!(h.state().persisted_drafts.is_empty());
}

#[test]
fn concurrent_design_comment_saves_in_two_chats_do_not_swap_and_failed_detached_send_toasts() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    let mut host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    host.state.edit = rune::TextEdit::new("msg-A");
    host.defer_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    // Start save in chat A.
    let send_a = h.by_role("button", "Send message").expect("send A");
    h.click_node(&send_a);
    h.settle();
    let save_a = *h.state().pending_design_comment_save_ids.first().expect("host received save_id A");

    // Switch to chat B and start save in chat B (with its own queued design comment tray).
    h.update(|s, _| {
        let _ = aiden_feature_composer::detach_pending_send(s);
        s.snap.chat_id = "chat-B".to_owned();
        if let Some(tray) = s.design_comment_tray.as_mut() {
            tray.chat_id = "chat-B".to_owned();
        }
        s.state.edit = rune::TextEdit::new("msg-B");
        s.defer_next_design_comment_mark_sent = true;
    });
    h.settle();
    let send_b = h.by_role("button", "Send message").expect("send B");
    h.click_node(&send_b);
    h.settle();
    let save_b = *h.state().pending_design_comment_save_ids.get(1).expect("host received save_id B");
    assert_ne!(save_a, save_b);

    // Unkeyed settle_design_comment_save refuses to guess/swap when >1 save is in flight.
    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save(
            s,
            Some(aiden_feature_composer::DesignCommentSendToken(99)),
            tx,
        );
    });
    h.settle();
    assert!(h.state().state.comment_send_pending);
    assert!(h.state().sent_chats.is_empty());

    // Detached A answers FIRST while B is still active: A fails & toasts, and B stays pending.
    h.update(|s, tx| {
        s.fail_next_send = Some("background send failed".to_owned());
        aiden_feature_composer::settle_design_comment_save_by_id(
            s,
            save_a,
            Some(aiden_feature_composer::DesignCommentSendToken(1)),
            tx,
        );
    });
    h.settle();
    assert!(h.state().state.comment_send_pending, "B must remain pending after detached A settles first");
    assert!(h.state().sent_chats.is_empty());
    assert!(
        h.state().toasts.iter().any(|t| t.contains("background send failed")),
        "expected toast for failed detached send, got: {:?}",
        h.state().toasts
    );

    // Now B settles via its own save_id (only one save in flight left) and sends to chat-B.
    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save_by_id(
            s,
            save_b,
            Some(aiden_feature_composer::DesignCommentSendToken(2)),
            tx,
        );
    });
    h.settle();
    assert!(!h.state().state.comment_send_pending);
    assert_eq!(h.state().sent_chats.len(), 1);
    assert_eq!(h.state().sent_chats[0].0, "chat-B");
    assert_eq!(h.state().sent_chats[0].1.text, "msg-B");
}

#[test]
fn detached_save_succeeding_first_routes_token_to_chat_a_and_same_chat_for_chat_noops_when_ambiguous() {
    let store = std::rc::Rc::new(std::cell::RefCell::new(aiden_feature_composer::DesignElementChipStore::new()));
    let mut host = design_host(std::rc::Rc::clone(&store), true, true, Some(simple_comment_tray(false)));
    host.state.edit = rune::TextEdit::new("msg-A");
    host.defer_next_design_comment_mark_sent = true;
    let mut h = mount(host);

    // Start save A in design-chat.
    let send_a = h.by_role("button", "Send message").expect("send A");
    h.click_node(&send_a);
    h.settle();
    let save_a = *h.state().pending_design_comment_save_ids.first().expect("save_id A");

    // Switch to chat-B and start save B.
    h.update(|s, _| {
        let _ = aiden_feature_composer::detach_pending_send(s);
        s.snap.chat_id = "chat-B".to_owned();
        if let Some(tray) = s.design_comment_tray.as_mut() {
            tray.chat_id = "chat-B".to_owned();
        }
        s.state.edit = rune::TextEdit::new("msg-B");
        s.defer_next_design_comment_mark_sent = true;
    });
    h.settle();
    let send_b = h.by_role("button", "Send message").expect("send B");
    h.click_node(&send_b);
    h.settle();
    let save_b = *h.state().pending_design_comment_save_ids.get(1).expect("save_id B");

    // Detached A succeeds FIRST while B is still pending: routes token 1 to design-chat.
    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save_by_id(
            s,
            save_a,
            Some(aiden_feature_composer::DesignCommentSendToken(1)),
            tx,
        );
    });
    h.settle();
    assert!(h.state().state.comment_send_pending, "B stays pending while A completes");
    assert_eq!(h.state().sent_chats.len(), 1);
    assert_eq!(h.state().sent_chats[0].0, "design-chat");
    assert_eq!(h.state().sent_chats[0].1.text, "msg-A");
    assert_eq!(
        h.state().finished_design_comment_tokens,
        vec![(aiden_feature_composer::DesignCommentSendToken(1), true)]
    );

    // Return to design-chat (detaching B) and start two saves for chat-B's sibling test:
    // detach save_b, switch back to chat-B, start a second save in chat-B so two saves exist for chat-B.
    h.update(|s, _| {
        let _ = aiden_feature_composer::detach_pending_send(s);
        s.state.edit = rune::TextEdit::new("msg-B-2");
        s.defer_next_design_comment_mark_sent = true;
    });
    h.settle();
    let send_b2 = h.by_role("button", "Send message").expect("send B2");
    h.click_node(&send_b2);
    h.settle();
    let save_b2 = *h.state().pending_design_comment_save_ids.get(2).expect("save_id B2");

    // Ambiguous settle_design_comment_save_for_chat("chat-B") must no-op when 2 saves exist for chat-B.
    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save_for_chat(
            s,
            "chat-B",
            Some(aiden_feature_composer::DesignCommentSendToken(99)),
            tx,
        );
    });
    h.settle();
    assert!(h.state().state.comment_send_pending);
    assert_eq!(h.state().sent_chats.len(), 1);

    // Keyed settles still resolve both cleanly.
    h.update(|s, tx| {
        aiden_feature_composer::settle_design_comment_save_by_id(
            s,
            save_b,
            Some(aiden_feature_composer::DesignCommentSendToken(2)),
            tx,
        );
        aiden_feature_composer::settle_design_comment_save_by_id(
            s,
            save_b2,
            Some(aiden_feature_composer::DesignCommentSendToken(3)),
            tx,
        );
    });
    h.settle();
    assert!(!h.state().state.comment_send_pending);
    assert_eq!(h.state().sent_chats.len(), 3);
    assert_eq!(h.state().sent_chats[1].0, "chat-B");
    assert_eq!(h.state().sent_chats[1].1.text, "msg-B");
    assert_eq!(h.state().sent_chats[2].0, "chat-B");
    assert_eq!(h.state().sent_chats[2].1.text, "msg-B-2");
}

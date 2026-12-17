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

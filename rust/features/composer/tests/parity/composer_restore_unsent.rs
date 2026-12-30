//! port-of: renderer/components/composer-restore-unsent.test.tsx

use aiden_composer_core::draft_store::{DraftChips, DraftStore, MemoryDraftStorage, StageOptions};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{STAGED_TEXT_NOTICE, deliver_draft};
use aiden_protocol::{Attachment, AttachmentKind};
use pretty_assertions::assert_eq;

use super::{all_texts, mount};

const CHAT: &str = "chat-1";

fn notes() -> Attachment {
    Attachment {
        id: "notes".to_owned(),
        name: "notes.txt".into(),
        mime_type: "text/plain".to_owned(),
        kind: AttachmentKind::Text,
        size: 12.0,
        data: None,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: Some("remember".into()),
        extra: Default::default(),
    }
}

/// ts: an open composer takes back both the text and the attachments of a cancelled send
#[test]
fn an_open_composer_takes_back_the_text_and_the_attachments_of_a_cancelled_send() {
    // Adapted: the first-send freeze (readOnly while the send is pending) is the shell's
    // pending-chat state; this checks what the composer itself takes back.
    let mut store = DraftStore::new(MemoryDraftStorage::default());
    let mut h = mount(FakeComposerHost::new());
    store.mount(CHAT);
    let delivery = store
        .restore_unsent_message(CHAT, "Fix the login bug", &[notes()], &[], &DraftChips::default())
        .expect("delivered live");
    h.update(|s, _| deliver_draft(s, delivery));
    h.settle();
    assert_eq!(h.state().draft(), "Fix the login bug");
    assert!(all_texts(&h).iter().any(|t| t == "notes.txt"), "the attachment is back in the composer");
    assert_eq!(store.take_attachment_seed(CHAT), None, "nothing is left waiting for a later mount");
}

/// ts: staged text says a visual added it unless the stager asks for no notice
#[test]
fn staged_text_says_a_visual_added_it_unless_the_stager_asks_for_no_notice() {
    let mut store = DraftStore::new(MemoryDraftStorage::default());
    let mut h = mount(FakeComposerHost::new());
    store.mount(CHAT);
    let quiet = store
        .stage_text(CHAT, "Make a page", StageOptions { notice: Some(None), once: false })
        .expect("delivered live");
    h.update(|s, _| deliver_draft(s, quiet));
    h.settle();
    assert_eq!(h.state().draft(), "Make a page");
    assert!(h.state().toasts.is_empty());
    let visual = store.stage_text(CHAT, "Drill into EMEA", StageOptions::default()).expect("delivered live");
    h.update(|s, _| deliver_draft(s, visual));
    h.settle();
    assert_eq!(h.state().toasts, [STAGED_TEXT_NOTICE]);
    assert_eq!(h.state().draft(), "Make a page\n\nDrill into EMEA");
}

/// ts: with no composer open, the message waits for the next one
#[test]
fn with_no_composer_open_the_message_waits_for_the_next_one() {
    let mut store = DraftStore::new(MemoryDraftStorage::default());
    assert_eq!(store.restore_unsent_message(CHAT, "Fix the login bug", &[notes()], &[], &DraftChips::default()), None);
    // The next composer opens on the stored draft and its attachment seed.
    let mut host = FakeComposerHost::new();
    host.state.edit = rune::TextEdit::new(&store.load(CHAT).text);
    host.state.attachments = store.take_attachment_seed(CHAT).unwrap_or_default();
    store.mount(CHAT);
    let h = mount(host);
    assert_eq!(h.state().draft(), "Fix the login bug");
    assert!(all_texts(&h).iter().any(|t| t == "notes.txt"));
}

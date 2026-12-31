//! port-of: main/handlers/attachments.contract.test.ts

pub(crate) mod by_path;

use std::path::{Path, PathBuf};

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, ComposerHost as _, request_attach, submit};
use aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE;

const BUSY: &str = "Another attachment request is already running for this window.";

fn launch() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Attachments"));
    app.finish_lm_studio_onboarding();
    app
}

fn notes(dir: &Path, count: usize) -> Vec<PathBuf> {
    (0..count)
        .map(|i| {
            let path = dir.join(format!("note-{i}.txt"));
            std::fs::write(&path, format!("note {i}")).expect("write a note");
            path
        })
        .collect()
}

fn icon() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png")).expect("the app icon")
}

fn attached(app: &AppHarness) -> Vec<String> {
    app.state().composer.attachments.iter().map(|a| a.name.to_string()).collect()
}

/// Waits for the thread that reads a pasted, picked or dropped file.
fn files_read(app: &mut AppHarness) {
    app.wait_until("the files to be read", |a| !a.state().composer.attach_op.is_busy());
}

/// ts: attachment IPC combines native selection and bounded reading in main
#[test]
fn attachment_ipc_combines_native_selection_and_bounded_reading_in_main() {
    let mut app = launch();
    let files = notes(app.workspace_dir(), MAX_ATTACHMENTS_PER_MESSAGE + 2);

    // One press opens the native dialog, and the files it returns are read there and then.
    app.h.update(request_attach);
    app.wait_until("the file dialog", |a| a.h.rt.file_dialog().is_some());
    assert!(attached(&app).is_empty());
    app.h.rt.resolve_file_dialog_files(Some(files)).expect("answer the dialog");
    app.wait_until("the picked files", |a| !attached(a).is_empty());

    let names: Vec<String> = (0..MAX_ATTACHMENTS_PER_MESSAGE).map(|i| format!("note-{i}.txt")).collect();
    assert_eq!(attached(&app), names, "no more than the message has room for");
    assert_eq!(app.state().composer.attachments[0].text.as_ref().map(ToString::to_string).as_deref(), Some("note 0"));
    assert!(app.has_text("2 selected files were skipped because of the attachment limit or model support."));
}

/// ts: every attachment ingestion channel uses process-owned owner-bound admission
#[test]
fn every_attachment_ingestion_channel_uses_process_owned_owner_bound_admission() {
    let mut app = launch();
    let files = notes(app.workspace_dir(), 1);

    // While this window's one admission is taken, a picker, a drop and a paste are all refused.
    let held = app.state().quick_chat_bridge.attachment_admission().acquire("main", 1, 1).expect("the window's lease");
    app.h.update(request_attach);
    assert!(app.h.rt.file_dialog().is_none(), "no dialog opens without room to read what it returns");
    assert!(app.has_text(BUSY));
    let dropped = files.clone();
    app.h.update(move |s, _| s.attach_paths(&dropped));
    files_read(&mut app);
    app.h.update(|s, _| s.paste_image(&icon()));
    files_read(&mut app);
    assert!(attached(&app).is_empty());

    // Released, each channel reads again, and gives its own room back.
    held.release();
    app.h.update(move |s, _| {
        s.attach_paths(&files);
        assert!(s.composer.attach_op.is_busy(), "the file is read beside the window");
        // Another one meanwhile is refused aloud.
        s.paste_image(&icon());
    });
    app.wait_until("the dropped file", |a| attached(a) == ["note-0.txt"]);
    assert!(app.has_text("Wait for the current attachments to finish loading."));
    app.h.update(|s, _| s.paste_image(&icon()));
    app.wait_until("the pasted image", |a| attached(a) == ["note-0.txt", "Pasted image.png"]);

    // A picker keeps its room while its dialog is open. Leaving the chat drops what it returns.
    app.h.update(request_attach);
    app.wait_until("the file dialog", |a| a.h.rt.file_dialog().is_some());
    let admission = app.state().quick_chat_bridge.attachment_admission().clone();
    assert_eq!(admission.acquire("main", 1, 1).err().as_deref(), Some(BUSY));
    app.h.update(|s, _| s.composer.attach_op.cancel());
    let late = notes(app.workspace_dir(), 2);
    app.h.rt.resolve_file_dialog_files(Some(late)).expect("answer the dialog");
    app.pump();
    assert_eq!(attached(&app), ["note-0.txt", "Pasted image.png"]);
    assert!(admission.acquire("main", 1, 1).is_ok(), "the closed dialog gave its room back");
}

/// Rust-only: `submit` of `composer.tsx` holds a message whose file is still being read.
#[test]
fn a_message_waits_for_the_file_dropped_on_it() {
    const WAIT: &str = "Wait for the selected attachments to finish loading before sending.";
    let mut app = launch();
    let files = notes(app.workspace_dir(), 1);
    let asked = |app: &AppHarness| {
        let requests = app.provider.requests();
        requests
            .iter()
            .map(|r| aiden_json::to_string(&r.body))
            .filter(|body| body.contains("Summarise this"))
            .collect::<Vec<_>>()
    };

    // The file's answer reaches the window only after this update, so the send is always too early.
    app.fill(COMPOSER_INPUT_KEY, "Summarise this");
    let dropped = files.clone();
    app.h.update(move |s, tx| {
        s.attach_paths(&dropped);
        submit(s, tx);
        assert!(!s.composer.sending);
        assert_eq!(s.composer.edit.text, "Summarise this");
        assert_eq!(s.composer.client_send_blocked_reason.as_deref(), Some(WAIT));
    });
    app.wait_until("the dropped file", |a| attached(a) == ["note-0.txt"]);
    assert!(!app.has_text(WAIT), "the reason goes with the wait");
    assert!(app.state().transcript.messages.is_empty());
    assert!(asked(&app).is_empty(), "nothing was sent without the file");

    app.press("Enter");
    app.wait_until("the reply", |a| a.has_text(E2E_ASSISTANT_RESPONSE));
    let asked = asked(&app);
    let replies: Vec<_> = asked.iter().filter(|body| !body.contains("Write a concise title")).collect();
    assert_eq!(replies.len(), 1);
    assert!(replies[0].contains("note 0"), "the message carries its file: {replies:?}");
    let sent: Vec<_> =
        app.state().transcript.messages.iter().filter(|m| m.content.contains("Summarise this")).collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].attachments.as_ref().map(Vec::len), Some(1));

    // A chat left while its file is read takes the reason with it.
    app.fill(COMPOSER_INPUT_KEY, "And this");
    app.h.update(move |s, tx| {
        s.attach_paths(&files);
        submit(s, tx);
        assert!(s.composer.client_send_blocked_reason.is_some());
        s.new_chat(None);
        assert_eq!(s.composer.client_send_blocked_reason, None);
    });
    app.pump();
    assert!(attached(&app).is_empty() && !app.has_text(WAIT));
}

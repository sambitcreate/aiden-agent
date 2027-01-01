//! Rust-only: PDFs in a message (v0.75.0, #1202), from the file to the saved message and back.

mod preview;
mod requests;

use std::path::{Path, PathBuf};

use aiden_desktop::quick_chat::view::INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, COMPOSER_KEY, request_attach};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shell_core::quick_chat::QuickChatOpenSource;
use aiden_shell_core::route::Route;
use aiden_testkit::pdf::{locked_pdf, pdf};
use base64::Engine as _;

fn launch() -> AppHarness {
    launch_with(Options::default())
}

fn launch_with(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options.with_workspace("PDFs"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app
}

fn write(app: &AppHarness, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
    let path = app.workspace_dir().join(name);
    std::fs::write(&path, bytes).expect("write a file");
    path
}

fn attached(app: &AppHarness) -> Vec<(String, AttachmentKind)> {
    app.state().composer.attachments.iter().map(|a| (a.name.to_string(), a.kind)).collect()
}

fn document(name: &str) -> (String, AttachmentKind) {
    (name.to_owned(), AttachmentKind::Document)
}

fn drop_on_composer(app: &mut AppHarness, paths: Vec<PathBuf>) {
    // The message box moves while the setup dialog leaves, and a drop beside it is lost.
    app.h.settle();
    let rect = app.h.by_key(COMPOSER_KEY).expect("the composer").info.rect;
    app.h.rt.drop_files(paths, Some((rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)));
    app.wait_until("the files to be read", |a| !a.state().composer.attach_op.is_busy());
}

/// What the catalog says the chosen model reads.
fn model_reads(app: &mut AppHarness, vision: Option<bool>, kinds: &[&str]) {
    let kinds: Vec<String> = kinds.iter().map(|kind| (*kind).to_owned()).collect();
    app.h.update(|s, _| {
        let chosen = s.providers.selection.clone();
        let facts = s.providers.models_info.get_or_insert_with(Default::default);
        let model = facts.entry(chosen.provider_id).or_default().entry(chosen.model).or_default();
        model.vision = vision;
        model.input_modalities = Some(kinds);
        s.sync();
    });
    app.pump();
}

/// The saved message with these words.
fn saved(app: &AppHarness, words: &str) -> Option<serde_json::Value> {
    let folder = std::fs::read_dir(app.paths().user_data.join("chats")).ok()?;
    folder.flatten().find_map(|file| {
        let chat: serde_json::Value = serde_json::from_slice(&std::fs::read(file.path()).ok()?).ok()?;
        chat.get("messages")?.as_array()?.iter().find(|message| message["content"] == words).cloned()
    })
}

fn bytes_of(attachment: &Attachment) -> Vec<u8> {
    let data = attachment.data.as_deref().expect("its bytes");
    base64::engine::general_purpose::STANDARD.decode(data).expect("base64")
}

#[test]
fn pdfs_are_picked_dropped_and_pasted_and_the_chip_says_how_the_model_reads_them() {
    let mut app = launch();
    let report = write(&app, "report.pdf", pdf(&["The plan"]));
    app.h.update(request_attach);
    app.wait_until("the file dialog", |a| a.h.rt.file_dialog().is_some());
    app.h.rt.resolve_file_dialog_files(Some(vec![report])).expect("answer the dialog");
    app.wait_until("the picked file", |a| attached(a) == [document("report.pdf")]);

    let notes = write(&app, "notes", pdf(&["No ending"]));
    drop_on_composer(&mut app, vec![notes]);
    app.wait_until("the dropped file", |a| attached(a) == [document("report.pdf"), document("notes")]);
    let copied = write(&app, "copied.pdf", pdf(&["From the Finder"]));
    app.h.focus(COMPOSER_INPUT_KEY);
    app.h.rt.paste_content(rune::ClipboardContent::default().with_files([copied]));
    app.wait_until("the pasted file", |a| {
        attached(a) == [document("report.pdf"), document("notes"), document("copied.pdf")]
    });

    let size = app.state().composer.attachments[0].size;
    for (vision, kinds, reads) in [
        // The server of this profile has the Completions API, which takes no PDF.
        (Some(true), &["text", "image", "pdf"][..], "Text only"),
        (Some(false), &["text"][..], "Text only"),
        (Some(true), &["text", "image"][..], "Text only"),
        (None, &["text", "pdf"][..], "Text only"),
    ] {
        model_reads(&mut app, vision, kinds);
        assert!(app.has_text(&format!("{size} B · {reads}")), "{vision:?} {kinds:?}");
    }
    app.h.update(|s, _| {
        s.providers.models_info = None;
        s.sync();
    });
    app.pump();
    assert!(app.has_text(&format!("{size} B · PDF")), "nothing is claimed about a model nobody knows");

    app.click_button("Remove notes");
    assert_eq!(attached(&app), [document("report.pdf"), document("copied.pdf")]);
}

/// What the context meter says, in percent.
fn context_used(app: &AppHarness) -> u32 {
    let meter = app.starting_with("button", "Context usage, ").expect("the context meter");
    let said = meter.name().expect("its name").trim_start_matches("Context usage, ").to_owned();
    said.split(' ').next().and_then(|percent| percent.parse().ok()).expect("a number")
}

/// The meter knows a PDF before it is sent: a model that reads text gets at most 100,000 characters.
#[test]
fn the_context_meter_counts_an_attached_pdf() {
    let mut app = launch();
    app.send("Hello");
    app.wait_until("the first reply", |a| saved(a, "Hello").is_some() && a.button("Stop generating").is_none());
    app.wait_until("the meter", |a| a.starting_with("button", "Context usage, ").is_some());
    let before = context_used(&app);
    let mut long = pdf(&["The plan"]);
    long.resize(200_000, b' ');
    let long = write(&app, "long.pdf", long);
    drop_on_composer(&mut app, vec![long]);
    app.wait_until("the meter counts the PDF", |a| context_used(a) >= before + 10);
}

#[test]
fn a_pdf_that_cannot_be_used_is_refused_with_its_reason() {
    let mut app = launch();
    let mut huge = pdf(&["Long"]);
    huge.resize(8 * 1024 * 1024 + 1, b' ');
    for (name, bytes, refusal) in [
        ("fake.pdf", b"words".to_vec(), "fake.pdf doesn't look like a valid PDF file."),
        ("empty.pdf", Vec::new(), "empty.pdf is empty and can't be attached as a PDF."),
        ("locked.pdf", locked_pdf(&["Pay"]), "locked.pdf is password-protected. Please attach an unlocked copy."),
        ("huge.pdf", huge, "huge.pdf is too large to attach (max 8 MB)."),
    ] {
        let path = write(&app, name, bytes);
        drop_on_composer(&mut app, vec![path]);
        app.wait_until(refusal, |a| a.has_text(refusal));
    }
    let mut half = pdf(&["Half"]);
    half.resize(6 * 1024 * 1024, b' ');
    let three = ["one.pdf", "two.pdf", "three.pdf"].map(|name| write(&app, name, &half)).to_vec();
    drop_on_composer(&mut app, three);
    app.wait_until("the limit", |a| a.has_text("The selected attachments exceed the 16 MB batch limit."));
    assert_eq!(attached(&app), []);
}

/// A draft's PDF stays with its chat, waits in the queue, and comes back from an early Stop and to
/// "Edit in fork" with its bytes.
#[test]
fn a_pdf_stays_with_its_words_through_draft_queue_stop_and_edit() {
    let mut app = launch();
    let bytes = pdf(&["The plan"]);
    let report = write(&app, "report.pdf", &bytes);

    app.send("Hello");
    app.wait_until("the first reply", |a| saved(a, "Hello").is_some() && a.button("Stop generating").is_none());
    let chat = app.state().open_chat_id().expect("the chat").to_owned();
    drop_on_composer(&mut app, vec![report.clone()]);
    app.h.update(|s, _| s.navigate(Route::Home));
    app.pump();
    assert_eq!(attached(&app), [], "another chat doesn't show it");
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: chat.clone() }));
    app.pump();
    assert_eq!(attached(&app), [document("report.pdf")]);

    // Stopped before a word came: the prompt is a draft again, with its PDF.
    app.provider.hold_completions_silently();
    app.send("Read this");
    app.wait_until("running", |a| a.button("Stop generating").is_some() && saved(a, "Read this").is_some());
    let stored = saved(&app, "Read this").expect("the message");
    let file = &stored["attachments"][0];
    assert_eq!((file["kind"].as_str(), file["name"].as_str()), (Some("document"), Some("report.pdf")));
    assert!(file["sha256"].is_string() && file["data"].is_null(), "the bytes are kept beside the chat: {file}");
    assert_eq!(attached(&app), []);
    app.click_button("Stop generating");
    app.wait_until("the prompt is back", |a| a.state().composer.edit.text == "Read this");
    assert_eq!(attached(&app), [document("report.pdf")]);
    assert_eq!(bytes_of(&app.state().composer.attachments[0]), bytes);
    assert!(saved(&app, "Read this").is_none());

    // Queued behind a reply, it goes with its message.
    app.h.update(|s, _| s.composer.attachments.clear());
    app.send("Wait for me");
    app.wait_until("the held reply", |a| a.button("Stop generating").is_some());
    drop_on_composer(&mut app, vec![report]);
    app.fill(COMPOSER_INPUT_KEY, "Then read this");
    app.wait_until("the queue button", |a| a.button("Queue message").is_some());
    app.press("Enter");
    app.wait_until("queued", |a| a.state().composer_snap.queued.len() == 1);
    let waiting = app.state().composer_snap.queued[0].attachments.clone();
    assert_eq!(waiting.iter().map(|a| a.kind).collect::<Vec<_>>(), [AttachmentKind::Document]);
    app.provider.release_completions();
    app.wait_until("the queued message", |a| {
        saved(a, "Then read this").is_some() && a.button("Stop generating").is_none()
    });
    assert_eq!(saved(&app, "Then read this").expect("the message")["attachments"][0]["kind"], "document");

    app.wait_until("the prompts can be edited", |a| {
        a.all("button").into_iter().filter(|node| node.name() == Some("Edit in fork")).count() == 3
    });
    let buttons: Vec<_> = app.all("button").into_iter().filter(|node| node.name() == Some("Edit in fork")).collect();
    app.h.focus(&buttons[2].info.key.clone().expect("a key"));
    app.h.press("Space");
    app.wait_until("the fork opens", |a| a.state().open_chat_id().is_some_and(|id| id != chat));
    assert_eq!(app.state().composer.edit.text, "Then read this");
    assert_eq!(attached(&app), [document("report.pdf")]);
    assert_eq!(bytes_of(&app.state().composer.attachments[0]), bytes);
}

fn open_quick_chat(app: &mut AppHarness) {
    app.h.update(|s, _| assert!(aiden_desktop::quick_chat::toggle(s, QuickChatOpenSource::Command)));
    app.pump();
    assert!(app.quick_chat.by_key(INPUT_KEY).is_some(), "Quick Chat is open");
}

fn pick_in_quick_chat(app: &mut AppHarness, path: &Path) {
    app.quick_chat.update(aiden_desktop::quick_chat::state::handle_pick_attachments);
    app.wait_until("the file dialog", |a| a.quick_chat.rt.file_dialog().is_some());
    app.quick_chat.rt.resolve_file_dialog_files(Some(vec![path.to_owned()])).expect("answer the dialog");
    app.pump();
}

#[test]
fn quick_chat_takes_a_pdf_too() {
    let mut app = launch();
    let report = write(&app, "report.pdf", pdf(&["The plan"]));
    open_quick_chat(&mut app);
    pick_in_quick_chat(&mut app, &report);
    let files = &app.quick_chat.state().state.attachments;
    let kinds: Vec<_> = files.iter().map(|file| (file.kind.as_str(), file.data.is_some())).collect();
    assert_eq!(kinds, [("document", true)]);
}

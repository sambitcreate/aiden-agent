//! port-of: main/handlers/attachments.contract.test.ts
//!
//! Pictures for a model that can't see them: a pasted one becomes a private file, a picked or
//! dropped one stays where it is, and the message names the path.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, ComposerHost as _, request_attach};
use aiden_protocol::AttachmentKind;

use super::files_read;
use crate::lmstudio_chat_attachments::{paste_clipboard_image, safe_png_bytes};

/// The chat's model reads text only (or pictures again).
pub(crate) fn set_vision(app: &mut AppHarness, sees: bool) {
    app.h.update(move |s, _| {
        let info = s.providers.models_info.as_mut().expect("the models");
        info.values_mut().flat_map(|models| models.values_mut()).for_each(|model| model.vision = Some(sees));
        s.sync();
    });
    app.pump();
    assert_eq!(app.state().composer_snap.text_only_model, !sees);
}

fn launch() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Pictures"));
    app.finish_lm_studio_onboarding();
    app
}

/// The files in the app's folder for pasted pictures, which is the only thing it puts in the
/// temporary folder.
fn staged(app: &AppHarness) -> Vec<PathBuf> {
    let list = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir).expect("a folder").map(|entry| entry.expect("an entry").path()).collect()
    };
    let folders = list(&app.root().join("tmp"));
    assert!(folders.len() <= 1, "{folders:?}");
    folders.iter().flat_map(|folder| list(folder)).collect()
}

fn named_path(app: &AppHarness, index: usize) -> PathBuf {
    let attachment = &app.state().composer.attachments[index];
    assert_eq!((attachment.kind, attachment.mime_type.as_str()), (AttachmentKind::Text, "text/plain"));
    assert!(attachment.data.is_none(), "the picture itself stays out of the message");
    let text = attachment.text.as_ref().expect("text").to_string();
    PathBuf::from(text.strip_prefix("Image file path: ").expect("the path"))
}

/// ts: non-vision attachment ingestion stages clipboard images and forwards includeImages to picked/dropped reads
#[test]
fn a_model_that_cant_see_gets_the_paths_of_pictures() {
    let mut app = launch();
    set_vision(&mut app, false);
    let png = safe_png_bytes();

    paste_clipboard_image(&mut app, &png, "");
    files_read(&mut app);
    let pasted = named_path(&app, 0);
    assert_eq!(app.state().composer.attachments[0].name.to_string(), "Pasted image.png");
    assert_eq!(staged(&app), std::slice::from_ref(&pasted));
    assert_eq!(std::fs::read(&pasted).expect("the picture"), png);
    let mode = |path: &Path| std::fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(&pasted), 0o600);
    assert_eq!(mode(pasted.parent().expect("its folder")), 0o700);

    // Picked and dropped pictures are files already: nothing is copied.
    let picture = app.workspace_dir().join("diagram.png");
    std::fs::write(&picture, &png).expect("write a picture");
    app.h.update(request_attach);
    app.wait_until("the file dialog", |a| a.h.rt.file_dialog().is_some());
    app.h.rt.resolve_file_dialog_files(Some(vec![picture.clone()])).expect("answer the dialog");
    files_read(&mut app);
    assert_eq!(named_path(&app, 1), picture);
    let dropped = picture.clone();
    app.h.update(move |s, _| s.attach_paths(&[dropped]));
    files_read(&mut app);
    assert_eq!(named_path(&app, 2), picture);
    assert_eq!(staged(&app).len(), 1);

    // The model reads the paths, and never the bytes.
    app.send("What is on these?");
    app.wait_until("the answer", |a| a.has_text(E2E_ASSISTANT_RESPONSE));
    let requests = app.provider.requests();
    let asked = requests.iter().map(|r| aiden_json::to_string(&r.body)).find(|body| {
        // The request for the chat's title names the message too.
        body.contains("What is on these?") && !body.contains("Write a concise title")
    });
    let asked = asked.expect("the request");
    assert!(asked.contains(&format!("Image file path: {}", pasted.display())), "{asked}");
    assert!(asked.contains(&format!("Image file path: {}", picture.display())), "{asked}");
    assert!(!asked.contains("image_url"), "{asked}");
    assert!(pasted.exists(), "the agent may read it later");

    // With a model that sees, the picture itself goes along as before.
    set_vision(&mut app, true);
    paste_clipboard_image(&mut app, &png, "");
    files_read(&mut app);
    assert_eq!(app.state().composer.attachments[0].kind, AttachmentKind::Image);
    assert_eq!(staged(&app).len(), 1);
}

/// rust-only: a paste the message does not take leaves no file.
#[test]
fn a_refused_paste_leaves_no_picture_behind() {
    let mut app = launch();
    set_vision(&mut app, false);

    // Not a picture at all.
    app.h.update(|s, _| s.paste_image(b"not a picture"));
    files_read(&mut app);
    assert!(app.has_text("Clipboard image bytes do not match the declared image type."));
    // Another read holds the window's room.
    let held = app.state().quick_chat_bridge.attachment_admission().acquire("main", 1, 1).expect("the window's lease");
    app.h.update(|s, _| s.paste_image(&safe_png_bytes()));
    files_read(&mut app);
    held.release();
    assert!(staged(&app).is_empty() && app.state().composer.attachments.is_empty());

    // The message was sent while the picture was written: it goes again.
    app.h.update(|s, _| {
        s.composer.sending = true;
        s.paste_image(&safe_png_bytes());
    });
    files_read(&mut app);
    app.h.update(|s, _| s.composer.sending = false);
    assert!(app.has_text("1 clipboard image was skipped because of the attachment limit or model support."));
    assert!(staged(&app).is_empty() && app.state().composer.attachments.is_empty());
}

/// rust-only: the start clears pictures older than a day (main/index.ts:3739) and keeps newer ones.
#[test]
fn a_start_clears_old_pasted_pictures() {
    let mut app = launch();
    set_vision(&mut app, false);
    paste_clipboard_image(&mut app, &safe_png_bytes(), "");
    files_read(&mut app);
    let kept = named_path(&app, 0);
    let old = kept.with_file_name("pasted-1-00000000.png");
    std::fs::write(&old, b"old").expect("an old picture");
    let file = std::fs::File::options().write(true).open(&old).expect("open");
    // The app's clock is a fake one: the sweep counts from it.
    let now = aiden_core::Clock::now_ms(&*app.clock);
    let at = |ms: i64| SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).expect("a time"));
    file.set_modified(at(now - 25 * 60 * 60 * 1000)).expect("an old time");
    std::fs::File::options().write(true).open(&kept).expect("open").set_modified(at(now)).expect("a new time");

    let mut app = app.relaunch();
    app.wait_until("the sweep", |_| !old.exists());
    assert_eq!(staged(&app), [kept]);
}

/// rust-only: a picture attached before the switch is never sent to a model that can't see, neither
/// from the box (renderer/components/composer.tsx:3410) nor from the queue
/// (renderer/main/chat-pane.tsx:3564). The model would answer without it.
#[test]
fn pictures_attached_before_the_switch_wait_for_a_model_that_can_see() {
    let mut app = launch();
    let asked = |app: &AppHarness, words: &str| {
        let requests = app.provider.requests();
        let bodies = requests.iter().map(|r| aiden_json::to_string(&r.body));
        bodies.filter(|body| body.contains(words) && !body.contains("Write a concise title")).count()
    };

    paste_clipboard_image(&mut app, &safe_png_bytes(), "");
    files_read(&mut app);
    set_vision(&mut app, false);
    app.send("Describe the first picture");
    assert!(app.has_text("Switch to a vision-capable model before sending these images."));
    assert_eq!(app.state().composer.edit.text, "Describe the first picture");
    assert_eq!(app.state().composer.attachments[0].kind, AttachmentKind::Image);
    assert_eq!(asked(&app, "Describe the first picture"), 0);

    set_vision(&mut app, true);
    app.provider.hold_completions();
    app.press("Enter");
    app.wait_until("the held response", |a| a.button("Stop generating").is_some());
    paste_clipboard_image(&mut app, &safe_png_bytes(), "");
    files_read(&mut app);
    app.fill(COMPOSER_INPUT_KEY, "Describe the second picture");
    app.press("Enter");
    app.wait_until("the waiting message", |a| a.state().composer_snap.queued.len() == 1);
    set_vision(&mut app, false);
    app.provider.release_completions();
    app.wait_until("the reason", |a| {
        a.has_text_containing("Switch to a vision-capable model before resuming these queued images.")
    });
    assert_eq!(app.state().composer_snap.queued.len(), 1, "the message stays, with its picture");
    assert_eq!(asked(&app, "Describe the second picture"), 0);

    set_vision(&mut app, true);
    app.click_button("Resume queue");
    app.wait_until("the message to go", |a| {
        asked(a, "Describe the second picture") == 1 && a.state().composer_snap.queued.is_empty()
    });
    assert!(!app.has_text_containing("before resuming these queued images"));
}

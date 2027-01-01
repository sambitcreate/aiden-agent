//! Files and pictures that wait in a message box survive a restart like the words do; Electron
//! keeps only the words. And what a message with quotes and review comments looks like afterwards.

use std::path::{Path, PathBuf};

use aiden_composer_core::review_comments::ReviewComment;
use aiden_composer_core::text_quotes::{QuoteSource, TextQuoteInput};
use aiden_desktop::composer::chips::{self, Recipient};
use aiden_desktop::composer::drafts::DRAFTS_FILE;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_composer::ComposerHost as _;
use aiden_transcript_core::effects::ForkPosition;

use super::drafts::{open, write};
use super::{draft, started};
use crate::browser_grab::{capture, deliver_grab, thumb_id};

fn icon() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png")).expect("the app icon")
}

fn attached(app: &AppHarness) -> Vec<String> {
    app.state().composer.attachments.iter().map(|a| a.name.to_string()).collect()
}

fn attach_note(app: &mut AppHarness, name: &str, text: &str) {
    let note = app.workspace_dir().join(name);
    std::fs::write(&note, text).expect("the note");
    app.h.update(move |s, _| s.attach_paths(&[note]));
    app.wait_until("the note is attached", |a| attached(a).iter().any(|n| n == name));
}

/// The files kept on disk for unsent messages.
fn kept(app: &AppHarness) -> Vec<PathBuf> {
    let folder = app.paths().user_data.join("rust-composer-drafts-blobs");
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
}

fn names_files(app: &AppHarness, count: usize) -> bool {
    let saved = std::fs::read_to_string(app.paths().user_data.join(DRAFTS_FILE)).unwrap_or_default();
    saved.matches("\"file\":").count() == count && kept(app).len() == count
}

#[test]
fn files_nobody_sent_come_back_after_a_crash() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    attach_note(&mut app, "plan.txt", "Trains first");
    app.pump();
    // A new chat with a picture and no words.
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    app.h.update(|s, _| s.paste_image(&icon()));
    // It is read beside the window.
    app.wait_until("the picture's chip", |a| attached(a) == ["Pasted image.png"]);
    let picture = app.state().composer.attachments[0].clone();
    app.wait_until("both files are on disk, with no pause in typing", |a| names_files(a, 2));
    for file in kept(&app) {
        assert_eq!(std::fs::metadata(&file).expect("a kept file").permissions().mode() & 0o777, 0o600);
    }

    let mut app = app.relaunch_after_crash(|_| {});
    app.wait_until("the open chat's files", |a| {
        let id = a.state().open_chat_id().map(str::to_owned);
        !attached(a).is_empty() && (id.is_none() || id.as_ref() == Some(&chat))
    });
    open(&mut app, &format!("/chat/{chat}"));
    app.wait_until("the note", |a| attached(a) == ["plan.txt"]);
    let note = &app.state().composer.attachments[0];
    assert_eq!(note.text.as_ref().map(ToString::to_string).as_deref(), Some("Trains first"));
    let drafts: Vec<_> = app.state().sidebar.chats.iter().filter(|c| c.draft).map(|c| c.id.clone()).collect();
    assert_eq!(drafts.len(), 1, "the new chat has its row");
    app.h.update(move |s, _| s.open_draft(&drafts[0]));
    app.pump();
    app.wait_until("the picture", |a| a.state().composer.attachments == [picture.clone()]);

    // Sent, a message leaves no copy behind.
    open(&mut app, &format!("/chat/{chat}"));
    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("only the picture is still kept", |a| names_files(a, 1));
}

/// A grabbed page element stays in memory, and the picture of it goes with it: it is never written to
/// disk, and never comes back alone, where nobody could see or remove it.
#[test]
fn the_picture_of_a_grabbed_element_is_not_kept() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    deliver_grab(&mut app, capture("el-words", "<Hero />", "main > section", "Hero"));
    write(&mut app, "Why is it so wide?");
    app.advance_clock(400);
    attach_note(&mut app, "plan.txt", "Trains first");
    app.wait_until("the words and the note are saved", |a| {
        let saved = std::fs::read_to_string(a.paths().user_data.join(DRAFTS_FILE)).unwrap_or_default();
        saved.contains("Why is it so wide?") && saved.contains("\"file\":")
    });
    // A new chat with nothing but an element.
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    deliver_grab(&mut app, capture("el-alone", "<Hero />", "main > section", "Hero"));
    for _ in 0..20 {
        app.pump();
    }
    assert!(names_files(&app, 1), "only the note is on disk: {:?}", kept(&app));
    // It stays with its chat while the app runs.
    open(&mut app, &format!("/chat/{chat}"));
    let ids: Vec<_> = app.state().composer.attachments.iter().map(|a| a.id.clone()).collect();
    assert!(ids.contains(&thumb_id("el-words")), "{ids:?}");
    assert_eq!(app.state().composer.grabbed_elements.len(), 1);

    let mut app = app.relaunch_after_crash(|_| {});
    app.wait_until("the note and the words", |a| {
        a.state().composer.attachments.iter().any(|a| a.name.as_str() == "plan.txt") && draft(a) == "Why is it so wide?"
    });
    assert_eq!(attached(&app), ["plan.txt"]);
    assert!(app.state().composer.grabbed_elements.is_empty());
    assert!(!app.state().sidebar.chats.iter().any(|c| c.draft), "the chat with only an element has nothing to show");
}

/// The picture of an element that is on disk all the same, alone in its message box, goes.
#[test]
fn a_grabbed_elements_picture_on_disk_is_dropped_at_launch() {
    let mut app = started();
    app.h.update(|s, _| s.paste_image(&icon()));
    app.wait_until("the picture is on disk", |a| names_files(a, 1));
    let id = app.state().composer.attachments[0].id.clone();
    let mut app = app.relaunch_after_crash(move |profile| {
        let drafts = profile.paths.user_data.join(DRAFTS_FILE);
        let saved = std::fs::read_to_string(&drafts).expect("the drafts");
        assert!(saved.contains(&id), "{saved}");
        std::fs::write(&drafts, saved.replace(&id, &thumb_id("el-old"))).expect("the older drafts");
    });
    app.wait_until("nothing is kept", |a| names_files(a, 0));
    assert!(app.state().composer.attachments.is_empty());
}

/// The words are typed again and again, a picture is written once.
#[test]
fn typing_beside_a_picture_does_not_write_the_picture_again() {
    let mut app = started();
    app.h.update(|s, _| s.paste_image(&icon()));
    app.wait_until("the picture is on disk", |a| names_files(a, 1));
    let file = kept(&app).remove(0);
    let written = || {
        use std::os::unix::fs::MetadataExt as _;
        let info = std::fs::metadata(&file).expect("the picture");
        (info.ino(), info.mtime_nsec(), info.mtime())
    };
    let before = written();
    write(&mut app, "What is on it?");
    app.advance_clock(400);
    app.wait_until("the words are saved", |a| {
        std::fs::read_to_string(a.paths().user_data.join(DRAFTS_FILE)).is_ok_and(|text| text.contains("What is on it?"))
    });
    assert!(written() == before, "the picture was written again");
    let mut app = app.relaunch();
    app.wait_until("both", |a| attached(a) == ["Pasted image.png"] && draft(a) == "What is on it?");
}

/// The folder of a file that can't be written: the words are kept all the same.
#[test]
fn a_file_that_cannot_be_kept_does_not_cost_the_words() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Draft Files"));
    app.finish_lm_studio_onboarding();
    let blobs = app.paths().user_data.join("rust-composer-drafts-blobs");
    std::fs::write(&blobs, "in the way").expect("something else has the name");
    write(&mut app, "ask about boats");
    attach_note(&mut app, "boats.txt", "Boats");
    let saved = app.paths().user_data.join(DRAFTS_FILE);
    app.wait_until("the words", |_| std::fs::read_to_string(&saved).is_ok_and(|text| text.contains("ask about boats")));
    std::fs::remove_file(&blobs).expect("the way is free");
    app.advance_clock(5_000);
    app.wait_until("the file is tried again", |a| names_files(a, 1));
}

/// A message with a quote is recalled, queued and edited in a fork as the person wrote it: words, with
/// the quote as a chip. Electron shows the text the model got, tags and all.
#[test]
fn a_sent_quote_is_never_shown_as_its_framed_text() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    app.h.update(move |s, tx| {
        let quote = TextQuoteInput { source: QuoteSource::File { path: "a/b.md".into() }, text: "Mind the gap".into() };
        assert!(chips::add_quote(s, Recipient::Chat(&chat), quote, tx));
    });
    app.send("What gap?");
    app.wait_until("the second reply", |a| a.state().transcript.messages.len() == 4 && !a.state().composer.sending);

    app.h.focus(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    assert_eq!(draft(&app), "What gap?");
    let row = app.role("option", "What gap?").expect("its row");
    let beside = app.within(&row.info.path, "text");
    assert!(beside.iter().any(|n| n.name().is_some_and(|name| name.contains(':'))), "the time is beside it");
    assert!(app.state().composer.chips.is_empty(), "a message that is only looked at gives nothing");
    app.press("Enter");
    assert_eq!((draft(&app), app.state().composer.chips.quotes.len()), ("What gap?", 1));

    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "");
    let message = app.state().transcript.messages[2].id.clone();
    let from = app.state().open_chat_id().map(str::to_owned).expect("the chat");
    app.h.update(move |s, _| {
        s.composer.chips = Default::default();
        let before = Some((message.as_str(), ForkPosition::Before));
        aiden_desktop::turns::fork::fork_or_duplicate(s, &from, before).expect("the fork");
    });
    app.wait_until("the fork", |a| draft(a) == "What gap?");
    assert_eq!(app.state().composer.chips.quotes[0].text, "Mind the gap");
}

/// A message with a quote and a review comment waits in the queue as its words, and an edit of the
/// words leaves both on it.
#[test]
fn a_queued_message_with_chips_shows_and_edits_only_its_words() {
    let mut app = started();
    let chat = app.state().open_chat_id().map(str::to_owned).expect("the chat is open");
    app.provider.hold_completions();
    app.send("Take your time");
    app.wait_until("the reply is running", |a| a.role("button", "Stop generating").is_some());
    // First the words: to clear the box with the keyboard takes the last chip away too.
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "What gap?");
    app.h.update(move |s, tx| {
        let quote = TextQuoteInput { source: QuoteSource::File { path: "a/b.md".into() }, text: "Mind the gap".into() };
        assert!(chips::add_quote(s, Recipient::Chat(&chat), quote, tx));
        let comment = ReviewComment::on_file("c", "a.rs", "let x = 1;", 1, 1, "Why one?");
        assert!(chips::add_review_comment(s, Recipient::Chat(&chat), comment, tx));
    });
    app.click_button("Queue message");
    let rows = |a: &AppHarness| a.state().composer_snap.queued.iter().map(|row| row.text.clone()).collect::<Vec<_>>();
    app.wait_until("the queued row", |a| rows(a).len() == 1);
    let sent = rows(&app).remove(0);
    assert!(sent.contains("Mind the gap") && sent.contains("Why one?"), "{sent}");
    assert!(!app.has_text_containing("quoted-excerpts"), "the row shows the framed text");
    assert!(app.has_text_containing("What gap?"));

    app.click_button("Edit queued message 1");
    app.wait_until("the editor", |a| a.role("dialog", "Edit queued message").is_some());
    assert_eq!(app.state().composer.queued_edit_text.text, "What gap?");
    app.fill("queued-edit-input", "Which gap?");
    app.click_button("Save changes");
    app.wait_until("the edited row", |a| rows(a).first().is_some_and(|text| text.contains("Which gap?")));
    let sent = rows(&app).remove(0);
    assert!(sent.contains("Mind the gap") && sent.contains("Why one?"), "{sent}");
    app.provider.release_completions();
}

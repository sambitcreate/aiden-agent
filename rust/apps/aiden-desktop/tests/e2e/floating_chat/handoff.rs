//! Rust-only: what a Quick Chat message takes in, and what "Expand to Aiden" and a restart keep of
//! it (`floating-chat-app.tsx` handleExpand and handleSend, `floating-composer.tsx` onPaste and
//! onDrop).

use std::path::PathBuf;

use aiden_desktop::quick_chat::state::{QueuedFollowUp, QuickChatTargetMode};
use aiden_desktop::quick_chat::view::{
    DRAG_TINT_KEY, EXPAND_MODAL_KEY, EXPAND_STARTER_KEY, INPUT_KEY, SEND_BTN_KEY, STARTER_CARD_KEY, STOP_BTN_KEY,
};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_WORKSPACE_ID, Options};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use base64::Engine as _;

use crate::quick_chat_approval::{open_quick_chat, quick_chat_send};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

fn launch() -> AppHarness {
    let catalog = ["Aiden E2E Model A", "Aiden E2E Model B"].map(str::to_owned).to_vec();
    let options = Options { catalog: Some(catalog), ..Options::default() };
    let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn write(app: &AppHarness, name: &str, text: &str) -> PathBuf {
    let path = app.workspace_dir().join(name);
    std::fs::write(&path, text).expect("write a file");
    path
}

fn target(app: &mut AppHarness, mode: QuickChatTargetMode) {
    app.quick_chat.update(|qc, _| qc.state.target_mode = mode);
}

fn center(app: &AppHarness, key: &str) -> (f32, f32) {
    let rect = app.quick_chat.by_key(key).expect("on screen").info.rect;
    (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)
}

/// Drops a text file on Quick Chat's message box.
fn drop_file(app: &mut AppHarness, name: &str, text: &str) {
    let path = write(app, name, text);
    app.quick_chat.settle();
    let at = center(app, INPUT_KEY);
    app.quick_chat.rt.drop_files(vec![path], Some(at));
    app.pump();
}

fn in_quick_chat(app: &AppHarness) -> Vec<&str> {
    app.quick_chat_state().attachments.iter().map(|file| file.name.as_str()).collect()
}

fn in_composer(app: &AppHarness) -> (&str, Vec<&str>) {
    let composer = &app.state().composer;
    (composer.edit.text.as_str(), composer.attachments.iter().map(|file| file.name.as_str()).collect())
}

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.quick_chat.settle();
        drop(app.quick_chat.snap_to(std::path::Path::new(&dir).join(format!("{name}.png"))));
    }
}

fn temporary_badge(app: &AppHarness) -> bool {
    app.h.by_key("main-chat-ephemeral-badge").is_some()
}

fn queued(app: &AppHarness) -> Vec<&str> {
    app.state().composer_snap.queued.iter().map(|row| row.text.as_str()).collect()
}

fn bodies(app: &AppHarness) -> Vec<String> {
    app.provider.requests().iter().map(|request| aiden_json::to_string(&request.body)).collect()
}

fn quick_chat_settled(app: &mut AppHarness) {
    app.wait_until("Quick Chat's reply", |a| {
        a.quick_chat.by_key(STOP_BTN_KEY).is_none()
            && a.quick_chat.elements().iter().any(|e| e.text.as_deref() == Some(E2E_ASSISTANT_RESPONSE))
    });
}

/// The saved record of chat `id`.
fn saved(app: &AppHarness, id: &str) -> serde_json::Value {
    let file = app.paths().user_data.join("chats").join(format!("{id}.json"));
    serde_json::from_str(&std::fs::read_to_string(file).expect("a saved chat")).expect("its record")
}

/// A new Quick Chat after a restart is a chat of its own, not a second try at an old id.
#[test]
fn a_quick_chat_after_a_restart_is_saved_beside_the_ones_before_it() {
    let mut app = launch();
    let send = |app: &mut AppHarness, words: &str| {
        open_quick_chat(app);
        target(app, QuickChatTargetMode::NoWorkspace);
        quick_chat_send(app, words);
        quick_chat_settled(app);
        app.quick_chat_state().chat.as_ref().expect("an open chat").id.clone()
    };
    let first = send(&mut app, "Before the restart");
    let before = saved(&app, &first);
    let mut app = app.relaunch();
    let second = send(&mut app, "After the restart");
    assert_ne!(first, second);
    assert_eq!(saved(&app, &first)["messages"], before["messages"], "the first chat stays as it was");
    let chats = &app.state().sidebar.chats;
    assert!([&first, &second].iter().all(|id| chats.iter().any(|chat| chat.id == **id)), "both are in the sidebar");
}

/// A pasted picture and dropped files go with the message, and a full message says so.
#[test]
fn a_pasted_picture_and_a_dropped_file_go_with_a_quick_chat_message() {
    let mut app = launch();
    open_quick_chat(&mut app);

    let png = base64::engine::general_purpose::STANDARD.decode(PNG).expect("a picture");
    let image = rune::ClipboardImage::from_png(png).expect("a PNG");
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.rt.paste_content(rune::ClipboardContent::default().with_image(image));
    app.pump();
    assert_eq!(app.quick_chat_state().attachments.len(), 1, "the picture is attached");
    assert_eq!(app.quick_chat_state().attachments[0].kind, "image");

    // The card is tinted while files hang over it, and no longer.
    let path = write(&app, "notes.txt", "The dropped words.");
    app.quick_chat.settle();
    let at = center(&app, STARTER_CARD_KEY);
    app.quick_chat.rt.drag_files(vec![path.clone()], Some(at));
    app.pump();
    assert!(app.quick_chat.by_key(DRAG_TINT_KEY).is_some(), "the card shows it takes the files");
    app.quick_chat.rt.drag_files_leave();
    app.pump();
    assert!(app.quick_chat.by_key(DRAG_TINT_KEY).is_none(), "and not once they left");
    app.quick_chat.rt.drag_files(vec![path.clone()], Some(at));
    app.pump();
    app.quick_chat.rt.drag_files_to(Some((at.0 + 3.0, at.1)));
    app.pump();
    assert!(app.quick_chat.by_key(DRAG_TINT_KEY).is_some(), "the tint does not take the files from the card");
    snap(&mut app, "quick-chat-drag");
    app.quick_chat.rt.drop_files(vec![path], Some(at));
    app.pump();
    assert!(app.quick_chat.by_key(DRAG_TINT_KEY).is_none());
    assert_eq!(in_quick_chat(&app)[1..], ["notes.txt"]);

    quick_chat_send(&mut app, "Read both");
    quick_chat_settled(&mut app);
    let sent = bodies(&app);
    assert!(
        sent.iter().any(|b| b.contains("Read both") && b.contains(PNG) && b.contains("The dropped words.")),
        "both reach the model: {sent:?}"
    );

    // The next message is filled to the limit; one more is refused with the reason.
    let one = app.quick_chat_state().attachments.len();
    assert_eq!(one, 0, "a sent message leaves the box empty");
    let files = (0..aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE)
        .map(|i| write(&app, &format!("{i}.txt"), "x"));
    let files = files.collect::<Vec<_>>();
    let full = files.len();
    let at = center(&app, INPUT_KEY);
    app.quick_chat.rt.drop_files(files, Some(at));
    app.pump();
    assert_eq!(app.quick_chat_state().attachments.len(), full);
    drop_file(&mut app, "too-many.txt", "x");
    assert_eq!(app.quick_chat_state().attachments.len(), full);
    let toasts = app.quick_chat.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>();
    assert!(toasts.iter().any(|t| t == "Attachment limit reached for this message."), "{toasts:?}");
}

/// A draft arrives whole: words, files, model and Temporary, in a new chat beside what was typed.
#[test]
fn expanding_a_temporary_draft_keeps_its_files_model_and_mode_and_the_words_typed_in_aiden() {
    let mut app = launch();
    let own = app.state().draft_id.clone();
    app.fill(COMPOSER_INPUT_KEY, "My own words");
    let before = app.state().providers.selection.clone();
    let models = app.state().providers.list.iter().find(|p| p.id == before.provider_id).map(|p| p.models.clone());
    let picked = models.expect("the provider").into_iter().find(|m| *m != before.model).expect("another model");

    open_quick_chat(&mut app);
    app.quick_chat.update(|qc, _| qc.state.selected_model.model = picked.clone());
    drop_file(&mut app, "notes.txt", "The dropped words.");
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Summarize this");
    assert!(app.quick_chat.click(EXPAND_STARTER_KEY));
    app.pump();

    assert!(!app.quick_chat_visible());
    assert_eq!(in_composer(&app), ("Summarize this", vec!["notes.txt"]));
    assert_eq!(app.state().providers.selection.model, picked);
    app.wait_until("the new chat to say that it is Temporary", temporary_badge);
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.settle();
        drop(app.h.snap_to(std::path::Path::new(&dir).join("temporary-draft.png")));
    }
    assert!(app.h.by_key("main-chat-save-ephemeral").is_none(), "there is nothing to save yet");
    let id = app.state().draft_id.clone();
    let open = |app: &mut AppHarness, id: &str| {
        app.h.update(|s, _| s.open_draft(id));
        app.pump();
    };
    open(&mut app, &own);
    assert_eq!(in_composer(&app).0, "My own words");
    assert!(!temporary_badge(&app), "which stay in an ordinary chat");

    // A Temporary draft stays one over a restart.
    let mut app = app.relaunch();
    open(&mut app, &id);
    app.wait_until("the Temporary badge", temporary_badge);
    assert_eq!(in_composer(&app).0, "Summarize this");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("the reply", |a| a.state().open_chat_id().is_some() && !a.state().open_chat_busy());
    let chat = app.state().open_chat_id().expect("an open chat").to_owned();
    assert_eq!(saved(&app, &chat)["ephemeral"], true, "it is a Temporary chat");
    assert!(app.h.by_key("main-chat-save-ephemeral").is_some());
    assert!(!app.state().sidebar.chats.iter().any(|c| c.id == chat), "the sidebar leaves it out");
}

/// A draft for a project opens there, and an emptied Temporary draft is not a new ordinary chat.
#[test]
fn a_draft_expands_into_its_own_target_and_new_chat_never_reuses_a_temporary_one() {
    let mut app = launch();
    open_quick_chat(&mut app);
    target(&mut app, QuickChatTargetMode::Workspace { workspace_id: E2E_WORKSPACE_ID.to_owned() });
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("For the project");
    assert!(app.quick_chat.click(EXPAND_STARTER_KEY));
    app.pump();
    assert_eq!(in_composer(&app).0, "For the project");
    app.wait_until("the message box to take the focus", |a| {
        a.h.by_key(COMPOSER_INPUT_KEY).is_some_and(|input| input.info.focused)
    });
    assert_eq!(app.state().composer_snap.active_workspace_id.as_deref(), Some(E2E_WORKSPACE_ID));
    assert!(!temporary_badge(&app));

    open_quick_chat(&mut app);
    target(&mut app, QuickChatTargetMode::Ephemeral);
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Not for long");
    assert!(app.quick_chat.click(EXPAND_STARTER_KEY));
    app.pump();
    let home = app.state().composer_snap.active_workspace_id.clone().expect("a workspace");
    assert!(app.state().workspaces.iter().any(|w| w.id == home && w.no_workspace), "Temporary has no project");
    app.wait_until("the Temporary badge", temporary_badge);
    app.fill(COMPOSER_INPUT_KEY, "");
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    assert!(!temporary_badge(&app), "New chat is an ordinary one");
}

/// The words of a No workspace draft come back too, though the launch removes its unused folder.
#[test]
fn a_no_workspace_drafts_words_come_back_after_a_restart() {
    let mut app = launch();
    app.h.update(|s, _| aiden_desktop::workspaces::choose_no_workspace(s));
    app.fill(COMPOSER_INPUT_KEY, "Not about a project");
    let id = app.state().draft_id.clone();
    let mut app = app.relaunch();
    app.h.update(|s, _| s.open_draft(&id));
    app.pump();
    assert_eq!(in_composer(&app).0, "Not about a project");
    let home = app.state().composer_snap.active_workspace_id.clone().expect("a workspace");
    assert!(app.state().workspaces.iter().any(|w| w.id == home && w.no_workspace));
}

/// While its reply runs, a chat brings its queue and its unsent message to the main window, and the
/// queue is sent when the reply has ended.
#[test]
fn expanding_a_running_chat_brings_its_queue_and_its_unsent_message() {
    let mut app = launch();
    app.provider.hold_completions();
    open_quick_chat(&mut app);
    quick_chat_send(&mut app, "First of all");
    app.wait_until("the request", |a| bodies(a).iter().any(|b| b.contains("First of all")));
    drop_file(&mut app, "queued.txt", "The queued file.");
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Then this");
    assert!(app.quick_chat.click(SEND_BTN_KEY));
    drop_file(&mut app, "unsent.txt", "The unsent file.");
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text("Not sent yet");
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY));
    app.pump();

    assert_eq!(queued(&app), ["Then this"]);
    assert_eq!(in_composer(&app), ("Not sent yet", vec!["unsent.txt"]));
    app.provider.release_completions();
    app.wait_until("the queued message's reply", |a| {
        !a.state().open_chat_busy()
            && queued(a).is_empty()
            && bodies(a).iter().any(|b| b.contains("Then this") && b.contains("The queued file."))
    });
    assert_eq!(in_composer(&app), ("Not sent yet", vec!["unsent.txt"]), "the unsent message waits");
}

/// When the reply has ended meanwhile, the queue waits for the person.
#[test]
fn a_queue_handed_over_after_the_reply_waits() {
    let mut app = launch();
    open_quick_chat(&mut app);
    quick_chat_send(&mut app, "First of all");
    quick_chat_settled(&mut app);
    app.quick_chat.update(|qc, _| {
        qc.state.queued_messages.push(QueuedFollowUp { content: "Then this".to_owned(), attachments: Vec::new() });
    });
    let requests = app.provider.requests().len();
    assert!(app.quick_chat.click(EXPAND_MODAL_KEY));
    for _ in 0..5 {
        app.pump();
    }
    assert_eq!(queued(&app), ["Then this"]);
    assert!(aiden_feature_composer::ComposerHost::queue_paused(app.state()));
    assert_eq!(app.provider.requests().len(), requests, "nothing is sent by itself");
}

//! A Bot's message box in the running app: files pasted and dropped, what is kept for each Bot, and
//! the approval keys.

use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
use aiden_bot_runtime::bot_approvals::BotApprovalRequest;

use super::*;

const BOX: &str = "bcp-composer";
const CARD: &str = "bcp-composer-card";

fn launch(workspace: &str) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace(workspace));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app
}

fn new_bot(app: &mut AppHarness, name: &str) -> String {
    let id = create_bot(app, name);
    app.wait_until("the self-intro finished", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    id
}

fn attached(a: &AppHarness) -> Vec<String> {
    a.state().bots_ui.chat_pane.attachments.iter().map(|file| file.name.clone()).collect()
}

fn boxed(a: &AppHarness) -> String {
    let ui = &a.state().bots_ui;
    assert_eq!(ui.chat_edits.composer.text, ui.chat_pane.draft, "the box shows what a send would take");
    ui.chat_pane.draft.clone()
}

fn picture() -> rune::ClipboardImage {
    let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../resources/app-icon.png");
    rune::ClipboardImage::from_png(fs::read(icon).expect("the app icon")).expect("a picture")
}

fn note(app: &AppHarness, name: &str, text: &str) -> std::path::PathBuf {
    let path = app.workspace_dir().join(name);
    fs::write(&path, text).expect("write a note");
    path
}

fn drop_on_box(app: &mut AppHarness, paths: Vec<std::path::PathBuf>) {
    let rect = app.h.by_key(CARD).expect("the message box").info.rect;
    app.h.rt.drop_files(paths, Some((rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)));
    app.pump();
}

/// rust-only (`handlePaste` and `handleDrop` at renderer/components/composer.tsx:2920 and 2953, with
/// `attachments: true` at renderer/main/bots/bot-chat-mode.ts:10).
#[test]
fn pictures_and_files_pasted_and_dropped_reach_the_bot() {
    let mut app = launch("Bot Paste And Drop E2E");
    new_bot(&mut app, "Meal Planner");

    app.fill(BOX, "Use these.");
    app.h.rt.paste_content(rune::ClipboardContent::default().with_image(picture()));
    app.pump();
    assert_eq!(attached(&app), ["Pasted image.png"]);
    assert_eq!(boxed(&app), "Use these.", "a picture leaves the words alone");

    let dropped = note(&app, "pantry.txt", "Lentils and rice");
    drop_on_box(&mut app, vec![dropped]);
    let copied = note(&app, "allergies.txt", "No peanuts");
    app.h.focus(BOX);
    app.h.rt.paste_content(rune::ClipboardContent::default().with_files([copied]));
    app.pump();
    assert_eq!(attached(&app), ["Pasted image.png", "pantry.txt", "allergies.txt"]);
    assert!(app.has_text("3 attachments are ready."));

    // Bots don't take PDFs (`bot-chat-pane.tsx:1165` of v0.75.0), whatever ordinary chats do.
    app.h.update(|s, _| s.quick_chat_bridge.pdf_attachments.store(true, std::sync::atomic::Ordering::Relaxed));
    let menu = app.workspace_dir().join("menu.pdf");
    fs::write(&menu, aiden_testkit::pdf::pdf(&["Soup"])).expect("write a PDF");
    drop_on_box(&mut app, vec![menu]);
    assert!(app.has_text("Bots take photos and text files for now."));
    assert_eq!(attached(&app).len(), 3);

    // The message has room for so many; the rest are left out and the person is told.
    let more = (0..20).map(|i| note(&app, &format!("more-{i}.txt"), "more")).collect();
    drop_on_box(&mut app, more);
    let most = aiden_shared::attachment_contract::MAX_ATTACHMENTS_PER_MESSAGE;
    assert_eq!(attached(&app).len(), most);
    assert!(app.has_text_containing("skipped because of the attachment limit or model support."));

    app.h.focus(BOX);
    app.press("Enter");
    app.wait_until("the Bot was asked", |a| completion_bodies(a).iter().any(|body| body.contains("Use these.")));
    let asked = completion_bodies(&app).into_iter().rfind(|body| body.contains("Use these.")).expect("asked");
    assert!(asked.contains("Lentils and rice") && asked.contains("No peanuts"), "the files' words arrive");
    assert!(attached(&app).is_empty(), "the box is empty after the send");
}

/// rust-only (`chatId={"bot:" + id}` at renderer/main/bots/bot-chat-pane.tsx:1878 with
/// renderer/lib/composer-draft-store.ts): each Bot keeps its own unsent words and files.
#[test]
fn each_bot_keeps_what_was_typed_and_attached_and_the_words_outlive_a_restart() {
    let mut app = launch("Bot Drafts E2E");
    let first = new_bot(&mut app, "Meal Planner");
    let second = new_bot(&mut app, "Editor");
    let open = |app: &mut AppHarness, id: &str| {
        app.h.update(|s, _| s.open_bot_route(id));
        app.pump();
    };

    app.fill(BOX, "Tighten the intro");
    open(&mut app, &first);
    assert_eq!((boxed(&app).as_str(), attached(&app).len()), ("", 0), "nothing follows the person to another Bot");
    app.fill(BOX, "Soup for six");
    let list = note(&app, "pantry.txt", "Lentils and rice");
    drop_on_box(&mut app, vec![list]);

    open(&mut app, &second);
    assert_eq!((boxed(&app).as_str(), attached(&app).len()), ("Tighten the intro", 0));
    open(&mut app, &first);
    assert_eq!(boxed(&app), "Soup for six");
    assert_eq!(attached(&app), ["pantry.txt"]);

    let mut app = app.relaunch();
    app.resize((1280.0, 900.0));
    open(&mut app, &second);
    assert_eq!(boxed(&app), "Tighten the intro");
    open(&mut app, &first);
    assert_eq!(boxed(&app), "Soup for six");

    // A message that was sent, and the words for a deleted Bot, do not come back.
    app.wait_until("the chat", |a| !a.state().bots_ui.chat_pane.entries().is_empty());
    app.h.focus(BOX);
    app.press("Enter");
    app.wait_until("the Bot was asked", |a| completion_bodies(a).iter().any(|body| body.contains("Soup for six")));
    assert_eq!(boxed(&app), "");
    app.state().services.bots.delete_bot(&second).expect("the Bot is deleted");
    let saved = app.state().paths.user_data.join("rust-composer-drafts.json");
    let mut app = app.relaunch();
    app.resize((1280.0, 900.0));
    open(&mut app, &first);
    assert_eq!(boxed(&app), "");
    app.wait_until("the deleted Bot's words left the disk", |_| {
        fs::read_to_string(&saved).is_ok_and(|text| !text.contains("bot:"))
    });
}

/// ⌘↩ as a window host delivers it, its repeats while it is held down too.
fn hold_allow(app: &mut AppHarness, repeat: bool) {
    let mac = cfg!(target_os = "macos");
    let mods = rune::Mods { cmd: true, logo: mac, ctrl: !mac, ..rune::Mods::default() };
    let input = rune::PhysicalInput::Key {
        key: rune::PhysicalKeyCode::Enter,
        mods,
        pressed: true,
        repeat,
        text: None,
        consumed_mods: rune::Mods::default(),
    };
    app.h.rt.physical_key_input(input, rune::KeyEvent { key: rune::Key::Enter, mods }, None);
    app.pump();
}

/// rust-only (`approvalShortcutForKey` refuses a repeat, renderer/lib/approval-shortcuts.ts:24): a held
/// ⌘↩ allows the card it was pressed on, never the next one, which the person has not read.
#[test]
fn a_held_key_answers_only_the_card_it_was_pressed_on() {
    let mut app = launch("Bot Held Key E2E");
    let bot_id = new_bot(&mut app, "Meal Planner");
    let runtime = std::sync::Arc::clone(&app.state().services.bots.runtime);
    let ask = |wait: &str, command: &str| {
        let mut request = BotApprovalRequest::new(&bot_id, wait, wait, "shell", command, command);
        request.arguments_hash = Some(wait.to_owned());
        request.run_hash = Some("run".to_owned());
        let answer = runtime.approvals.request(request);
        // The Bot waits for its answer on a thread of its own.
        std::thread::spawn(move || {
            let waits = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
            waits.block_on(answer).expect("answered").answer
        })
    };
    let first = ask("wait-1", "List the pantry");
    let second = ask("wait-2", "Delete the pantry");
    let on_show = |a: &AppHarness| a.state().bots_ui.chat_pane.approval_on_keys();
    app.wait_until("the first card", |a| on_show(a).as_deref() == Some("wait-1"));
    app.h.focus(BOX);

    hold_allow(&mut app, false);
    app.wait_until("the next card", |a| on_show(a).as_deref() == Some("wait-2"));
    let waiting = || -> Vec<String> {
        runtime.approvals.pending(Some(&bot_id)).into_iter().map(|prompt| prompt.wait_id).collect()
    };
    for _ in 0..5 {
        hold_allow(&mut app, true);
    }
    assert_eq!(waiting(), ["wait-2"], "the held key did not answer the card behind it");
    assert_eq!(on_show(&app).as_deref(), Some("wait-2"));

    hold_allow(&mut app, false);
    app.wait_until("the second answer", |a| on_show(a).is_none());
    assert!(waiting().is_empty(), "a new press answers it");
    let answers = [first, second].map(|answer| answer.join().expect("answered"));
    assert_eq!(answers, [BotApprovalAnswer::Allow, BotApprovalAnswer::Allow]);
}

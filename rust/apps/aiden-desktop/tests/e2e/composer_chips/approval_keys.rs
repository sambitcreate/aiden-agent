//! The approval card's keys while the message box holds something its text does not show
//! (`data-message-draft`, main's `renderer/components/composer.tsx:4294-4303`).

use aiden_composer_core::mentions::{ComposerMention, MentionKind};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{ComposerApprovalsPatch, ComposerHost, ComposerState};
use aiden_json::json;
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::browser_element_grab::{GrabbedElementContextV1, GrabbedElementsParseMode, parse_grabbed_elements};
use aiden_slash::catalog::SkillInvocationV1;
use aiden_slash::core::SelectedSkillInvocation;

use super::{QUOTE_BLOCK, answered, chips, comment, model_heard, quote};

fn launched_asking() -> AppHarness {
    let workspace = Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask");
    let mut app = AppHarness::launch(workspace);
    app.finish_lm_studio_onboarding();
    app
}

/// A command that waits for the person's answer, with nothing typed.
fn waiting_command(app: &mut AppHarness) {
    waiting_command_for(app, "Make the file");
}

fn waiting_command_for(app: &mut AppHarness, prompt: &str) {
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("save Ask");
        s.reload_settings();
        let ask = ComposerApprovalsPatch { approval_mode: Some(None), permission: None };
        ComposerHost::change_workspace_approvals(s, ask).expect("follow Settings");
    });
    let arguments = json!({ "command": "touch allowed.txt", "description": "Make a file" });
    let call =
        ScriptedCall { name: "run_command".to_owned(), arguments: arguments.as_object().expect("arguments").clone() };
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call],
            final_text: "It was refused.".to_owned(),
        })
        .expect("script the call");
    app.send(prompt);
    app.wait_until("the card", |a| a.button("Allow once").is_some());
    app.h.focus(COMPOSER_INPUT_KEY);
}

/// Presses `key` in the message box, and checks that the card still waits.
#[track_caller]
fn leaves_the_card(app: &mut AppHarness, key: &str) {
    app.press(key);
    app.pump();
    let approvals = &app.state().approvals;
    assert!(approvals.pending.is_some(), "{key} answered the card");
    assert_eq!(*approvals.reply.state(), aiden_feature_approvals::ReplyState::Idle, "{key} answers the card");
}

fn element() -> GrabbedElementContextV1 {
    let element = json!([{
        "version": 1, "id": "hero", "label": "Hero", "framework": "react", "componentName": "Hero",
        "tagName": "section", "selector": "section.hero", "htmlSnippet": "<section class=\"hero\"></section>",
        "boundingBox": { "x": 10, "y": 20, "width": 640, "height": 240 },
        "pageUrl": "http://localhost:3000/", "capturedAt": 1_700_000_000_000_i64,
    }]);
    parse_grabbed_elements(Some(&element), GrabbedElementsParseMode::Stored).unwrap().unwrap().remove(0)
}

/// Puts one thing beside the text.
type Stage = fn(&mut ComposerState);

const ALLOW: &str = if cfg!(target_os = "macos") { "Meta+Enter" } else { "Ctrl+Enter" };
const DENY: &str = if cfg!(target_os = "macos") { "Meta+Backspace" } else { "Ctrl+Backspace" };

/// rust-only: the keys send or edit a message that is only chips, and answer the card once the box is empty
#[test]
fn the_approval_keys_leave_a_message_of_only_chips_to_the_message_box() {
    let mut app = launched_asking();
    let chat = answered(&mut app, "Plan the retries");
    waiting_command(&mut app);

    assert!(quote(&mut app, &chat));
    leaves_the_card(&mut app, DENY);
    assert_eq!(chips(&app), (0, 1));
    leaves_the_card(&mut app, ALLOW);
    assert_eq!(chips(&app), (0, 0), "the quote went out");

    assert!(comment(&mut app, "rc-1"));
    leaves_the_card(&mut app, DENY);
    leaves_the_card(&mut app, ALLOW);
    // The key is the message box's: it steers, and Steer takes no comments. Enter queues them.
    assert!(app.has_text_containing("Steer accepts text only."));
    assert_eq!(chips(&app), (1, 0));
    leaves_the_card(&mut app, "Enter");
    assert_eq!(chips(&app), (0, 0), "the comment is queued");

    app.press(DENY);
    app.wait_until("the quote at the model", |a| model_heard(a, QUOTE_BLOCK));
    app.wait_until("the replies to end", |a| a.state().turns.live.is_empty());
    assert!(app.state().approvals.pending.is_none(), "with an empty box the key denies");
}

/// rust-only: the other things the message box can hold beside its text
#[test]
fn the_approval_keys_stay_off_for_a_file_an_element_a_mention_and_a_skill() {
    let mut app = launched_asking();
    answered(&mut app, "Plan the retries");
    waiting_command(&mut app);
    let staged: [(&str, Stage); 4] = [
        ("file", |composer| {
            composer.attachments.push(Attachment {
                id: "f-1".to_owned(),
                name: "notes.txt".into(),
                mime_type: "text/plain".to_owned(),
                kind: AttachmentKind::Text,
                size: 5.0,
                data: None,
                sha256: None,
                width: None,
                height: None,
                url: None,
                text: Some("notes".into()),
                extra: Default::default(),
            });
        }),
        ("element", |composer| composer.grabbed_elements.push(element())),
        ("mention", |composer| {
            composer.mentions.push(ComposerMention {
                id: "m-1".to_owned(),
                path: "README.md".to_owned(),
                label: "README.md".to_owned(),
                kind: MentionKind::File,
            });
        }),
        ("skill", |composer| {
            composer.skill_selection.selected = Some(SelectedSkillInvocation {
                workspace_id: "w-1".to_owned(),
                invocation: SkillInvocationV1 {
                    invocation_id: "sk1_review".to_owned(),
                    display_name: "Review".to_owned(),
                    source: "aiden",
                },
            });
        }),
    ];
    for (what, stage) in staged {
        app.h.update(|s, _| stage(&mut s.composer));
        app.pump();
        assert!(app.state().composer.has_staged_items(), "{what}");
        leaves_the_card(&mut app, DENY);
        app.h.update(|s, _| {
            s.composer.attachments.clear();
            s.composer.grabbed_elements.clear();
            s.composer.mentions.clear();
            s.composer.skill_selection.selected = None;
        });
        app.pump();
    }
    app.press(DENY);
    app.wait_for_reply("It was refused.");
}

/// rust-only (`useApprovalShortcuts` listens on the window, `approvalShortcutTargetIsFree`,
/// renderer/lib/approval-shortcuts.ts:67-79): the keys answer the card from the whole window, but never
/// from another text field, under a menu or a dialog, or while the message box holds words
#[test]
fn the_approval_keys_answer_a_chat_from_the_whole_window() {
    const HEADER_BUTTON: &str = "environment-toggle";
    let mut app = launched_asking();
    answered(&mut app, "Plan the retries");
    waiting_command(&mut app);

    app.press("mod+f");
    app.pump();
    app.type_text("retries");
    leaves_the_card(&mut app, DENY);
    leaves_the_card(&mut app, ALLOW);
    app.press("Escape");
    app.pump();

    app.fill(COMPOSER_INPUT_KEY, "And the docs");
    app.h.focus(HEADER_BUTTON);
    leaves_the_card(&mut app, DENY);
    app.fill(COMPOSER_INPUT_KEY, "");
    app.pump();

    // A menu of the page and a dialog of the window, whatever has the keyboard.
    app.h.update(|s, _| s.models_ui.popover.open = true);
    app.pump();
    app.h.focus(HEADER_BUTTON);
    leaves_the_card(&mut app, ALLOW);
    app.h.update(|s, _| s.models_ui.popover.open = false);
    app.h.update(|s, tx| s.open_shortcuts_dialog(tx));
    app.wait_until("the shortcuts", |a| a.state().shortcuts_dialog.is_some());
    app.h.update(|_, tx| tx.blur());
    leaves_the_card(&mut app, ALLOW);
    app.h.update(|s, tx| s.close_shortcuts_dialog(tx));
    app.pump();
    assert!(app.state().approvals.pending.is_some());

    app.h.focus(HEADER_BUTTON);
    assert!(app.h.focused().is_some_and(|key| key.contains(HEADER_BUTTON)));
    app.press(DENY);
    app.wait_for_reply("It was refused.");
    assert!(!app.workspace_dir().join("allowed.txt").exists());

    waiting_command_for(&mut app, "Make it now");
    app.h.update(|_, tx| tx.blur());
    app.pump();
    assert_eq!(app.h.focused(), None);
    app.press(ALLOW);
    app.wait_until("the file", |a| a.workspace_dir().join("allowed.txt").exists());
}

/// rust-only (`typingRedirectBlockedByOverlay`, renderer/lib/composer-type-focus.ts:130; the dialog,
/// renderer/components/queued-messages.tsx:207): the editor of a queued message keeps both keys,
/// whichever of its controls has the keyboard, and when none has
#[test]
fn the_approval_keys_do_not_answer_through_the_editor_of_a_queued_message() {
    let mut app = launched_asking();
    waiting_command(&mut app);
    for words in ["Queued first", "Queued second"] {
        app.fill(COMPOSER_INPUT_KEY, words);
        app.click_button("Queue message");
        app.wait_until(words, |a| a.state().composer_snap.queued.iter().any(|q| q.text == words));
    }
    app.click_button("Edit queued message 2");
    app.wait_until("the editor", |a| a.role("dialog", "Edit queued message").is_some());

    for control in ["queued-edit-input", "queued-edit-move-up"] {
        app.h.focus(control);
        assert!(app.h.focused().is_some_and(|key| key.contains(control)), "{control} has the keyboard");
        leaves_the_card(&mut app, DENY);
        leaves_the_card(&mut app, ALLOW);
    }
    app.h.update(|_, tx| tx.blur());
    leaves_the_card(&mut app, DENY);
    leaves_the_card(&mut app, ALLOW);
    assert!(app.role("dialog", "Edit queued message").is_some(), "the editor is still open");

    app.fill("queued-edit-input", "Edited second");
    app.click_button("Save changes");
    app.wait_until("the edit", |a| a.state().composer_snap.queued.iter().any(|q| q.text == "Edited second"));
    assert!(app.role("dialog", "Edit queued message").is_none());
    app.press(DENY);
    app.wait_until("the answer", |a| a.button("Allow once").is_none());
    assert!(!app.workspace_dir().join("allowed.txt").exists());
}

//! port-of: tests/e2e/chat-message-queue.spec.ts
//!
//! The TS spec drives the composer, the queued-messages editor, Stop/Resume, Steer receipts and
//! the compaction hold. This port keeps the same cases and the same inputs through the real app;
//! the fake provider's held completions stand in for Playwright's `holdCompletions`. Cases whose
//! surface is CSS-only in Electron (corner-shape, clip-path, transition duration) assert the
//! Rune equivalents (composer radius, layout growth and hit-testing) instead.

mod busy_send_setting;
mod history_follows_chat;
pub(crate) mod late_question_answers;

pub(crate) use busy_send_setting::steer_by_default;

use aiden_chat_orchestration::RunInputRejectionReason;
use aiden_desktop::turns::queue::AdmissionFault;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_fake_provider::CapturedRequest;
use aiden_json::Value;
use aiden_rune_test::Node;
use aiden_shell_core::route::Route;

/// The stop button.
const STOP: &str = "Stop generating";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn composer(app: &AppHarness) -> String {
    app.state().composer.edit.text.clone()
}

/// The queued rows in send order, from the composer snapshot the view draws.
fn queued(app: &AppHarness) -> Vec<String> {
    app.state().composer_snap.queued.iter().map(|row| row.text.clone()).collect()
}

fn queue_visible(app: &AppHarness) -> bool {
    app.role("region", "Queued messages").is_some()
}

fn hold(app: &AppHarness) {
    app.provider.hold_completions();
}

fn release(app: &AppHarness) {
    app.provider.release_completions();
}

/// `lastUserText(request)`: the prompt the fake provider saw.
fn last_user_text(request: &CapturedRequest) -> Option<String> {
    let messages = request.body.get("messages").and_then(Value::as_array)?;
    let text = |content: &Value| match content {
        Value::String(s) => s.to_string(),
        Value::Array(parts) => {
            parts.iter().map(|part| part.get("text").and_then(Value::as_str).unwrap_or("")).collect::<String>()
        }
        other => aiden_json::to_string(other),
    };
    let carrier = |body: &str| {
        body.contains("<state_update>")
            || body.contains("<turn_note>")
            || body.contains("Attached image(s) from tool result:")
    };
    messages
        .iter()
        .rev()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| m.get("content").map(text).unwrap_or_default())
        .find(|body| !carrier(body))
}

/// Live elements showing `text` exactly (exiting rows and inert subtrees excluded).
fn live_texts(app: &AppHarness, text: &str) -> usize {
    app.h.elements().iter().filter(|e| !e.exiting && !e.inert && e.text.as_deref() == Some(text)).count()
}

/// Completions whose latest prompt is `text`.
fn requests_with(app: &AppHarness, text: &str) -> usize {
    app.provider
        .requests()
        .iter()
        .filter(|request| request.url.ends_with("/chat/completions"))
        .filter(|request| last_user_text(request).as_deref() == Some(text))
        .count()
}

/// Sends `text` from the composer (focus, type, Enter) and returns once the stop button shows.
fn send_and_hold(app: &mut AppHarness, text: &str) {
    app.fill(COMPOSER_INPUT_KEY, text);
    app.press("Enter");
    app.wait_until("the held response", |a| a.button(STOP).is_some());
}

/// Queues `text` from the busy composer (Enter while "Queue" is the busy action).
fn queue_from_composer(app: &mut AppHarness, text: &str) {
    app.fill(COMPOSER_INPUT_KEY, text);
    app.wait_until("the queue button", |a| {
        a.button("Queue message").is_some() && !a.is_disabled("button", "Queue message")
    });
    app.press("Enter");
    app.wait_until(&format!("{text} to be queued"), |a| queued(a).iter().any(|row| row == text));
}

/// The composer shell ("composer" key in the composer feature).
fn shell(app: &AppHarness) -> Option<Node> {
    app.h.by_key(aiden_feature_composer::COMPOSER_KEY)
}

/// Real PNG bytes from `resources/app-icon.png` (matching the TS spec's pasted image).
fn app_icon_png() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png");
    std::fs::read(&path).unwrap_or_else(|e| panic!("could not read {}: {e}", path.display()))
}

/// Pastes `png_bytes` into the open composer through `ComposerHost::paste_image`.
fn paste_image(app: &mut AppHarness, png_bytes: &[u8]) {
    let bytes = png_bytes.to_vec();
    app.h.update(move |s, _| aiden_feature_composer::ComposerHost::paste_image(s, &bytes));
    app.pump();
}

/// ts: composer squircle follows resizing and draft growth without clipping access controls
#[test]
fn composer_squircle_follows_resizing_and_draft_growth_without_clipping_access_controls() {
    let mut app = launched();
    let initial = shell(&app).expect("the composer shell");
    // Rune draws the squircle at the composer radius (TS `#1128` `--radius-composer: 32px;
    // corner-shape: squircle`); `radius` is Rune's resolved continuous-corner radius (`32 * 9/16 = 18`),
    // a large rounded shell larger than the 12 pt controls inside it.
    let expected_radius = aiden_ui::shape::squircle_radius(aiden_theme::generated::RADII.composer);
    assert!(
        (initial.info.radius - expected_radius).abs() < 0.5 && initial.info.radius > 12.0,
        "composer radius {} (expected ~{expected_radius})",
        initial.info.radius
    );
    assert!(initial.info.rect[3] > 0.0);
    let initial = initial.info.rect;
    app.fill(COMPOSER_INPUT_KEY, &(1..=8).map(|index| format!("Draft line {index}")).collect::<Vec<_>>().join("\n"));
    app.wait_until("the composer to grow with eight lines", |a| {
        shell(a).is_some_and(|n| n.info.rect[3] > initial[3] + 8.0)
    });
    app.resize((900.0, 720.0));
    app.wait_until("the composer to narrow with the window", |a| {
        shell(a).is_some_and(|n| n.info.rect[2] < initial[2] - 8.0)
    });
    assert!(shell(&app).is_some_and(|n| (n.info.radius - expected_radius).abs() < 0.5));
    app.fill(COMPOSER_INPUT_KEY, "");
    // A workspace with its own mode shows the footer chip; a workspace that follows Settings
    // does not (the No-workspace make-believe chat does not exist in this build's picker).
    app.h.update(|s, _| {
        s.services
            .stores
            .local
            .mutate(|config| {
                if let Some(list) = config.get("workspaces").and_then(Value::as_array).cloned() {
                    let mut next = Vec::new();
                    for workspace in list {
                        let mut record = workspace.as_object().cloned().unwrap_or_default();
                        record.insert("approvalMode", Value::from("ask"));
                        next.push(Value::Object(record));
                    }
                    if let Some(object) = config.as_object_mut() {
                        object.insert("workspaces", Value::Array(next));
                    }
                }
                Ok(())
            })
            .expect("workspace approvals saved");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    app.click_starting("button", "Approvals: ");
    app.wait_until("the approvals menu", |a| {
        a.role("radiogroup", "Approvals").is_some() || a.button("Workspace settings…").is_some()
    });
    // The menu opens above the shell and takes clicks there (`overflow: visible`).
    let options = app.role("radiogroup", "Approvals").expect("the approvals radiogroup");
    let shell_rect = shell(&app).expect("the shell").info.rect;
    assert!(options.info.rect[1] < shell_rect[1], "the menu is not above the composer");
    app.click_role("radio", "Approvals: Never ask");
    app.wait_until("the approvals chip to update", |a| a.button("Approvals: Never ask. Show options.").is_some());
    app.fill(COMPOSER_INPUT_KEY, "");
    assert!(shell(&app).is_some_and(|n| (n.info.radius - expected_radius).abs() < 0.5));
}

/// ts: queued messages edit, reorder and delete without changing the composer draft
#[test]
fn queued_messages_edit_reorder_and_delete_without_changing_the_composer_draft() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response held for queue controls.");
    assert_eq!(composer(&app), "");
    queue_from_composer(&mut app, "Queued first");
    app.fill(COMPOSER_INPUT_KEY, "Queued second");
    app.click_button("Queue message");
    app.wait_until("two queued rows", |a| queued(a).len() == 2);
    assert_eq!(queued(&app), vec!["Queued first", "Queued second"]);
    app.fill(COMPOSER_INPUT_KEY, "My separate unsent draft");

    app.click_button("Edit queued message 2");
    app.wait_until("the queued-message editor", |a| a.role("dialog", "Edit queued message").is_some());
    assert_eq!(app.state().composer.queued_edit_text.text, "Queued second");
    app.fill("queued-edit-input", "Discard this edit");
    app.press("Escape");
    app.wait_until("the editor to close", |a| a.role("dialog", "Edit queued message").is_none());
    assert_eq!(
        app.h.focused_node().and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("Edit queued message 2"),
        "Escape must return focus to the row's Edit trigger"
    );
    assert_eq!(queued(&app), vec!["Queued first", "Queued second"]);

    app.click_button("Edit queued message 2");
    app.fill("queued-edit-input", "Edited priority message");
    app.click_button("Move up");
    app.click_button("Save changes");
    app.wait_until("the edited row first", |a| queued(a).first().is_some_and(|text| text == "Edited priority message"));
    assert_eq!(composer(&app), "My separate unsent draft");

    // Keyboard ordering uses the same path as dragging and retains the focused row.
    let reorder_key = app.state().composer_snap.queued[0].id.clone();
    app.h.focus(&format!("queued-reorder-{reorder_key}"));
    app.press("Alt+ArrowDown");
    app.wait_until("the reordered row last", |a| {
        queued(a).last().is_some_and(|text| text == "Edited priority message")
    });
    assert_eq!(queued(&app).len(), 2);
    assert_eq!(composer(&app), "My separate unsent draft");
    app.click_button("Delete queued message 2");
    app.click_button("Delete queued message 1");
    app.wait_until("the queue to empty", |a| !queue_visible(a));
    app.wait_until("the composer to take focus", |a| a.state().composer.edit.focused);
    release(&app);
    app.wait_until("the reply to finish", |a| a.button(STOP).is_none());
    assert_eq!(requests_with(&app, "Queued first"), 0);
}

/// ts: the busy send pill offers only Steer and Queue, and hold-drag-release sends in the chosen mode
#[test]
fn the_busy_send_pill_offers_only_steer_and_queue_and_hold_drag_release_sends_in_the_chosen_mode() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response before choosing a mode");
    // With nothing to send, picking a mode only switches the pill.
    app.click_button("Choose message action");
    app.wait_until("the mode menu", |a| a.role("menu", "Choose message action").is_some());
    let modes = app.all("menuitemradio");
    assert_eq!(modes.len(), 2);
    assert_eq!(modes[0].name(), Some("Steer Add guidance without stopping"));
    assert_eq!(modes[1].name(), Some("Queue Run after this response"));
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the Steer pill", |a| a.button("Steer response").is_some());
    assert!(!app.has_text_containing("Guidance sent"));

    // Holding the label opens the menu; releasing on Queue sends the draft as a follow-up.
    app.fill(COMPOSER_INPUT_KEY, "Queue me by holding");
    let (sx, sy) = app.h.by_key("composer-busy-send").expect("the busy send label").center();
    app.h.rt.pointer_move(sx, sy);
    app.h.rt.pointer_down(sx, sy);
    app.h.rt.frame(0.0);
    app.h.advance(500.0);
    app.h.rt.pointer_move(sx + 1.0, sy);
    app.h.rt.frame(0.0);
    app.h.settle();
    app.wait_until("the held mode menu", |a| a.role("menuitemradio", "Queue Run after this response").is_some());
    let (tx, ty) = app.h.by_key("composer-busy-menu-queue").expect("the Queue menu row").center();
    app.h.rt.pointer_move(tx, ty);
    app.h.rt.frame(0.0);
    app.h.rt.pointer_up(tx, ty);
    app.h.rt.frame(0.0);
    app.h.settle();
    app.wait_until("the held draft to queue", |a| queued(a).iter().any(|t| t == "Queue me by holding"));
    assert_eq!(composer(&app), "");
    assert!(app.button("Queue message").is_some());
    assert_eq!(requests_with(&app, "Queue me by holding"), 0);
    release(&app);
    app.wait_until("the queued follow-up", |a| requests_with(a, "Queue me by holding") == 1);
}

/// ts: Stop pauses queued messages instead of erasing them, and Resume sends them
#[test]
fn stop_pauses_queued_messages_instead_of_erasing_them_and_resume_sends_them() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Response that will be stopped");
    queue_from_composer(&mut app, "Keep me after Stop");
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| a.button(STOP).is_none());
    assert!(queued(&app).iter().any(|text| text == "Keep me after Stop"));
    assert!(app.has_text_containing("Paused"), "the queue status does not say Paused");
    assert_eq!(requests_with(&app, "Keep me after Stop"), 0);
    release(&app);
    app.click_button("Resume queue");
    app.wait_until("the queued message to send", |a| requests_with(a, "Keep me after Stop") == 1);
    app.wait_until("the queue to close", |a| !queue_visible(a));
}

/// Saves a skill of this computer whose instructions are `instructions`.
pub(crate) fn save_skill(app: &mut AppHarness, name: &str, instructions: &str) {
    let skill = aiden_json::json!({
        "id": name.to_lowercase().replace(' ', "-"),
        "name": name,
        "description": "A skill for the queue tests.",
        "instructions": instructions,
        "enabled": true,
    });
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::save_skill(s, &skill).expect("save the skill");
        s.sync();
    });
}

/// Picks `name` from the composer's `$` palette, once it lists it.
pub(crate) fn pick_skill(app: &mut AppHarness, name: &str) {
    let listed = |a: &AppHarness| {
        let list = a.role("listbox", "Skills")?;
        a.within(&list.info.path, "option").into_iter().find(|row| row.name().is_some_and(|row| row.contains(name)))
    };
    app.fill(COMPOSER_INPUT_KEY, "$");
    app.wait_until("the skill in the palette", |a| listed(a).is_some());
    let row = listed(app).expect("the skill's row");
    app.h.click_node(&row);
    app.pump();
}

/// The model calls that carry `text`.
fn requests_containing(app: &AppHarness, text: &str) -> usize {
    app.provider.requests().iter().filter(|request| aiden_json::to_string(&request.body).contains(text)).count()
}

/// rust-only (`queueMessage` keeps `skillInvocation`, `deliverQueuedMessage` sends it,
/// renderer/main/chat-pane.tsx:3517 and 3587): a queued message runs with the skill it was written with.
#[test]
fn a_queued_message_is_sent_with_its_skill_and_stays_when_the_skill_is_gone() {
    let mut app = launched();
    save_skill(&mut app, "Release notes", "Write it as release notes, newest first.");
    save_skill(&mut app, "Short answers", "Answer in five words.");
    hold(&app);
    send_and_hold(&mut app, "A response in the way");
    pick_skill(&mut app, "Release notes");
    queue_from_composer(&mut app, "Describe the parser fix");
    assert_eq!(requests_containing(&app, "newest first"), 0);
    release(&app);
    app.wait_until("the queued message with its skill", |a| requests_containing(a, "newest first") > 0);
    app.wait_until("its reply", |a| !queue_visible(a) && a.button(STOP).is_none());

    hold(&app);
    send_and_hold(&mut app, "Another response in the way");
    pick_skill(&mut app, "Short answers");
    queue_from_composer(&mut app, "Explain the lexer");
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::remove_skill(s, "short-answers").expect("remove the skill");
    });
    release(&app);
    app.wait_until("the message to be refused", |a| a.has_text_containing("Paused"));
    assert_eq!(queued(&app), ["Explain the lexer"], "a message is never sent without its skill");
    assert_eq!(requests_containing(&app, "Explain the lexer"), 0);
}

/// ts: Steer queues text guidance without stopping the active response
#[test]
fn steer_queues_text_guidance_without_stopping_the_active_response() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response before guidance");
    app.fill(COMPOSER_INPUT_KEY, "Use a shorter answer");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the Steer pill", |a| a.button("Steer response").is_some());
    app.wait_until("the steer receipt", |a| a.has_text_containing("Guidance sent"));
    assert_eq!(composer(&app), "");
    app.wait_until("the guidance in the transcript", |a| live_texts(a, "Use a shorter answer") == 1);
    assert!(app.button(STOP).is_some());
    release(&app);
    app.wait_until("the guidance on the wire", |a| {
        a.provider.requests().iter().any(|r| aiden_json::to_string(&r.body).contains("Use a shorter answer"))
    });
    app.wait_until("the reply to finish", |a| a.composer_primary_button().is_some());
    assert_eq!(live_texts(&app, "Use a shorter answer"), 1);
}

/// ts: Steer on a queued message adds it to the running response once
#[test]
fn steer_on_a_queued_message_adds_it_to_the_running_response_once() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Response that takes queued guidance");
    queue_from_composer(&mut app, "Stay queued for later");
    queue_from_composer(&mut app, "Prefer bullet points");
    let second_id = app.state().composer_snap.queued[1].id.clone();
    app.h.focus(&format!("queued-steer-{second_id}"));
    app.press("Enter");
    app.wait_until("the steered row to leave", |a| queued(a).len() == 1);
    assert_eq!(queued(&app), vec!["Stay queued for later"]);
    assert_eq!(live_texts(&app, "Prefer bullet points"), 1);
    assert!(app.state().composer.edit.focused);
    assert!(app.button(STOP).is_some());
    release(&app);
    app.wait_until("the steered text on the wire", |a| requests_with(a, "Prefer bullet points") == 1);
    app.wait_until("the other row as its own turn", |a| requests_with(a, "Stay queued for later") == 1);
    app.wait_until("the reply to finish", |a| a.composer_primary_button().is_some());
    assert_eq!(live_texts(&app, "Prefer bullet points"), 1);
}

/// ts: Stop before Aiden reads accepted Steer guidance keeps it once in the conversation
#[test]
fn stop_before_aiden_reads_accepted_steer_guidance_keeps_it_once_in_the_conversation() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Response that will be stopped");
    app.fill(COMPOSER_INPUT_KEY, "Guidance that must not vanish");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the guidance in the transcript", |a| live_texts(a, "Guidance that must not vanish") == 1);
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| a.button(STOP).is_none());
    assert_eq!(live_texts(&app, "Guidance that must not vanish"), 1);
    assert_eq!(composer(&app), "", "durable history was handed back as an unsent draft");
    release(&app);
    assert!(
        !app.provider
            .requests()
            .iter()
            .any(|r| aiden_json::to_string(&r.body).contains("Guidance that must not vanish"))
    );
}

/// ts: a response finishing while the queue editor is open waits for the saved edit
#[test]
fn a_response_finishing_while_the_queue_editor_is_open_waits_for_the_saved_edit() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Hold until the queued editor opens.");
    queue_from_composer(&mut app, "Original queued text");
    app.click_button("Edit queued message 1");
    app.wait_until("the editor", |a| a.role("dialog", "Edit queued message").is_some());
    app.fill("queued-edit-input", "Saved after completion");
    release(&app);
    app.wait_until("the reply to finish", |a| a.button(STOP).is_none());
    // The modal hides the transcript tree while it owns the keys; the queue stays held.
    assert_eq!(queued(&app).len(), 1);
    assert_eq!(queued(&app)[0], "Original queued text");
    assert_eq!(requests_with(&app, "Original queued text"), 0);
    app.click_button("Save changes");
    app.wait_until("the edited message to send", |a| requests_with(a, "Saved after completion") == 1);
    app.wait_until("the queue to close", |a| !queue_visible(a));
    app.wait_until("the saved reply", |a| {
        a.state().turns.live.is_empty() && a.has_text(aiden_e2e::E2E_ASSISTANT_RESPONSE)
    });
}

/// ts: switching chats retains the queue without delivering it into another conversation
#[test]
fn switching_chats_retains_the_queue_without_delivering_it_into_another_conversation() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Original chat before navigating.");
    queue_from_composer(&mut app, "Only send in the original chat");
    app.click_button("Pause queue");
    let original = app.state().composer_chat_id();
    app.click_button("New Agent");
    app.wait_until("the new chat's empty queue", |a| !queue_visible(a));
    app.fill(COMPOSER_INPUT_KEY, "New chat draft");
    release(&app);
    open_chat(&mut app, &original);
    assert!(queue_visible(&app));
    assert!(app.has_text_containing("Only send in the original chat"));
    assert_eq!(requests_with(&app, "Only send in the original chat"), 0);
    app.click_button("Resume queue");
    app.wait_until("the queue to close", |a| !queue_visible(a));
    app.wait_until("the queued turn", |a| requests_with(a, "Only send in the original chat") == 1);
    let request = app
        .provider
        .requests()
        .iter()
        .find(|r| last_user_text(r).as_deref() == Some("Only send in the original chat"))
        .cloned()
        .expect("the request");
    let body = aiden_json::to_string(&request.body);
    assert!(body.contains("Original chat before navigating."));
    assert!(!body.contains("New chat draft"));
}

/// rust-only: `queue.closeEditor()` when the composer unmounts (renderer/components/queued-messages.tsx:40)
#[test]
fn leaving_the_chat_closes_the_queue_editor_so_the_message_still_goes_out() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Hold while the queued message is edited.");
    queue_from_composer(&mut app, "Send me after the reply");
    let original = app.state().composer_chat_id();
    app.click_button("Edit queued message 1");
    app.wait_until("the editor", |a| a.role("dialog", "Edit queued message").is_some());
    app.fill("queued-edit-input", "An edit nobody saved");
    app.h.update(|s, _| s.navigate(aiden_shell_core::route::Route::Home));
    app.wait_until("the editor to close", |a| a.role("dialog", "Edit queued message").is_none());
    release(&app);
    open_chat(&mut app, &original);
    app.wait_until("the queued turn", |a| requests_with(a, "Send me after the reply") == 1);
    assert_eq!(requests_with(&app, "An edit nobody saved"), 0);
}

/// The first saved chat's id.
fn first_chat(app: &AppHarness) -> String {
    app.state().sidebar.chats.iter().find(|chat| !chat.draft).map(|chat| chat.id.clone()).expect("a saved chat")
}

/// Opens a saved chat through the sidebar host.
fn open_chat(app: &mut AppHarness, id: &str) {
    let id = id.to_owned();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &id, tx));
    app.pump();
}

/// ts: revisiting a running chat can queue and stop its exact response
#[test]
fn revisiting_a_running_chat_can_queue_and_stop_its_exact_response() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Revisited active response");
    let chat = first_chat(&app);
    app.click_button("New Agent");
    open_chat(&mut app, &chat);
    app.wait_until("the running stop button", |a| a.button(STOP).is_some());
    app.fill(COMPOSER_INPUT_KEY, "Queue after revisiting");
    app.press("Enter");
    app.wait_until("the queued row", |a| queued(a).iter().any(|t| t == "Queue after revisiting"));
    assert_eq!(requests_with(&app, "Queue after revisiting"), 0);
    assert!(app.button(STOP).is_some());
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| a.button(STOP).is_none());
    assert!(app.has_text_containing("Paused"));
    assert!(app.has_text_containing("Queue after revisiting"));
    assert_eq!(requests_with(&app, "Queue after revisiting"), 0);
}

/// ts: Stop after revisiting cancels the detached response and permits a new message
#[test]
fn stop_after_revisiting_cancels_the_detached_response_and_permits_a_new_message() {
    let mut app = launched();
    hold(&app);
    app.fill(COMPOSER_INPUT_KEY, "Stop after returning to this chat");
    app.press("Enter");
    app.wait_until("the held response", |a| a.button(STOP).is_some());
    app.wait_until("the held request on the wire", |a| requests_with(a, "Stop after returning to this chat") == 1);
    let chat = first_chat(&app);
    app.click_button("New Agent");
    open_chat(&mut app, &chat);
    app.wait_until("the running stop button", |a| a.button(STOP).is_some());
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| a.button(STOP).is_none());
    app.fill(COMPOSER_INPUT_KEY, "Fresh turn after returning and stopping");
    app.press("Enter");
    app.wait_until("the fresh turn", |a| requests_with(a, "Fresh turn after returning and stopping") == 1);
}

/// ts: Escape in an empty composer stops the response, but not while a draft or menu owns it
#[test]
fn escape_in_an_empty_composer_stops_the_response_but_not_while_a_draft_or_menu_owns_it() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "Response to stop from the keyboard");
    // A draft keeps Escape harmless.
    app.fill(COMPOSER_INPUT_KEY, "Half-written follow-up");
    app.press("Escape");
    assert_eq!(composer(&app), "Half-written follow-up");
    assert!(app.button(STOP).is_some());
    // An open menu consumes Escape to close itself.
    app.fill(COMPOSER_INPUT_KEY, "");
    app.click_button("Choose message action");
    app.wait_until("the menu", |a| a.role("menu", "Choose message action").is_some());
    app.press("Escape");
    app.wait_until("the menu to close", |a| a.role("menu", "Choose message action").is_none());
    assert!(app.button(STOP).is_some());
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Escape");
    app.wait_until("Escape to stop the response", |a| a.button(STOP).is_none());
    assert!(app.composer_primary_button().is_some());
}

/// ts: a blocked send explains itself beside the composer and clears when the draft changes
#[test]
fn a_blocked_send_explains_itself_beside_the_composer_and_clears_when_the_draft_changes() {
    let mut app = launched();
    let reason = "Message text exceeds the 1 MB limit.";
    app.fill(COMPOSER_INPUT_KEY, &"x".repeat(1024 * 1024 + 1));
    app.press("Enter");
    app.wait_until("the blocked-send explanation", |a| a.has_text_containing(reason));
    assert!(
        !app.state()
            .toasts
            .ids()
            .into_iter()
            .filter_map(|id| app.state().toasts.spec(id))
            .any(|t| t.title.contains(reason)),
        "blocked send must explain beside the composer, not as a notification toast"
    );
    assert_eq!(requests_with(&app, &"x".repeat(1024 * 1024 + 1)), 0);
    app.fill(COMPOSER_INPUT_KEY, "A message that fits");
    app.wait_until("the explanation to clear", |a| !a.has_text_containing(reason));
}

/// ts: dragging files over the composer shows a drop target that clears when the drag leaves
#[test]
fn dragging_files_over_the_composer_shows_a_drop_target_that_clears_when_the_drag_leaves() {
    let mut app = launched();
    // Rune's drop hover is a shell event (`on_drop_hover`); the view draws "Drop to attach"
    // while it holds and clears it on leave.
    app.h.update(|s, _| s.composer.drop_hover = true);
    app.pump();
    assert!(app.has_text("Drop to attach"));
    app.h.update(|s, _| s.composer.drop_hover = false);
    app.pump();
    assert!(!app.has_text("Drop to attach"));
}

/// ts: an unsuccessful first message save keeps the workspace bar and draft visible
#[test]
fn an_unsuccessful_first_message_save_keeps_the_workspace_bar_and_draft_visible() {
    let mut app = launched();
    let draft_id = app.state().composer_chat_id();
    let blocked = app.paths().user_data.join("chats").join(format!("{draft_id}.json"));
    std::fs::create_dir_all(&blocked).expect("the blocking directory");
    app.fill(COMPOSER_INPUT_KEY, "Keep this draft after a failed save.");
    app.press("Enter");
    app.wait_until("the save failure", |a| a.h.elements().iter().any(|e| e.role == "alert" && e.text.is_some()));
    assert_eq!(composer(&app), "Keep this draft after a failed save.");
    assert!(app.role("group", "Composer workspace bar").is_some());
    std::fs::remove_dir_all(&blocked).ok();
}

/// ts: workspace bar auto-hides after sending and its appearance setting survives relaunch
#[test]
fn workspace_bar_auto_hides_after_sending_and_its_appearance_setting_survives_relaunch() {
    let mut app = launched();
    let bar = |a: &AppHarness| a.role("group", "Composer workspace bar").is_some();
    assert!(bar(&app));
    app.fill(COMPOSER_INPUT_KEY, "Hide the bar after this persisted user message.");
    app.press("Enter");
    app.wait_until("the bar to hide", |a| !bar(a));
    app.wait_until("the reply", |a| a.button(STOP).is_none());
    let chat_id = first_chat(&app);
    // The Appearance field is driven through settings:set, like the spec.
    app.h.update(|s, _| {
        s.services
            .stores
            .patch_settings(
                aiden_json::json!({
                    "appearance": { "autoHideComposerContext": false }
                })
                .as_object()
                .cloned()
                .expect("an object"),
            )
            .expect("appearance saved");
        s.reload_settings();
        s.sync();
    });
    app.pump();
    assert!(!app.state().appearance.auto_hide_composer_context);
    let mut app = app.relaunch();
    app.wait_until("the composer", |a| a.h.by_key(COMPOSER_INPUT_KEY).is_some());
    open_chat(&mut app, &chat_id);
    assert!(!app.state().appearance.auto_hide_composer_context);
    assert!(bar(&app), "the saved auto-hide setting did not survive relaunch");

    app.h.update(|s, _| {
        s.services
            .stores
            .patch_settings(
                aiden_json::json!({
                    "appearance": { "reduceMotion": "on", "autoHideComposerContext": true }
                })
                .as_object()
                .cloned()
                .expect("an object"),
            )
            .expect("appearance saved");
        s.reload_settings();
        s.sync();
    });
    app.pump();
    let mut app = app.relaunch();
    app.wait_until("the composer", |a| a.h.by_key(COMPOSER_INPUT_KEY).is_some());
    assert!(app.state().applied.reduce_motion, "reduceMotion=on did not survive relaunch");
    open_chat(&mut app, &chat_id);
    assert!(!bar(&app), "the bar must auto-hide again on the persisted chat");
    app.click_button("New Agent");
    app.wait_until("the bar on a new draft", bar);
}

/// ts: Stop pauses queued image and text follow-ups without sending them
#[test]
fn stop_pauses_queued_image_and_text_follow_ups_without_sending_them() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response for stop and resume.");
    paste_image(&mut app, &app_icon_png());
    app.wait_until("the pasted image chip", |a| a.button("Remove Pasted image.png").is_some());
    queue_from_composer(&mut app, "Queued image first");
    queue_from_composer(&mut app, "Queued text second");
    app.wait_until("the queued image thumbnail", |a| a.role("image", "Pasted image.png").is_some());
    app.click_button(STOP);
    app.wait_until("the stop to settle", |a| a.button(STOP).is_none());
    assert_eq!(queued(&app).len(), 2);
    assert!(app.has_text_containing("· Paused"), "the queue status does not say Paused");
    assert!(app.role("image", "Pasted image.png").is_some(), "queued image thumbnail vanished after Stop");
    assert_eq!(requests_with(&app, "Queued image first"), 0);
    assert_eq!(requests_with(&app, "Queued text second"), 0);
    release(&app);
    app.wait_until("stopped reply settles", |a| a.button(STOP).is_none());
    assert_eq!(requests_with(&app, "Queued image first"), 0);
    assert_eq!(requests_with(&app, "Queued text second"), 0);
}

/// ts: messages sent during compaction queue behind it and survive a failed compaction
#[test]
fn messages_sent_during_compaction_queue_behind_it_and_survive_a_failed_compaction() {
    let mut app = launched();
    app.fill(COMPOSER_INPUT_KEY, "Create a chat before compaction queue testing.");
    app.press("Enter");
    app.wait_until("the first reply", |a| a.button(STOP).is_none() && a.has_text(E2E_ASSISTANT_RESPONSE));
    let chat_id = first_chat(&app);
    let sent_during = |a: &AppHarness| -> Vec<String> {
        a.provider
            .requests()
            .iter()
            .filter(|r| r.url.ends_with("/chat/completions"))
            .filter_map(last_user_text)
            .filter(|text| text.starts_with("During compaction"))
            .collect()
    };

    // A failed compaction keeps the queued message and pauses delivery.
    app.provider.fail_tool_free_completions("conversation to summarize", 1, 400).expect("script failing summary");
    hold(&app);
    app.fill(COMPOSER_INPUT_KEY, "/compact");
    app.wait_until("slash palette", |a| a.role("listbox", "Slash commands").is_some());
    app.press("Enter");
    app.wait_until("the compaction status", |a| a.has_text_containing("Compacting chat…"));
    assert_eq!(composer(&app), "");
    // Draft editing includes removing attachments while compaction is in flight.
    paste_image(&mut app, &app_icon_png());
    app.wait_until("the pasted image chip", |a| {
        a.button("Remove Pasted image.png").is_some() && !a.is_disabled("button", "Remove Pasted image.png")
    });
    app.click_button("Remove Pasted image.png");
    app.wait_until("the pasted image chip to disappear", |a| a.button("Remove Pasted image.png").is_none());

    app.click_button("New Agent");
    open_chat(&mut app, &chat_id);
    app.wait_until("compaction status after returning", |a| a.has_text_containing("Compacting chat…"));
    queue_from_composer(&mut app, "During compaction retry");
    assert_eq!(composer(&app), "");
    app.wait_until("the held queue status", |a| a.has_text_containing("Sends after compaction"));
    // Another `/compact` while compaction is running must not release the hold.
    app.fill(COMPOSER_INPUT_KEY, "/compact");
    app.wait_until("slash palette", |a| a.role("listbox", "Slash commands").is_some());
    app.press("Enter");
    assert_eq!(composer(&app), "");
    assert!(app.has_text_containing("Sends after compaction"));
    assert!(sent_during(&app).is_empty());

    release(&app);
    app.wait_until("the failed compaction to pause the queue", |a| a.has_text_containing("· Paused"));
    assert_eq!(queued(&app), vec!["During compaction retry"]);
    assert!(sent_during(&app).is_empty());

    app.click_button("Resume queue");
    app.wait_until("the resumed message to send", |a| sent_during(a) == vec!["During compaction retry"]);
    app.wait_until("the resumed reply to finish", |a| !queue_visible(a) && a.button(STOP).is_none());

    // A completed compaction releases every queued message in order.
    hold(&app);
    app.fill(COMPOSER_INPUT_KEY, "/compact");
    app.wait_until("slash palette", |a| a.role("listbox", "Slash commands").is_some());
    app.press("Enter");
    app.wait_until("the second compaction status", |a| a.has_text_containing("Compacting chat…"));
    assert_eq!(composer(&app), "");
    queue_from_composer(&mut app, "During compaction first");
    app.fill(COMPOSER_INPUT_KEY, "During compaction second");
    app.click_button("Queue message");
    app.wait_until("two queued rows behind compaction", |a| queued(a).len() == 2);
    assert_eq!(sent_during(&app), vec!["During compaction retry"]);

    release(&app);
    app.wait_until("all queued messages released in order", |a| {
        sent_during(a) == vec!["During compaction retry", "During compaction first", "During compaction second"]
    });
    app.wait_until("the queue to close", |a| !queue_visible(a));
}

/// ts: a Steer that misses the finishing response is sent once as the next turn
#[test]
fn a_steer_that_misses_the_finishing_response_is_sent_once_as_the_next_turn() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response before late guidance");
    // The run is past taking input (finishing up after agent_end): main refuses guidance as
    // `run_not_active` and saves nothing.
    app.h.update(|s, _| {
        s.queue.admission_fault_fallback = Some(AdmissionFault::Refuse(RunInputRejectionReason::RunNotActive));
    });
    app.fill(COMPOSER_INPUT_KEY, "Late guidance becomes the next turn");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    release(&app);
    app.wait_until("the late-guidance notice", |a| a.has_text_containing("It will send as your next message"));
    assert_eq!(composer(&app), "");
    app.wait_until("the late guidance as its own turn", |a| {
        a.provider
            .requests()
            .iter()
            .filter(|r| aiden_json::to_string(&r.body).contains("Late guidance becomes the next turn"))
            .count()
            == 1
    });
    app.wait_until("the reply to finish", |a| a.button(STOP).is_none());
    assert_eq!(live_texts(&app, "Late guidance becomes the next turn"), 1);
    assert!(!queue_visible(&app));
    assert_eq!(
        app.provider
            .requests()
            .iter()
            .filter(|r| aiden_json::to_string(&r.body).contains("Late guidance becomes the next turn"))
            .count(),
        1
    );
}

/// ts: rejected and unknown Steer receipts keep the draft without replaying it
#[test]
fn rejected_and_unknown_steer_receipts_keep_the_draft_without_replaying_it() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response before uncertain guidance");
    app.wait_until("the held request on the wire", |a| {
        requests_with(a, "First response before uncertain guidance") == 1
    });
    app.h.update(|s, _| {
        s.queue.admission_faults.push_back(AdmissionFault::Refuse(RunInputRejectionReason::Capacity));
        s.queue.admission_faults.push_back(AdmissionFault::LoseAcknowledgment);
    });
    app.fill(COMPOSER_INPUT_KEY, "Keep this guidance");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.wait_until("the capacity rejection", |a| a.has_text_containing("maximum pending guidance"));
    assert_eq!(composer(&app), "Keep this guidance");

    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("Enter");
    app.wait_until("the lost-acknowledgment notice", |a| a.has_text_containing("couldn't confirm the guidance"));
    assert_eq!(composer(&app), "Keep this guidance");
    release(&app);
    app.wait_until("the admitted guidance on the wire once", |a| {
        a.provider.requests().iter().filter(|r| aiden_json::to_string(&r.body).contains("Keep this guidance")).count()
            == 1
    });
    assert_eq!(composer(&app), "Keep this guidance");
}

/// Guidance refused after the person opened another chat comes back in the chat it was for, and
/// the other chat can send meanwhile.
#[test]
fn a_steer_refused_after_leaving_the_chat_returns_to_that_chats_composer() {
    let mut app = launched();
    hold(&app);
    send_and_hold(&mut app, "First response before leaving");
    let steered = app.state().composer_chat_id();
    app.h.update(|s, _| {
        s.queue.admission_fault_fallback = Some(AdmissionFault::Refuse(RunInputRejectionReason::RunNotActive));
    });
    app.fill(COMPOSER_INPUT_KEY, "Guidance from the first chat");
    app.click_button("Choose message action");
    app.click_role("menuitemradio", "Steer Add guidance without stopping");
    app.h.update(|s, _| {
        assert!(s.composer.sending, "the guidance waits for the run to start");
        s.navigate(Route::Home);
        s.sync();
    });
    assert_ne!(app.state().composer_chat_id(), steered);
    assert!(!app.state().composer.sending, "the new chat isn't held by the other chat's guidance");
    assert_eq!(composer(&app), "");

    app.h.update(|s, _| {
        s.queue.admission_fault_fallback = Some(AdmissionFault::Refuse(RunInputRejectionReason::Capacity));
    });
    app.wait_until("the refusal", |a| a.has_text_containing("maximum pending guidance"));
    assert_eq!(composer(&app), "", "the refused text never lands in another chat");
    app.h.update(|s, _| {
        s.navigate(Route::Chat { chat_id: steered.clone() });
        s.sync();
    });
    assert_eq!(composer(&app), "Guidance from the first chat");
    release(&app);
}

//! port-of: tests/e2e/bot-open-work.spec.ts
//!
//! End-to-end test for Bot Open Work through the real desktop [`AppHarness`]:
//! - the Bot and its durable session are created through the real New bot flow and chat turn,
//! - the open-work item, its source/result links and plain-text evidence come from the real
//!   `App.services.bots.runtime.open_work` (`BotOpenWorkService` backed by the durable store and the
//!   real `BotSessionService` conversation),
//! - the mounted `/bots/<id>` Bot settings panel reads the snapshot and evidence through the real
//!   `bots:openWork:*` IPC handlers and renders `bot_open_work_content_with_edits`,
//!   verifying source evidence plain-text readability and narrow-width editor usability
//!   (1280 / 600 / 390).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::path::Path;

use aiden_bots::open_work::{
    BotOpenWorkEditPatch, BotOpenWorkMutation, BotOpenWorkOrigin, BotOpenWorkResult, BotOpenWorkSource,
    BotOpenWorkState,
};
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use serde_json::Value;

const BOT_NAME: &str = "Work Helper";
const EVIDENCE_TEXT: &str = "Compare <invoice> totals with the order. Keep the original text readable.";

fn a11y_node<S: 'static>(h: &aiden_rune_test::Harness<S>, key: &str) -> Option<Value> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return Some(node);
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            stack.extend(children.iter().cloned());
        }
    }
    None
}

fn field_value<S: 'static>(h: &aiden_rune_test::Harness<S>, key: &str) -> Option<String> {
    a11y_node(h, key).and_then(|n| n.get("value").and_then(Value::as_str).map(str::to_owned))
}

fn snap_if_requested(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    let path = Path::new(&dir).join(format!("{name}.png"));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    app.h.settle();
    drop(app.h.snap_to(path));
}

/// Creates the Bot through the real New bot dialog and waits for its self-intro turn to settle,
/// returning the real Bot id and leaving its chat open.
fn create_bot(app: &mut AppHarness, name: &str) -> String {
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    app.click_role("menuitem", "New bot");
    app.wait_until("New bot dialog", |a| a.role("dialog", "New bot").is_some());
    let name_key =
        app.role("textbox", "Name your Bot").and_then(|n| n.info.key.clone()).expect("Name your Bot textbox");
    app.fill(&name_key, name);
    app.press("Enter");
    let expected = name.to_owned();
    app.wait_until("the Bot's chat opens", |a| {
        a.state().bots_ui.chat_pane.bot_found && a.state().bots_ui.chat_pane.bot_name == expected
    });
    let bot_id = app.state().bots_ui.active_bot_id.clone().expect("active Bot");
    app.wait_until("the self-intro turn settles", |a| {
        let pane = &a.state().bots_ui.chat_pane;
        !pane.entries().is_empty() && !pane.is_running()
    });
    bot_id
}

/// Sends `text` through the real Bot composer and waits for the durable user entry and reply.
fn send_bot_message(app: &mut AppHarness, text: &str) {
    let before = app.provider.requests().into_iter().filter(|request| request.url == "/v1/chat/completions").count();
    app.fill("bcp-composer", text);
    app.press("Enter");
    let expected = text.to_owned();
    app.wait_until("the Bot answers the message", |a| {
        let requests =
            a.provider.requests().into_iter().filter(|request| request.url == "/v1/chat/completions").count();
        let pane = &a.state().bots_ui.chat_pane;
        let entries = pane.entries();
        let replied = entries
            .iter()
            .filter(|entry| matches!(entry, BotTranscriptEntry::Assistant { text, .. } if !text.trim().is_empty()))
            .count()
            >= 2;
        requests > before
            && replied
            && !pane.is_running()
            && entries.iter().any(|entry| matches!(entry, BotTranscriptEntry::User { text, .. } if text == &expected))
    });
}

fn source_submission_for_text(app: &AppHarness, bot_id: &str, text: &str) -> (String, String) {
    let sessions = app.state().services.bots.runtime.sessions.clone();
    let bot_id = bot_id.to_owned();
    let text = text.to_owned();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    rt.block_on(async move {
        let conversation = sessions.conversation(&bot_id).await.expect("open durable conversation");
        // Messages share their numbering with entries and tasks, so there are gaps between them.
        let records = (1..500).filter_map(|id| conversation.submission_by_id(id).expect("read submission"));
        for record in records {
            if record.sub_type == "input"
                && record
                    .content
                    .as_ref()
                    .is_some_and(|content| content.as_str().is_some_and(|value| value == text.as_str()))
            {
                let entry_id = record.entry.expect("source submission entry id");
                return (record.id.to_string(), entry_id.to_string());
            }
        }
        panic!("expected a durable input submission for {text:?}");
    })
}

/// ts: Open work keeps source evidence readable and its editor usable at narrow widths
#[test]
fn open_work_keeps_source_evidence_readable_and_its_editor_usable_at_narrow_widths() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();

    // Create the real Bot through the New bot flow and send a real message whose durable user
    // entry backs the open-work item's source evidence.
    let bot_id = create_bot(&mut app, BOT_NAME);
    send_bot_message(&mut app, EVIDENCE_TEXT);
    let (submission_id, entry_id) = source_submission_for_text(&app, &bot_id, EVIDENCE_TEXT);

    // Seed real durable open-work state through `App.services.bots.runtime.open_work` (the same
    // service the `bots:openWork:*` handlers read): Add with the real person origin (creates the
    // source link), then Edit into Waiting with the reason shown in the page.
    let open_work = &app.state().services.bots.runtime.open_work;
    let initial = open_work.snapshot(&bot_id).expect("initial open work snapshot");
    let added = open_work
        .mutate_by_bot(
            &bot_id,
            BotOpenWorkMutation::Add {
                mutation_id: "11111111-2222-4333-8444-555555555555".to_owned(),
                expected_revision: initial.revision,
                title: "Review invoice".to_owned(),
                note: Some("Reconcile the total with the purchase order.".to_owned()),
            },
            BotOpenWorkOrigin {
                request_id: "open-work-e2e".to_owned(),
                source: BotOpenWorkSource::Person {
                    submission_id: Some(submission_id.clone()),
                    entry_id: Some(entry_id.clone()),
                },
            },
        )
        .expect("add open work item");
    let (item_id, item_rev) = match added {
        BotOpenWorkResult::Ok { item_id, snapshot, .. } => {
            let id = item_id.expect("added item id");
            let rev =
                snapshot.items.iter().find(|item| item.id == id).expect("added item in snapshot").revision.clone();
            (id, rev)
        }
        other => panic!("expected Ok from Add, got {other:?}"),
    };
    let edited = open_work.mutate_by_person(
        &bot_id,
        BotOpenWorkMutation::Edit {
            mutation_id: "22222222-2222-4333-8444-555555555555".to_owned(),
            id: item_id.clone(),
            expected_revision: item_rev,
            patch: BotOpenWorkEditPatch {
                title: Some("Review invoice".to_owned()),
                note: Some("Reconcile the total with the purchase order.".to_owned()),
                state: Some(BotOpenWorkState::Waiting),
                waiting_reason: Some("Waiting for the receipt".to_owned()),
            },
        },
    );
    assert!(matches!(edited, BotOpenWorkResult::Ok { .. }), "edit to Waiting succeeded");
    let persisted = open_work.snapshot(&bot_id).expect("persisted open work snapshot");
    assert_eq!(persisted.items.len(), 1);
    let stored = &persisted.items[0];
    assert_eq!(stored.title, "Review invoice");
    assert_eq!(stored.state, BotOpenWorkState::Waiting);
    assert_eq!(stored.waiting_reason.as_deref(), Some("Waiting for the receipt"));
    assert_eq!(
        stored.source,
        BotOpenWorkSource::Person { submission_id: Some(submission_id.clone()), entry_id: Some(entry_id.clone()) }
    );
    assert!(
        stored.links.iter().any(|link| {
            matches!(
                link,
                aiden_bots::open_work::BotOpenWorkLink::Source { submission_id: sub, entry_id: ent }
                    if sub == &submission_id && ent == &entry_id
            )
        }),
        "the source link is recorded from the real submission origin: {:?}",
        stored.links
    );
    let evidence = open_work
        .evidence(&bot_id, &item_id, "source")
        .expect("read source evidence")
        .expect("source evidence present");
    assert_eq!(evidence.submission_id, submission_id);
    assert_eq!(evidence.entry_id, entry_id);
    assert!(evidence.text.contains("Compare <invoice> totals with the order."), "plain text keeps angle brackets");
    assert!(evidence.text.contains("Keep the original text readable."));
    assert!(!evidence.truncated);

    // Navigate through the real Bots UI: Bots sidebar (already mounted on Bot routes) ->
    // Work Helper -> "Work Helper settings" -> the Settings panel's Open work page.
    if app.role("navigation", "Bots").is_none() {
        app.click_role("button", "Bots");
    }
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", BOT_NAME);
    app.wait_until("Work Helper chat opens", |a| a.state().bots_ui.active_bot_id.as_deref() == Some(bot_id.as_str()));
    app.click_role("button", "Work Helper settings");
    app.wait_until("the Bot settings panel opens", |a| {
        a.h.by_key("bot-side-panel").is_some()
            || !a.h.all_by_role("tablist").is_empty()
            || a.role("tabpanel", "Settings").is_some()
    });

    // The TS page opens Open work from a row in the Settings tabpanel; the desktop Bot settings
    // panel also offers the Open work tab directly.
    let mut opened = false;
    if let Some(panel) = app.h.by_role("tabpanel", "Settings") {
        let prefix = format!("{}/", panel.info.path);
        let open_work_button = app.h.all_by_role("button").into_iter().find(|node| {
            node.info.path.starts_with(&prefix) && node.name().is_some_and(|name| name.starts_with("Open work"))
        });
        if let Some(node) = open_work_button {
            app.h.click_node(&node);
            app.pump();
            opened = true;
        }
    }
    if !opened && app.h.by_key("bot-panel-tab-open_work").is_some() {
        app.click_role("tab", "Open work");
        opened = true;
    }
    assert!(opened, "Open work is reachable from the Bot settings panel");
    app.wait_until("the real open work snapshot shows", |a| a.has_text("Waiting · Waiting for the receipt"));
    assert_eq!(app.state().bots_ui.open_work_page.snapshot.bot_id, bot_id);
    assert_eq!(app.state().bots_ui.open_work_page.snapshot.revision, persisted.revision);
    assert_eq!(app.state().bots_ui.open_work_page.snapshot.items.len(), 1);
    assert_eq!(app.state().bots_ui.open_work_page.snapshot.items[0].id, item_id);
    assert!(app.has_text("Review invoice"), "the item title shows");

    // View request opens the source evidence dialog with plain text (angle brackets preserved,
    // never HTML). The real service titles evidence with the item title. The action row overflows
    // the 360pt panel horizontally (no wrap), so activate the real button through its native
    // keyboard focus path.
    let view_request = app.h.by_role("button", "View request").expect("View request button");
    let view_request_key = view_request.key().to_owned();
    app.h.focus(&view_request_key);
    app.pump();
    app.press("Space");
    app.wait_until("the evidence dialog opens", |a| a.role("dialog", "Review invoice").is_some());
    assert!(app.role("dialog", "Review invoice").is_some(), "evidence dialog visible");
    assert!(
        app.has_text_containing("Compare <invoice> totals with the order."),
        "the source text keeps its angle brackets as plain text"
    );
    assert!(app.has_text_containing("Keep the original text readable."), "the full source text is readable");

    // Close hides the evidence dialog.
    app.click_role("button", "Close");
    app.wait_until("the evidence dialog closes", |a| a.role("dialog", "Review invoice").is_none());

    // Edit opens the editor populated with "Review invoice".
    app.click_role("button", "Edit work Review invoice");
    app.wait_until("the editor opens", |a| a.h.by_key("ow-editor").is_some());
    assert_eq!(
        field_value(&app.h, "ow-title-input").as_deref(),
        Some("Review invoice"),
        "Work title input is populated with Review invoice"
    );

    // At 1280px, 600px, and 390px: Save work stays inside the viewport without horizontal
    // content overflow, and Work title stays focusable/accessible. The narrow widths collapse
    // the primary sidebar, matching the chat shell's own responsive behavior.
    app.click_button("Hide sidebar");
    app.wait_until("the sidebar collapses", |a| a.button("Show sidebar").is_some());
    for width in [1280.0_f32, 600.0_f32, 390.0_f32] {
        app.resize((width, 900.0));
        app.pump();
        app.h.update(|_, tx| tx.scroll_into_view("ow-editor-submit".to_owned()));
        app.pump();
        let save = app.h.by_key("ow-editor-submit").expect("Save work button");
        assert_eq!(save.name(), Some("Save work"));
        let [sx, sy, sw, sh] = save.info.rect;
        assert!(
            sx >= -1.0 && sx + sw <= width + 1.0 && sy >= -1.0 && sy + sh <= 901.0,
            "Save work button must stay in viewport at width {width}: {:?}",
            save.info.rect
        );
        let root_rect = app.h.by_key("bot-open-work-content").expect("root").info.rect;
        assert!(root_rect[2] <= width + 1.0, "Open work content overflows width {width}: {root_rect:?}");
        app.h.focus("ow-title-input");
        app.pump();
        assert!(
            app.h.focused().is_some_and(|key| key.ends_with("ow-title-input")),
            "Work title stays focusable at width {width}"
        );
        let title_input = app.h.by_key("ow-title-input").expect("Work title textbox");
        assert_eq!(title_input.name(), Some("Work title"));
    }

    snap_if_requested(&mut app, "open-work-editor");
    let head = app
        .state()
        .services
        .bots
        .runtime
        .profile_dir
        .join("bot-service")
        .join(aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never use the real Keychain");
}

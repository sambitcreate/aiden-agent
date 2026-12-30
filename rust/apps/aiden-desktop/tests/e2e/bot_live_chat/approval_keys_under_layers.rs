//! ⌘↩ and ⌘⌫ never reach a waiting approval through a dialog or a menu of the Bots pages
//! (`typingRedirectBlockedByOverlay`, renderer/lib/composer-type-focus.ts:130, asked at
//! renderer/lib/approval-shortcuts.ts:77).

use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
use aiden_bots::memory::{BotMemoryOperation, BotMemoryTarget};
use aiden_desktop::app::App;
use aiden_feature_bots_pages::chat_pane::BotCostConsent;
use aiden_feature_bots_pages::memory_page::{BotMemoryTarget as PageTarget, MemoryEditDialog};
use aiden_feature_bots_pages::open_work_page::{OpenWorkEvidence, OpenWorkEvidenceRead};
use aiden_feature_bots_pages::routines::RoutineEditorDraft;

use super::message_box::{answer_key, ask, launch, new_bot};
use super::*;

/// A Bot whose command waits for an answer, with an empty message box.
struct Waiting {
    app: AppHarness,
    bot_id: String,
    answer: std::thread::JoinHandle<BotApprovalAnswer>,
}

impl Waiting {
    fn start(workspace: &str) -> Self {
        let mut app = launch(workspace);
        let bot_id = new_bot(&mut app, "Meal Planner");
        let answer = ask(&app, &bot_id, "wait-1", "rm -r old-lists");
        app.wait_until("the card", |a| a.state().bots_ui.chat_pane.approval_on_keys().is_some());
        Self { app, bot_id, answer }
    }

    /// Both keys, with the approval still on show afterwards.
    fn keys_do_nothing(&mut self, over: &str) {
        for allow in [true, false] {
            self.key_does_nothing(allow, over);
        }
    }

    fn key_does_nothing(&mut self, allow: bool, over: &str) {
        answer_key(&mut self.app, allow, false);
        let waits = self.app.state().services.bots.runtime.approvals.pending(Some(&self.bot_id)).len();
        assert_eq!(waits, 1, "{over} has the keys (allow: {allow})");
    }

    /// With nothing on top, the key answers.
    fn deny(mut self) {
        answer_key(&mut self.app, false, false);
        let Self { mut app, bot_id, answer } = self;
        app.wait_until("the answer", |a| a.state().services.bots.runtime.approvals.pending(Some(&bot_id)).is_empty());
        assert_eq!(answer.join().expect("answered"), BotApprovalAnswer::Deny);
    }

    fn show(&mut self, view: &str) {
        self.app.h.update(|s, _| {
            s.bots_ui.panel_open = true;
            s.bots_ui.panel_tab = view.to_owned();
        });
        // A view is read as it opens, which closes what was open in it.
        self.app.pump();
        self.app.h.settle();
    }
}

fn layers(app: &AppHarness) -> usize {
    ["dialog", "alertdialog", "menu", "listbox"].map(|role| app.h.all_by_role(role).len()).into_iter().sum()
}

/// rust-only: "Forget everything …?" is a question of its own (`bot-memory-page.tsx:501`).
#[test]
fn the_approval_keys_do_not_answer_through_forget_all() {
    let mut waiting = Waiting::start("Bot Keys Forget All E2E");
    let add = [BotMemoryOperation::Add { content: "Cooks on Sundays.".to_owned() }];
    let memory = &waiting.app.state().services.bots.runtime.memory;
    memory.apply(&waiting.bot_id, BotMemoryTarget::User, &add, &Default::default()).expect("memory");
    waiting.show("memory");
    let app = &mut waiting.app;
    app.wait_until("the memory", |a| a.has_text("Cooks on Sundays."));
    app.click_button("Forget all");
    let title = "Forget everything Meal Planner remembers?";
    app.wait_until("the question", |a| a.role("alertdialog", title).is_some());
    app.h.focus("bot-memory-forget-cancel");
    assert!(app.h.focused().is_some_and(|key| key.contains("bot-memory-forget-cancel")));
    waiting.keys_do_nothing("Forget all");
    let app = &mut waiting.app;
    assert!(app.role("alertdialog", title).is_some(), "the question still stands");

    // Left behind in a view that is not on screen, the question covers nothing.
    waiting.show("activity");
    assert!(waiting.app.state().bots_ui.memory_page.confirm_forget_all);
    waiting.app.h.update(|_, tx| tx.blur());
    waiting.deny();
}

/// rust-only: the sidebar's row menu and its Delete question (`bot-delete-dialog.tsx`).
#[test]
fn the_approval_keys_do_not_answer_through_the_sidebars_menu_and_delete_question() {
    let mut waiting = Waiting::start("Bot Keys Delete E2E");
    let more = aiden_feature_bots::bot_sidebar::more_key(&waiting.bot_id);
    waiting.app.click_key(&more);
    waiting.app.wait_until("the row's menu", |a| a.role("menuitem", "Delete Bot").is_some());
    waiting.keys_do_nothing("the row's menu");

    waiting.app.click_role("menuitem", "Delete Bot");
    waiting.app.wait_until("the question", |a| a.role("alertdialog", "Delete Meal Planner?").is_some());
    waiting.app.h.focus("bot-delete-cancel");
    assert!(waiting.app.h.focused().is_some_and(|key| key.contains("bot-delete-cancel")));
    waiting.keys_do_nothing("the Delete question");

    waiting.app.click_key("bot-delete-cancel");
    waiting.app.wait_until("no question", |a| a.role("alertdialog", "Delete Meal Planner?").is_none());
    waiting.app.h.update(|_, tx| tx.blur());
    waiting.deny();
}

/// rust-only: every other dialog, menu and list that the panel and the chat open themselves.
#[test]
fn the_approval_keys_do_not_answer_through_any_dialog_of_the_panel() {
    type Set = fn(&mut App, bool);
    let cases: [(&str, &str, Set); 11] = [
        ("settings", "Quiet hours", |s, on| s.bots_ui.quiet_hours_open = on),
        ("settings", "Disable a tool", |s, on| s.bots_ui.advanced.tools.picking = on),
        ("settings", "the model list", |s, on| {
            "ba-model-btn".clone_into(&mut s.bots_ui.picking_model);
            s.bots_ui.model_picker.set_open(on);
        }),
        ("settings", "the look", |s, on| s.bots_ui.photo_ui.look_open = on),
        ("activity", "a new routine", |s, on| {
            s.bots_ui.routine_editor = on.then(|| RoutineEditorDraft::blank("UTC", "2026-12-30"));
        }),
        ("routines", "a new routine in the list", |s, on| {
            s.bots_ui.routine_editor = on.then(|| RoutineEditorDraft::blank("UTC", "2026-12-30"));
        }),
        ("routines", "a watch's removal", |s, on| {
            let watch = aiden_json::from_value(aiden_json::json!({
                "id": "watch-1", "botId": "bot-1", "name": "New mail", "prompt": "Tell me.",
                "condition": { "kind": "email" }, "everyMinutes": 60, "revision": "1", "templateId": "gmail",
                "enabled": true, "state": "watching",
            }));
            s.bots_ui.connector_watches.watches = vec![watch.expect("a watch")];
            s.bots_ui.connector_watches.confirm_remove_id = on.then(|| "watch-1".to_owned());
        }),
        ("memory", "a memory's editor", |s, on| {
            s.bots_ui.memory_page.edit_dialog = on.then(|| MemoryEditDialog {
                target: PageTarget::User,
                entry_id: "entry-1".to_owned(),
                draft: "Cooks on Sundays.".to_owned(),
                error: None,
            });
        }),
        ("open_work", "a proof", |s, on| {
            s.bots_ui.open_work_page.evidence = on.then(|| OpenWorkEvidence {
                item_id: "item-1".to_owned(),
                kind: "result".to_owned(),
                shown: OpenWorkEvidenceRead::Loading,
            });
        }),
        ("peers", "Bot messaging", |s, on| {
            if !on {
                s.bots_ui.panel_tab = "activity".to_owned();
            }
        }),
        ("activity", "a cost question", |s, on| {
            s.bots_ui.chat_pane.cost_consent = on.then(|| BotCostConsent {
                bot_id: s.bots_ui.chat_pane.bot_id.clone(),
                submission_id: "turn-1".to_owned(),
                expected_submission_id: "turn-1".to_owned(),
                expected_cost_receipt_id: "cost-1".to_owned(),
            });
        }),
    ];
    let mut waiting = Waiting::start("Bot Keys Panel E2E");
    for (view, name, set) in cases {
        waiting.show("activity");
        let before = layers(&waiting.app);
        waiting.show(view);
        for allow in [true, false] {
            // A list may take ⌘↩ as the choice of its first row and close, as main's does (`cmdk`).
            waiting.app.h.update(|s, tx| {
                set(s, true);
                tx.blur();
            });
            waiting.app.pump();
            assert!(layers(&waiting.app) > before, "{name} is on show");
            waiting.key_does_nothing(allow, name);
        }
        waiting.app.h.update(|s, _| set(s, false));
        waiting.app.pump();
        assert_eq!(layers(&waiting.app), before, "{name} is gone");
    }
    waiting.app.h.update(|_, tx| tx.blur());
    waiting.deny();
}

/// rust-only: a menu or a list of choices on a page of the panel (`PanelSelect`).
#[test]
fn the_approval_keys_do_not_answer_through_a_menu_of_a_page() {
    let mut waiting = Waiting::start("Bot Keys Menu E2E");
    let add = [BotMemoryOperation::Add { content: "Cooks on Sundays.".to_owned() }];
    let memory = &waiting.app.state().services.bots.runtime.memory;
    memory.apply(&waiting.bot_id, BotMemoryTarget::User, &add, &Default::default()).expect("memory");
    waiting.show("memory");
    waiting.app.wait_until("the memory", |a| a.has_text("Cooks on Sundays."));
    let before = layers(&waiting.app);
    waiting.app.click_button("Memory options");
    waiting.app.wait_until("the menu", |a| layers(a) > before);
    waiting.app.h.update(|_, tx| tx.blur());
    waiting.keys_do_nothing("the memory's menu");

    waiting.app.press("Escape");
    waiting.app.wait_until("no menu", |a| layers(a) == before);
    waiting.app.h.update(|_, tx| tx.blur());
    waiting.deny();
}

/// rust-only: what is pressed in the page of the Bot's browser belongs to the page; main's window never
/// hears it, because the page is a view of its own. The browser's menus hold the keys as well.
#[test]
fn the_approval_keys_do_not_answer_from_the_page_or_a_menu_of_the_bots_browser() {
    let mut waiting = Waiting::start("Bot Keys Browser E2E");
    let app = &mut waiting.app;
    let engine = crate::browser_window_free::Held::install(app);
    engine.let_go("create");
    app.click_button("Show panel");
    let workspace_of = |a: &AppHarness| a.state().bots_ui.browser_tab.workspace_id.clone();
    let is_a_bots = |id: &str| aiden_browser::bot_workspaces::bot_id_for_browser_workspace(id).is_some();
    app.wait_until("the Bot's browser", |a| is_a_bots(&workspace_of(a)));
    let workspace = workspace_of(app);
    let explicit = aiden_browser::engine::UserAction::explicit();
    let browser = &app.state().services.browser;
    browser.open_tab(explicit, &workspace, Some("http://127.0.0.1:9/slow"), None, None, true).expect("a page");
    app.wait_until("its browser in Activity", |a| a.button("Meal Planner’s browser").is_some());
    app.click_button("Meal Planner’s browser");
    app.wait_until("the page", |a| a.role("tab", "Slow page").is_some());
    let tab = app.state().services.browser.get_state(&workspace).tabs[0].id.clone();
    // The engine of this test paints nothing; the page is there as soon as a picture of it is.
    app.h.update(|s, _| {
        s.browser.surfaces.insert(tab, (rune::NativeSurface::new(), 0));
    });
    app.h.settle();
    let page = aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY;
    app.h.focus(page);
    assert!(app.h.focused().is_some_and(|key| key.contains(page)));
    waiting.keys_do_nothing("the page");

    waiting.app.h.update(|s, tx| {
        s.browser.ui.more_menu_open = true;
        tx.blur();
    });
    waiting.app.pump();
    waiting.keys_do_nothing("the browser's menu");
    waiting.app.h.update(|s, tx| {
        s.browser.ui.more_menu_open = false;
        tx.blur();
    });
    waiting.app.pump();
    waiting.deny();
}

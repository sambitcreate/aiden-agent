//! port-of: renderer/components/composer.test.tsx

use aiden_composer_core::draft_store::{DraftDelivery, DraftStorage, DraftStorageFull, DraftStore, MemoryDraftStorage};
use aiden_composer_core::submission::BusySendMode;
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, SendMode, WorkspaceEntry};
use pretty_assertions::assert_eq;

use super::{focused_on, mount, states};

/// ts: uncertain composer submission restores text without automatically resending
#[test]
fn uncertain_composer_submission_restores_text_without_resending() {
    let mut store = DraftStore::new(MemoryDraftStorage::default());
    store.save_text("test-chat", "Change the plan", 1.0);
    store.mark_submission("test-chat", "Change the plan").expect("saved");
    store.save_text("test-chat", "", 2.0);
    assert_eq!(store.load("test-chat").text, "Change the plan");
    assert_eq!(store.load("test-chat").unresolved_text.as_deref(), Some("Change the plan"));
    store.save_text("test-chat", "A newer thought", 3.0);
    store.settle_submission("test-chat", true, "A newer thought");
    assert_eq!(store.load("test-chat").text, "A newer thought");
    assert_eq!(store.load("test-chat").unresolved_text, None);
}

struct FullStorage;
impl DraftStorage for FullStorage {
    fn get(&self, _key: &str) -> Option<String> {
        None
    }
    fn set(&mut self, _key: &str, _value: &str) -> Result<(), DraftStorageFull> {
        Err(DraftStorageFull)
    }
    fn remove(&mut self, _key: &str) {}
}

/// ts: submission refuses to clear a draft when its recovery marker cannot be saved
#[test]
fn submission_refuses_to_clear_a_draft_when_its_recovery_marker_cannot_be_saved() {
    let mut store = DraftStore::new(FullStorage);
    let error = store.mark_submission("full-storage-chat", "Keep this text").expect_err("quota exceeded");
    assert!(error.to_string().contains("could not save this draft"), "{error}");
}

/// ts: undelivered Steer guidance is appended to the draft, never resent
#[test]
fn undelivered_steer_guidance_is_appended_to_the_draft_never_resent() {
    let mut store = DraftStore::new(MemoryDraftStorage::default());
    store.save_text("guidance-chat", "Unsent note", 1.0);
    assert_eq!(store.restore_undelivered_guidance("guidance-chat", &["Use smaller commits".to_owned()]), None);
    assert_eq!(store.load("guidance-chat").text, "Unsent note\n\nUse smaller commits");

    store.mount("guidance-chat");
    let delivered = store.restore_undelivered_guidance("guidance-chat", &["Second thought".to_owned()]);
    store.unmount("guidance-chat");
    assert_eq!(delivered, Some(DraftDelivery::Guidance(vec!["Second thought".to_owned()])));
    assert_eq!(store.load("guidance-chat").text, "Unsent note\n\nUse smaller commits");
}

/// ts: busy composer actions are closed while Stop is settling
#[test]
fn busy_composer_actions_are_closed_while_stop_is_settling() {
    // Adapted: the TS test greps composer.tsx; this checks the behaviour it guards.
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Also add tests");
    h.settle();
    assert!(!states(&h, "button", "Queue message").contains(&"disabled".to_owned()));
    assert!(h.click("composer-stop"));
    h.settle();
    assert_eq!(h.state().stops, 1);
    assert!(states(&h, "button", "Queue message").contains(&"disabled".to_owned()), "no Queue while stopping");
    assert!(states(&h, "button", "Stop generating").contains(&"disabled".to_owned()));
    h.focus(COMPOSER_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert!(h.state().sent.is_empty(), "Return admits nothing while Stop settles");
    assert_eq!(h.state().draft(), "Also add tests", "the draft is kept");
}

/// A ready chat sends with Return, clears the draft and keeps focus in the message box; a
/// busy one queues, or steers when Steer is chosen (D9).
#[test]
fn return_sends_and_a_busy_reply_queues_or_steers() {
    let mut h = mount(FakeComposerHost::new());
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Fix the login bug");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!((h.state().sent[0].0.text.as_str(), h.state().sent[0].1), ("Fix the login bug", SendMode::Send));
    assert_eq!(h.state().draft(), "");
    assert!(focused_on(&h, COMPOSER_INPUT_KEY));

    h.update(|s, _| {
        s.snap.is_generating = true;
        s.snap.steer_available = true;
    });
    h.settle();
    h.type_text("Then deploy");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent[1].1, SendMode::Queue);
    assert!(h.by_role("list", "Queued messages").is_some());

    assert!(h.click("composer-busy-mode"));
    h.settle();
    assert!(h.by_role("menuitemradio", "Steer").is_some(), "the chevron opens the mode menu");
    assert!(h.click("composer-busy-menu-steer"));
    h.settle();
    assert_eq!(h.state().snap.busy_mode, BusySendMode::Steer);
    assert!(h.by_role("menu", "Choose message action").is_none(), "picking a mode closes the menu");
    assert!(h.by_role("button", "Steer response").is_some());
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Use smaller commits");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().sent[2].1, SendMode::Steer);

    // Esc from an empty message stops the reply.
    h.press("Escape");
    h.settle();
    assert_eq!(h.state().stops, 1);
}

/// The slash palette lists only v0.1's commands and runs one with Return (D10).
#[test]
fn the_slash_palette_lists_v0_1_commands_and_runs_one() {
    let mut h = mount(FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("api", "api", 1)], Some("api")));
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("/");
    h.settle();
    let listbox = h.by_role("listbox", "Slash commands").expect("the palette");
    assert!(listbox.key().ends_with("slash-palette"));
    let names: Vec<String> = h
        .all_by_role("option")
        .iter()
        .filter_map(|n| n.name().and_then(|s| s.split(' ').next()).map(str::to_owned))
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(sorted, ["/compact", "/copy", "/delete", "/hotkeys", "/model", "/name", "/new", "/settings"]);
    h.type_text("sett");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().slash_runs, [("settings".to_owned(), String::new())]);
    assert_eq!(h.state().draft(), "");
    assert!(h.state().sent.is_empty());
}

/// rust-only: in a short window the palette's list is capped at `min(24rem, 52vh)` and
/// scrolls, so the arrow keys never move the selection out of sight; a window under 520 pt
/// drops the detail column (`composer-slash-palette.tsx` `max-h-[min(24rem,52vh)]
/// overflow-y-auto`, `max-[520px]:hidden`).
#[test]
fn the_slash_palette_scrolls_its_selection_into_view_in_a_short_window() {
    let mut h = aiden_rune_test::Harness::mount(
        FakeComposerHost::new(),
        aiden_feature_composer::fake::view,
        (480.0, 420.0),
        false,
    );
    h.settle();
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("/");
    h.settle();
    let listbox = h.rt.presented("slash-palette").expect("the palette").0;
    assert!(listbox[3] <= 420.0 * 0.52 + 0.5, "capped at 52vh: {listbox:?}");
    let options: Vec<String> = h.all_by_role("option").iter().map(|n| n.key().to_owned()).collect();
    let last = options.last().expect("options").rsplit('/').next().unwrap_or_default().to_owned();
    h.press("ArrowUp");
    h.settle();
    let row = h.rt.presented(&last).expect("the last row").0;
    assert!(
        row[1] >= listbox[1] - 0.5 && row[1] + row[3] <= listbox[1] + listbox[3] + 0.5,
        "the wrapped-to row is scrolled into view: {row:?} in {listbox:?}"
    );
    let detail = "Open Aiden settings.";
    assert!(
        !super::subtree_texts(&h, "slash-palette").iter().any(|t| t == detail),
        "a narrow window hides the detail column"
    );
    let mut wide = mount(FakeComposerHost::new());
    wide.focus(COMPOSER_INPUT_KEY);
    wide.type_text("/");
    wide.settle();
    assert!(super::subtree_texts(&wide, "slash-palette").iter().any(|t| t == detail), "a wide one shows it");
}

/// rust-only: while compacting, the status line says so in words only, adds the queue clause
/// when messages wait, and offers Cancel when the chat can cancel it (`composer.tsx`).
#[test]
fn the_compaction_status_names_the_queue_and_offers_cancel() {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.compacting = true;
    let mut h = mount(host);
    let status = |h: &aiden_rune_test::Harness<FakeComposerHost>| {
        h.by_key("composer-compacting").and_then(|n| n.info.text.clone()).unwrap_or_default()
    };
    assert_eq!(status(&h), "Compacting chat…");
    assert!(h.by_key("composer-cancel-compaction").is_none(), "no Cancel without a way to cancel");
    h.update(|s, _| {
        s.snap.queue_during_compaction = true;
        s.snap.can_cancel_compaction = true;
    });
    h.settle();
    assert_eq!(status(&h), "Compacting chat… Messages you send now wait until it finishes.");
    assert!(h.click("composer-cancel-compaction"));
    h.settle();
    assert_eq!(h.state().compaction_cancels, 1);
}

/// Rust-only: holding the busy label for `BUSY_SEND_HOLD_MS` opens the mode menu instead of
/// sending, and picking a mode from it sends the draft in that mode (`busy-send-button.tsx`).
#[test]
fn holding_the_busy_label_opens_the_mode_menu_and_a_pick_sends_in_that_mode() {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    let mut h = mount(host);
    h.focus(COMPOSER_INPUT_KEY);
    h.type_text("Then deploy");
    h.settle();
    let (x, y) = h.rt.find("composer-busy-send").expect("the busy label");
    h.rt.pointer_move(x, y);
    h.rt.pointer_down(x, y);
    h.advance(500.0);
    h.rt.pointer_up(x, y);
    h.settle();
    assert!(h.state().sent.is_empty(), "a hold that opened the menu is not also a send");
    assert!(h.by_role("menu", "Choose message action").is_some(), "the hold opened the menu");
    assert!(h.click("composer-busy-menu-steer"));
    h.settle();
    assert_eq!(h.state().snap.busy_mode, BusySendMode::Steer);
    assert_eq!(h.state().sent.len(), 1);
    assert_eq!((h.state().sent[0].0.text.as_str(), h.state().sent[0].1), ("Then deploy", SendMode::Steer));
}

/// Rust-only: with nothing to send the busy label is `aria-disabled` and sends nothing, but a
/// secondary click or Up on it still opens the menu, and picking only switches the mode.
#[test]
fn an_empty_draft_dims_the_busy_label_but_its_menu_still_opens() {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.is_generating = true;
    host.snap.steer_available = true;
    let mut h = mount(host);
    h.settle();
    assert!(states(&h, "button", "Queue message").contains(&"disabled".to_owned()));
    assert!(h.click("composer-busy-send"));
    h.settle();
    assert!(h.state().sent.is_empty());
    assert!(h.by_role("menu", "Choose message action").is_none(), "a click is not a hold");

    assert!(h.context_click("composer-busy-send"));
    h.settle();
    assert!(h.by_role("menu", "Choose message action").is_some(), "a secondary click opens the menu");
    h.press("Escape");
    h.settle();
    assert!(h.by_role("menu", "Choose message action").is_none());

    h.focus("composer-busy-send");
    h.press("ArrowUp");
    h.settle();
    assert!(h.by_role("menu", "Choose message action").is_some(), "Up opens the menu");
    assert_eq!(h.focused().as_deref().map(|k| k.ends_with("composer-busy-menu-steer")), Some(true));
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().snap.busy_mode, BusySendMode::Steer);
    assert!(h.state().sent.is_empty(), "with nothing to send a pick only switches");
}

/// rust-only (`composerContextChips`, `ComposerContextBar`): a draft's workspace chip sits in
/// the "Composer workspace bar" strip above the card, not in the footer; once the chat has a
/// message the strip hides (auto-hide is on by default).
#[test]
fn the_workspace_chip_lives_in_the_context_bar_of_a_draft_only() {
    let mut h = mount(FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("api", "api", 1)], Some("api")));
    let bar = h.by_role("group", "Composer workspace bar").expect("a draft shows the bar");
    let chip = h.by_role("button", "Choose a workspace").expect("the workspace chip");
    let (bar, chip) = (bar.info.rect, chip.info.rect);
    assert!(chip[1] >= bar[1] && chip[1] + chip[3] <= bar[1] + bar[3], "the chip is inside the bar");
    let card = h.by_key(aiden_feature_composer::COMPOSER_KEY).expect("the card").info.rect;
    assert!(bar[1] < card[1], "the bar sits above the card");

    h.update(|s, _| s.snap.has_messages = true);
    h.settle();
    assert!(h.by_role("group", "Composer workspace bar").is_none(), "a started chat hides the bar");
    assert!(h.by_role("button", "Choose a workspace").is_none());
}

/// rust-only (`.composer-shell:focus-within`, the TS source-grep case "composer focus tints the
/// whole shell, not only the textarea"): focus anywhere in the composer tints the whole card,
/// the attach button as much as the textarea, and the tint goes when focus leaves.
#[test]
fn focus_anywhere_in_the_composer_tints_the_whole_shell() {
    let mut h = mount(FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("api", "api", 1)], Some("api")));
    let card = |h: &aiden_rune_test::Harness<FakeComposerHost>| {
        h.by_key(aiden_feature_composer::COMPOSER_KEY).expect("the card").info.fill
    };
    let rest = card(&h);
    h.focus(COMPOSER_INPUT_KEY);
    h.settle();
    let tinted = card(&h);
    assert_ne!(tinted, rest, "the textarea's focus tints the card");
    h.focus("composer-attach");
    h.settle();
    assert!(focused_on(&h, "composer-attach"), "focus is on {:?}", h.focused());
    assert_eq!(card(&h), tinted, "a footer control keeps the same tint");
    // The workspace chip sits in the context bar above the card, outside the shell.
    h.focus(aiden_feature_composer::PICKER_TRIGGER_KEY);
    h.settle();
    assert_eq!(card(&h), rest, "the tint goes when focus leaves the shell");
}

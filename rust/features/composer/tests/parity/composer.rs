//! port-of: renderer/components/composer.test.tsx

use aiden_composer_core::draft_store::{DraftDelivery, DraftStorage, DraftStorageFull, DraftStore, MemoryDraftStorage};
use aiden_composer_core::submission::BusySendMode;
use aiden_composer_core::todo::{TodoSnapshotView, TodoTaskView, TodoViewStatus};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    APPROVALS_OPTIONS_KEY, APPROVALS_TRIGGER_KEY, APPROVALS_WORKSPACE_SETTINGS_KEY, ApprovalMode, COMPOSER_INPUT_KEY,
    ComposerApprovalsPatch, SendMode, WorkspaceApprovals, WorkspaceEntry, approval_choice_key,
};
use pretty_assertions::assert_eq;

use super::{focused_on, mount, states, subtree_texts};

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
    assert!(h.by_role("region", "Queued messages").is_some());

    assert!(h.click("composer-busy-mode"));
    h.settle();
    assert!(
        h.by_role("menuitemradio", "Steer Add guidance without stopping").is_some(),
        "the chevron opens the mode menu"
    );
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
        .filter_map(|n| n.name().and_then(|s| s.split(" ").next()).map(str::to_owned))
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        ["Choose", "Compact", "Copy", "Delete", "Keyboard", "New", "Open", "Rename"],
        "each option is named by its title (then description), as React renders it"
    );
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

/// Rust-only: a press survives a block docking above the composer. The agent's todo panel
/// docks once the running reply reports its todos, which can land mid-gesture; React keeps
/// the composer's DOM node in place, so the held label opens its menu and the composer keeps
/// focus instead of the press ending cancelled and focus falling to the transcript.
#[test]
fn a_hold_on_the_busy_label_survives_the_todo_panel_docking_above_the_composer() {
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
    h.advance(100.0);
    h.update(|s, _| {
        s.snap.todo = Some(TodoSnapshotView {
            chat_id: "chat-1".to_owned(),
            ready: true,
            unavailable_reason: None,
            tasks: vec![TodoTaskView {
                id: 1,
                subject: "Ship it".to_owned(),
                status: TodoViewStatus::InProgress,
                active_form: None,
                blocked_by: None,
            }],
        });
    });
    h.advance(400.0);
    assert!(
        h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Ship it"))),
        "the todo panel docked above the composer"
    );
    assert!(h.by_role("menu", "Choose message action").is_some(), "the hold opened the menu");
    h.rt.pointer_up(x, y);
    h.settle();
    assert!(h.state().sent.is_empty(), "a hold that opened the menu is not also a send");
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
    let chip = h.by_role("button", "api. Choose a workspace.").expect("the workspace chip");
    let (bar, chip) = (bar.info.rect, chip.info.rect);
    assert!(chip[1] >= bar[1] && chip[1] + chip[3] <= bar[1] + bar[3], "the chip is inside the bar");
    let card = h.by_key(aiden_feature_composer::COMPOSER_KEY).expect("the card").info.rect;
    assert!(bar[1] < card[1], "the bar sits above the card");

    h.update(|s, _| s.snap.has_messages = true);
    h.settle();
    assert!(h.by_role("group", "Composer workspace bar").is_none(), "a started chat hides the bar");
    assert!(h.by_role("button", "api. Choose a workspace.").is_none());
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

fn mount_approvals(
    no_workspace: bool,
    approvals: WorkspaceApprovals,
    global_mode: ApprovalMode,
    usable_model: bool,
) -> aiden_rune_test::Harness<FakeComposerHost> {
    let mut ws = WorkspaceEntry::new("site", "Site", 1);
    ws.folder_path = if no_workspace { None } else { Some("/tmp/site".to_owned()) };
    ws.no_workspace = no_workspace;
    let mut host = FakeComposerHost::new().with_workspaces(vec![ws], Some("site"));
    host.workspace_approvals = Some(approvals);
    host.global_approval_mode = global_mode;
    host.approvals_usable_model = usable_model;
    mount(host)
}

fn approval_options(h: &aiden_rune_test::Harness<FakeComposerHost>) -> Vec<String> {
    assert!(h.by_role("radiogroup", "Approvals").is_some(), "Approvals radiogroup must exist");
    h.all_by_role("radio")
        .into_iter()
        .map(|node| {
            let name = node.name().unwrap_or_default().to_owned();
            let on = states(h, "radio", &name).contains(&"checked".to_owned());
            if on { format!("{name} (on)") } else { name }
        })
        .collect()
}

fn description_of(h: &aiden_rune_test::Harness<FakeComposerHost>, role: &str, name: &str) -> Option<String> {
    fn walk(v: &serde_json::Value, role: &str, name: &str) -> Option<String> {
        let node_name = v.get("label").or_else(|| v.get("name")).and_then(|n| n.as_str());
        if v.get("role").and_then(|r| r.as_str()) == Some(role) && node_name == Some(name) {
            return v.get("description").and_then(|d| d.as_str()).map(str::to_owned);
        }
        v.get("children").and_then(|c| c.as_array()).and_then(|c| c.iter().find_map(|child| walk(child, role, name)))
    }
    walk(&h.a11y(), role, name)
}

/// ts: a workspace that follows Settings → Approvals shows no approvals chip
#[test]
fn a_workspace_that_follows_settings_approvals_shows_no_approvals_chip() {
    let h = mount_approvals(false, WorkspaceApprovals::default(), ApprovalMode::Ask, true);
    assert!(h.by_key(APPROVALS_TRIGGER_KEY).is_none());
    assert!(h.by_role("radiogroup", "Approvals").is_none());
}

/// ts: a customized workspace shows its mode, and Use Settings hands it back to the global mode
#[test]
fn a_customized_workspace_shows_its_mode_and_use_settings_hands_it_back_to_the_global_mode() {
    let mut ws = WorkspaceEntry::new("site", "Site", 1);
    ws.folder_path = Some("/tmp/site".to_owned());
    let mut host = FakeComposerHost::new().with_workspaces(vec![ws], Some("site"));
    host.workspace_approvals =
        Some(WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Never) });
    host.global_approval_mode = ApprovalMode::Ask;
    host.apply_approval_patches = false;
    let mut h = mount(host);

    let chip = h.by_role("button", "Approvals: Never ask. Show options.").expect("approvals chip");
    h.click_node(&chip);
    h.settle();
    assert_eq!(
        approval_options(&h),
        ["Approvals: Use Settings (Ask)", "Approvals: Auto", "Approvals: Ask", "Approvals: Never ask (on)"]
    );
    assert_eq!(
        description_of(&h, "radio-button", "Approvals: Never ask").as_deref(),
        Some("Runs commands, changes files and uses Computer Use without asking. Your block rules and hooks apply.")
    );
    let ask_btn = h.by_role("radio", "Approvals: Ask").expect("Ask option");
    h.click_node(&ask_btn);
    h.settle();
    assert_eq!(subtree_texts(&h, APPROVALS_TRIGGER_KEY), ["Never ask"]);

    // Re-open after pointer click dismissed the menu, then choose Use Settings.
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    let use_settings = h.by_role("radio", "Approvals: Use Settings (Ask)").expect("Use Settings option");
    h.click_node(&use_settings);
    h.settle();
    assert_eq!(
        h.state().approval_patches,
        [
            ComposerApprovalsPatch { approval_mode: Some(Some(ApprovalMode::Ask)), permission: None },
            ComposerApprovalsPatch { approval_mode: Some(None), permission: None },
        ]
    );
}

/// rust-only: `composer.tsx` marks the Approvals chip `data-live-guard="you"` whatever "Let Live use
/// the open chat" says, so Aiden Live can never loosen approvals.
#[test]
fn aiden_live_never_opens_or_picks_approvals() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Ask) },
        ApprovalMode::Ask,
        true,
    );
    let guard_at = |h: &aiden_rune_test::Harness<FakeComposerHost>, (x, y): (f32, f32)| {
        h.rt.element_at(x, y).and_then(|picked| aiden_feature_composer::picked_live_guard(&picked))
    };
    let input = h.by_key(COMPOSER_INPUT_KEY).expect("message box").center();
    assert_eq!(guard_at(&h, input), None, "Live may use the open chat");
    let chip = h.by_key(APPROVALS_TRIGGER_KEY).expect("approvals chip").center();
    assert_eq!(guard_at(&h, chip), Some("you"));
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    let never = h.by_role("radio", "Approvals: Never ask").expect("Never ask option").center();
    assert_eq!(guard_at(&h, never), Some("you"));
}

/// ts: choosing an approvals option from the keyboard keeps the menu open for the next choice
#[test]
fn choosing_an_approvals_option_from_the_keyboard_keeps_the_menu_open_for_the_next_choice() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Never) },
        ApprovalMode::Ask,
        true,
    );
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    h.focus(&approval_choice_key(Some(ApprovalMode::Ask), false));
    h.press("Enter");
    h.settle();
    assert!(
        states(&h, "button", "Approvals: Ask. Show options.").contains(&"expanded".to_owned()),
        "menu stays open after keyboard selection"
    );
    assert_eq!(
        h.state().approval_patches,
        [ComposerApprovalsPatch { approval_mode: Some(Some(ApprovalMode::Ask)), permission: None }]
    );
}

/// ts: a workspace stored as Full access reads as Never ask, and Auto needs a usable model
#[test]
fn a_workspace_stored_as_full_access_reads_as_never_ask_and_auto_needs_a_usable_model() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("full".to_owned()), approval_mode: None },
        ApprovalMode::Ask,
        false,
    );
    let chip = h.by_role("button", "Approvals: Never ask. Show options.").expect("Never ask chip");
    h.click_node(&chip);
    h.settle();
    assert_eq!(approval_options(&h), ["Approvals: Use Settings (Ask)", "Approvals: Ask", "Approvals: Never ask (on)"]);
}

/// ts: a Chat only workspace keeps its chip and points to Workspace settings instead of changing it here
#[test]
fn a_chat_only_workspace_keeps_its_chip_and_points_to_workspace_settings() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("none".to_owned()), approval_mode: None },
        ApprovalMode::Auto,
        true,
    );
    let chip = h.by_role("button", "Approvals: Chat only. Show options.").expect("Chat only chip");
    h.click_node(&chip);
    h.settle();
    assert!(h.by_role("radiogroup", "Approvals").is_none());
    let settings_btn = h.by_role("button", "Workspace settings…").expect("Workspace settings button");
    assert_eq!(settings_btn.key().rsplit('/').next(), Some(APPROVALS_WORKSPACE_SETTINGS_KEY));
    h.click_node(&settings_btn);
    h.settle();
    assert!(h.state().approval_patches.is_empty());
    assert_eq!(h.state().opened_workspace_settings, ["site"]);
}

/// ts: a No workspace chat always shows the chip and can switch to Chat only and back
#[test]
fn a_no_workspace_chat_always_shows_the_chip_and_can_switch_to_chat_only_and_back() {
    let mut h = mount_approvals(
        true,
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: None },
        ApprovalMode::Auto,
        true,
    );
    let chip = h.by_role("button", "Approvals: Auto. Show options.").expect("Auto chip");
    h.click_node(&chip);
    h.settle();
    assert_eq!(
        approval_options(&h),
        [
            "Approvals: Use Settings (Auto) (on)",
            "Approvals: Auto",
            "Approvals: Ask",
            "Approvals: Never ask",
            "Approvals: Chat only",
        ]
    );
    let chat_only = h.by_role("radio", "Approvals: Chat only").expect("Chat only option");
    h.click_node(&chat_only);
    h.settle();
    assert_eq!(
        h.state().approval_patches,
        [ComposerApprovalsPatch { approval_mode: None, permission: Some("none".to_owned()) }]
    );

    let mut from_chat_only = mount_approvals(
        true,
        WorkspaceApprovals { permission: Some("none".to_owned()), approval_mode: None },
        ApprovalMode::Auto,
        true,
    );
    let chip = from_chat_only.by_role("button", "Approvals: Chat only. Show options.").expect("Chat only chip");
    from_chat_only.click_node(&chip);
    from_chat_only.settle();
    let ask = from_chat_only.by_role("radio", "Approvals: Ask").expect("Ask option");
    from_chat_only.click_node(&ask);
    from_chat_only.settle();
    assert_eq!(
        from_chat_only.state().approval_patches,
        [ComposerApprovalsPatch { approval_mode: Some(Some(ApprovalMode::Ask)), permission: Some("ask".to_owned()) }]
    );
}

/// ts: arrow keys move between approval choices without changing them; Enter chooses
#[test]
fn arrow_keys_move_between_approval_choices_without_changing_them_enter_chooses() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Ask) },
        ApprovalMode::Auto,
        true,
    );
    let chip = h.by_role("button", "Approvals: Ask. Show options.").expect("Ask chip");
    h.click_node(&chip);
    h.settle();
    h.focus(&approval_choice_key(Some(ApprovalMode::Ask), false));
    h.press("ArrowDown");
    h.settle();
    assert!(focused_on(&h, &approval_choice_key(Some(ApprovalMode::Never), false)));
    h.press("Home");
    h.settle();
    assert!(focused_on(&h, &approval_choice_key(None, false)));
    assert!(h.state().approval_patches.is_empty());
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().approval_patches, [ComposerApprovalsPatch { approval_mode: Some(None), permission: None }]);
}

/// ts: approvals menu opens only on explicit click or key press, never on pointer hover
/// rust-only: a case main had until v0.75.0, "approvals menu ignores stationary post-mount pointer events and opens only on real hover movement"
/// (updated for origin/main #1128: approvals menu opens only on explicit click or key press, never on pointer hover)
#[test]
fn approvals_menu_ignores_stationary_post_mount_pointer_events_and_opens_only_on_real_hover_movement() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Ask) },
        ApprovalMode::Auto,
        true,
    );
    let expanded = |h: &aiden_rune_test::Harness<FakeComposerHost>| {
        states(h, "button", "Approvals: Ask. Show options.").contains(&"expanded".to_owned())
            && h.by_key(APPROVALS_OPTIONS_KEY).is_some()
    };
    assert!(!expanded(&h));

    // Hovering or moving the pointer across the approvals control must never pop open the menu.
    let (x, y) = h.rt.find(APPROVALS_TRIGGER_KEY).expect("trigger coords");
    h.rt.pointer_move(x, y);
    h.rt.frame(0.0);
    h.rt.pointer_move(x + 4.0, y);
    h.settle();
    assert!(!expanded(&h), "pointer hover must not open approvals menu");

    // Plain keyboard focus without activating must not auto-open the menu.
    h.focus(APPROVALS_TRIGGER_KEY);
    h.settle();
    assert!(!expanded(&h), "focus alone must not open approvals menu");

    // Clicking toggles the menu open and closed cleanly.
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    assert!(expanded(&h));
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    assert!(!expanded(&h));

    // Re-opening and pressing Escape closes the menu and returns focus to the composer input.
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    assert!(expanded(&h));
    h.press("Escape");
    h.settle();
    assert!(!expanded(&h));
}

/// rust-only: a click-opened approvals menu stays open while the pointer travels from the chip
/// into it, and a pointer pick there works.
#[test]
fn a_hover_opened_approvals_menu_stays_open_while_the_pointer_moves_into_it() {
    let mut h = mount_approvals(
        false,
        WorkspaceApprovals { permission: Some("ask".to_owned()), approval_mode: Some(ApprovalMode::Ask) },
        ApprovalMode::Auto,
        true,
    );
    let (x, y) = h.rt.find(APPROVALS_TRIGGER_KEY).expect("trigger");
    assert!(h.click(APPROVALS_TRIGGER_KEY));
    h.settle();
    assert!(h.by_key(APPROVALS_OPTIONS_KEY).is_some(), "click opens the menu");

    // Walk up from the chip to the Never ask row in small steps, as a hand does.
    let (tx, ty) = h.by_key(&approval_choice_key(Some(ApprovalMode::Never), false)).expect("Never ask row").center();
    let steps = 12;
    for i in 1..=steps {
        let f = i as f32 / steps as f32;
        h.rt.pointer_move(x + 4.0 + (tx - x - 4.0) * f, y + (ty - y) * f);
        h.rt.frame(0.0);
        assert!(h.by_key(APPROVALS_OPTIONS_KEY).is_some(), "menu stays open at step {i}");
    }
    h.rt.pointer_down(tx, ty);
    h.rt.frame(0.0);
    h.rt.pointer_up(tx, ty);
    h.settle();
    assert_eq!(
        h.state().approval_patches,
        [ComposerApprovalsPatch { approval_mode: Some(Some(ApprovalMode::Never)), permission: None }]
    );
    assert!(h.by_key(APPROVALS_OPTIONS_KEY).is_none(), "a pointer choice closes the menu");
}

/// ts: custom provider artwork keeps its original pixels instead of becoming a mask
#[test]
fn custom_provider_artwork_keeps_its_original_pixels_instead_of_becoming_a_mask() {
    let pixels = rune::Pixels::new();
    pixels.set(1, 1, vec![220, 40, 80, 255]);
    let mut h = aiden_rune_test::Harness::mount(
        pixels,
        |px, _| {
            rune::col()
                .w_full()
                .h_full()
                .items_start()
                .fill(rune::Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 })
                .child(aiden_ui::components::marks::custom_provider_artwork(px, 16.0))
        },
        (48.0, 48.0),
        false,
    );
    let node = h.by_key("provider-icon-custom").expect("custom provider artwork node");
    assert_eq!(node.info.rect[2], 16.0);
    assert_eq!(node.info.rect[3], 16.0);
    // Original pixels are rendered directly (not tinted as a monochrome text/icon mask).
    assert!(node.info.text_color.is_none());
    // The drawn pixels are the artwork's own colour: the middle of the 16 pt mark samples the
    // single red pixel scaled up, never a mask filled with the text ink.
    if let Some(snap) = h.snap() {
        let scale = snap.width as f32 / 48.0;
        let [x, y, w, hh] = node.info.rect;
        let (px, py) = (((x + w / 2.0) * scale) as usize, ((y + hh / 2.0) * scale) as usize);
        let i = (py * snap.width as usize + px) * 4;
        let rgb = &snap.rgba[i..i + 3];
        let close = |a: u8, b: u8| a.abs_diff(b) <= 6;
        assert!(close(rgb[0], 220) && close(rgb[1], 40) && close(rgb[2], 80), "the artwork keeps its pixels: {rgb:?}");
    }
}

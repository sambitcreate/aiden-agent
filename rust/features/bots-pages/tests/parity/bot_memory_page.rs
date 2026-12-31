//! port-of: renderer/main/bots/bot-memory-page.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::memory_page::{
    BotMemoryAction, BotMemoryEdit, BotMemoryEntry, BotMemoryPageState, BotMemoryProps, BotMemoryStoreView,
    BotMemoryTarget, BotMemoryView, MemoryEditDialog, MemoryPageEdits, PendingMemoryDelete, bot_memory_dialog,
    bot_memory_page, memory_edit_error_message,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use aiden_ui::toast::ToastId;
use rune::{Cx, El};

use super::{Harness, all_text, field, has_role_name, kit, mount_with};

fn make_store(entries: Vec<BotMemoryEntry>, limit_chars: usize) -> BotMemoryStoreView {
    let used_chars: usize = entries.iter().map(|e| e.text.len()).sum();
    BotMemoryStoreView { entries, used_chars, limit_chars, over_budget: used_chars > limit_chars }
}

fn make_view(user: Vec<BotMemoryEntry>, memory: Vec<BotMemoryEntry>, readable: bool) -> BotMemoryView {
    let ids: Vec<&str> = user.iter().map(|e| e.id.as_str()).collect();
    BotMemoryView {
        bot_id: "bot-1".to_owned(),
        revision: format!("rev-{}-{}-{}", user.len(), memory.len(), ids.join(".")),
        readable,
        user: make_store(user, 1_375),
        memory: make_store(memory, 2_200),
        updated_at: 1,
    }
}

fn short_entry() -> BotMemoryEntry {
    BotMemoryEntry { id: "u-short".to_owned(), text: "Prefers short answers.".to_owned() }
}
fn kids_entry() -> BotMemoryEntry {
    BotMemoryEntry { id: "u-kids".to_owned(), text: "Has two kids, Mia (8) and Leo (5).".to_owned() }
}
fn meals_entry() -> BotMemoryEntry {
    BotMemoryEntry { id: "m-meals".to_owned(), text: "Weekly meal plan is vegetarian except Fridays.".to_owned() }
}

struct State {
    page: BotMemoryPageState,
    edit: MemoryPageEdits,
    menu: PanelSelect,
    host_view: BotMemoryView,
    loading: bool,
    failed: bool,
    edits: Vec<BotMemoryEdit>,
    block_password: bool,
    /// How many deletes offered Undo.
    offers: u64,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, m) = kit();
    let look = PanelLook { m: &m, p: &p, t: &t };
    let on_action: ActionCallback<State, BotMemoryAction> =
        Rc::new(|st: &mut State, action: BotMemoryAction| match action {
            BotMemoryAction::OpenEdit { target, entry } => {
                st.page.edit_dialog =
                    Some(MemoryEditDialog { target, entry_id: entry.id, draft: entry.text, error: None });
            }
            BotMemoryAction::ChangeDraft(text) => {
                if let Some(d) = st.page.edit_dialog.as_mut() {
                    d.draft = text;
                    d.error = None;
                }
            }
            BotMemoryAction::CloseEdit => st.page.edit_dialog = None,
            BotMemoryAction::SaveEdit => {
                let Some(d) = st.page.edit_dialog.clone() else { return };
                let edit =
                    BotMemoryEdit::Replace { target: d.target, entry_id: d.entry_id.clone(), text: d.draft.clone() };
                st.edits.push(edit);
                if st.block_password && d.draft.contains("password") {
                    if let Some(dlg) = st.page.edit_dialog.as_mut() {
                        dlg.error = Some(memory_edit_error_message("blocked", "About you", None));
                    }
                    return;
                }
                let list = match d.target {
                    BotMemoryTarget::User => &st.host_view.user.entries,
                    BotMemoryTarget::Memory => &st.host_view.memory.entries,
                };
                if !list.iter().any(|e| e.id == d.entry_id) {
                    st.page.view = st.host_view.clone();
                    if let Some(dlg) = st.page.edit_dialog.as_mut() {
                        dlg.error = Some(memory_edit_error_message("entry_not_found", "About you", None));
                    }
                    return;
                }
                let next_list: Vec<BotMemoryEntry> = list
                    .iter()
                    .map(|e| {
                        if e.id == d.entry_id {
                            BotMemoryEntry { id: format!("{}+", e.id), text: d.draft.clone() }
                        } else {
                            e.clone()
                        }
                    })
                    .collect();
                st.host_view = match d.target {
                    BotMemoryTarget::User => make_view(next_list, st.host_view.memory.entries.clone(), true),
                    BotMemoryTarget::Memory => make_view(st.host_view.user.entries.clone(), next_list, true),
                };
                st.page.view = st.host_view.clone();
                st.page.edit_dialog = None;
            }
            BotMemoryAction::StageDelete { target, entry } => {
                st.offers += 1;
                let undo = Some(ToastId(st.offers));
                st.page.pending_deletes.push(PendingMemoryDelete { target, entry_id: entry.id, undo });
            }
            BotMemoryAction::OpenForgetAll => st.page.confirm_forget_all = true,
            BotMemoryAction::CancelForgetAll => st.page.confirm_forget_all = false,
            BotMemoryAction::ConfirmForgetAll => {
                st.page.confirm_forget_all = false;
                st.edits.push(BotMemoryEdit::Clear);
                st.host_view = make_view(vec![], vec![], true);
                st.page.view = st.host_view.clone();
            }
            BotMemoryAction::Reload => {}
        });
    let page = bot_memory_page(
        &BotMemoryProps {
            state: &s.page,
            loading: s.loading,
            failed: s.failed,
            select: (&s.menu, |st: &mut State| &mut st.menu),
            on_action: &on_action,
        },
        look,
    );
    let edits = (&s.edit, (|st: &mut State| &mut st.edit) as fn(&mut State) -> &mut MemoryPageEdits);
    rune::el().child(page).children(bot_memory_dialog(&s.page, edits, false, (1200.0, 800.0), &on_action, look))
}

/// Opens a memory's "…" menu and chooses from it (`bot-memory-page.tsx:201-222`).
fn choose(h: &mut Harness<State>, entry: &str, choice: &str) {
    h.click(&format!("mem-more-{entry}"));
    h.settle();
    h.click(&format!("mem-more-{entry}-list-{choice}"));
    h.settle();
}

fn make_state(v: BotMemoryView) -> State {
    State {
        page: BotMemoryPageState {
            bot_id: "bot-1".to_owned(),
            bot_name: "Planner".to_owned(),
            view: v.clone(),
            ..Default::default()
        },
        host_view: v,
        edit: MemoryPageEdits::default(),
        menu: PanelSelect::default(),
        loading: false,
        failed: false,
        edits: Vec::new(),
        block_password: false,
        offers: 0,
    }
}

/// ts: the Bot's settings show how much it remembers, and Memory opens the panel's Memory tab with both groups and their usage
#[test]
fn the_bots_settings_show_how_much_it_remembers_and_memory_opens_the_panels_memory_tab_with_both_groups_and_their_usage()
 {
    let st = make_state(make_view(vec![short_entry(), kids_entry()], vec![meals_entry()], true));
    assert_eq!(st.page.settings_summary(), "3 things");
    let h = mount_with(st, view);
    assert!(has_role_name(&h, "list", "About you"));
    assert!(has_role_name(&h, "list", "Planner’s notes"));
    // The meter says it to a screen reader; the page shows the share (`bot-memory-page.tsx:87-113`).
    assert_eq!(field(&h, "meter-user", "value").as_deref(), Some("56 of 1,375 characters"));
    assert_eq!(field(&h, "meter-notes", "value").as_deref(), Some("46 of 2,200 characters"));
    let shown = all_text(&h);
    assert!(shown.contains("4% full") && shown.contains("2% full"), "got: {shown}");
}

/// ts: an empty memory invites the person to share something and offers nothing to erase
#[test]
fn an_empty_memory_invites_the_person_to_share_something_and_offers_nothing_to_erase() {
    let h = mount_with(make_state(make_view(vec![], vec![], true)), view);
    assert!(all_text(&h).contains("Nothing yet. Tell Planner something to remember, like “I’m vegetarian.”"));
    assert!(!has_role_name(&h, "button", "Forget all"));
}

/// ts: an edit main refuses explains why in the dialog; a valid edit saves and shows the new text
#[test]
fn an_edit_main_refuses_explains_why_in_the_dialog_a_valid_edit_saves_and_shows_the_new_text() {
    let mut st = make_state(make_view(vec![short_entry(), kids_entry()], vec![meals_entry()], true));
    st.block_password = true;
    let mut h = mount_with(st, view);
    choose(&mut h, "u-short", "edit");
    assert!(all_text(&h).contains("22 / 500"));

    h.update(|s, _| s.page.edit_dialog.as_mut().unwrap().draft = "My password is hunter2".to_owned());
    h.settle();
    h.click("bot-memory-edit-save");
    h.settle();
    assert!(
        all_text(&h).contains("This can’t be saved because it looks like a password or an instruction to the Bot.")
    );
    assert!(h.state().page.edit_dialog.is_some());

    h.update(|s, _| {
        let dlg = s.page.edit_dialog.as_mut().unwrap();
        dlg.draft = "Prefers short, friendly answers.".to_owned();
        dlg.error = None;
    });
    h.settle();
    h.click("bot-memory-edit-save");
    h.settle();
    assert!(h.state().page.edit_dialog.is_none());
    let txt = all_text(&h);
    assert!(txt.contains("Prefers short, friendly answers."));
    assert!(!txt.contains("Prefers short answers."));
    assert_eq!(h.state().edits.len(), 2);
}

/// ts: an edit to a memory that changed elsewhere says so and shows the fresh list
#[test]
fn an_edit_to_a_memory_that_changed_elsewhere_says_so_and_shows_the_fresh_list() {
    let mut h = mount_with(make_state(make_view(vec![short_entry()], vec![], true)), view);
    choose(&mut h, "u-short", "edit");
    h.update(|s, _| {
        s.host_view = make_view(
            vec![BotMemoryEntry { id: "u-new".to_owned(), text: "Prefers very short answers.".to_owned() }],
            vec![],
            true,
        );
    });
    h.update(|s, _| s.page.edit_dialog.as_mut().unwrap().draft = "Likes detail.".to_owned());
    h.click("bot-memory-edit-save");
    h.settle();
    let txt = all_text(&h);
    assert!(txt.contains("changed since you opened it"));
    assert!(txt.contains("Prefers very short answers."));
}

/// ts: Delete hides a memory at once, Undo brings it back untouched, and a kept delete is sent on leaving
#[test]
fn delete_hides_a_memory_at_once_undo_brings_it_back_untouched_and_a_kept_delete_is_sent_on_leaving() {
    let mut h = mount_with(make_state(make_view(vec![short_entry(), kids_entry()], vec![meals_entry()], true)), view);
    choose(&mut h, "u-kids", "delete");
    assert!(!all_text(&h).contains("Has two kids"));

    // Undo on the toast.
    h.update(|s, _| s.page.unhide(BotMemoryTarget::User, "u-kids"));
    h.settle();
    assert!(all_text(&h).contains("Has two kids"));
    assert!(h.state().edits.is_empty());

    choose(&mut h, "u-kids", "delete");
    assert!(!all_text(&h).contains("Has two kids"));
    assert!(h.state().edits.is_empty());

    let sent = super::edit(&mut h, |s| s.page.take_due_deletes(|_| true));
    let removed = BotMemoryEdit::Remove { target: BotMemoryTarget::User, entry_id: "u-kids".to_owned() };
    assert_eq!(sent, [(ToastId(2), removed)]);
    assert!(!all_text(&h).contains("Has two kids"), "hidden until the delete is answered");
    assert!(super::edit(&mut h, |s| s.page.take_due_deletes(|_| true)).is_empty(), "sent once");
}

/// rust-only: v0.74's `bot-memory-page.tsx:371-372`: each delete is sent when its own toast ends.
#[test]
fn each_deleted_memory_waits_for_its_own_undo() {
    let mut h = mount_with(make_state(make_view(vec![short_entry(), kids_entry()], vec![meals_entry()], true)), view);
    choose(&mut h, "u-kids", "delete");
    choose(&mut h, "u-short", "delete");
    assert!(!all_text(&h).contains("Has two kids") && !all_text(&h).contains("Prefers short"));
    let sent = super::edit(&mut h, |s| s.page.take_due_deletes(|toast| toast == ToastId(1)));
    let removed = BotMemoryEdit::Remove { target: BotMemoryTarget::User, entry_id: "u-kids".to_owned() };
    assert_eq!(sent, [(ToastId(1), removed)]);
    h.update(|s, _| s.page.unhide(BotMemoryTarget::User, "u-short"));
    h.settle();
    assert!(all_text(&h).contains("Prefers short"), "the second can still be undone");
}

/// ts: Forget all asks first, then clears both groups
#[test]
fn forget_all_asks_first_then_clears_both_groups() {
    let mut h = mount_with(make_state(make_view(vec![short_entry()], vec![meals_entry()], true)), view);
    h.click("bot-memory-forget-all");
    h.settle();
    let txt = all_text(&h);
    assert!(txt.contains("Forget everything Planner remembers?"));
    assert!(txt.contains("This can’t be undone."));

    h.click("bot-memory-forget-cancel");
    h.settle();
    assert!(h.state().edits.is_empty());

    h.click("bot-memory-forget-all");
    h.settle();
    h.click("bot-memory-forget-confirm");
    h.settle();
    assert_eq!(h.state().edits, vec![BotMemoryEdit::Clear]);
    let after = all_text(&h);
    assert!(after.contains("Nothing yet. Tell Planner something to remember"));
    assert!(!after.contains("Prefers short answers."));
}

/// ts: unreadable memory shows a callout whose only action is Forget all
#[test]
fn unreadable_memory_shows_a_callout_whose_only_action_is_forget_all() {
    let st = make_state(make_view(vec![], vec![], false));
    assert_eq!(st.page.settings_summary(), "Couldn’t be read");
    let mut h = mount_with(st, view);
    let txt = all_text(&h);
    assert!(txt.contains("Memory couldn’t be read"));
    assert!(!has_role_name(&h, "list", "About you"));
    assert!(has_role_name(&h, "button", "Forget all"));

    h.click("bot-memory-forget-all");
    h.settle();
    h.click("bot-memory-forget-confirm");
    h.settle();
    assert_eq!(h.state().edits, vec![BotMemoryEdit::Clear]);
    assert!(all_text(&h).contains("Nothing yet. Tell Planner something to remember"));
}

/// ts: a pushed memory change with a new revision refreshes the page; this Bot's same revision or another Bot's does not
#[test]
fn a_pushed_memory_change_with_a_new_revision_refreshes_the_page_this_bots_same_revision_or_another_bots_does_not() {
    let v = make_view(vec![short_entry()], vec![], true);
    let st = make_state(v.clone());
    assert!(!st.page.should_reload_on_push("bot-2", "other"));
    assert!(!st.page.should_reload_on_push("bot-1", &v.revision));
    let next = make_view(vec![short_entry(), kids_entry()], vec![], true);
    assert!(st.page.should_reload_on_push("bot-1", &next.revision));
}

/// rust-only: `bot-memory-page.tsx:418-435`: a memory that is being read, or could not be, is never
/// shown as an empty one.
#[test]
fn memory_that_was_not_read_is_not_an_empty_memory() {
    let mut st = make_state(make_view(vec![], vec![], true));
    st.loading = true;
    let mut h = mount_with(st, view);
    assert!(has_role_name(&h, "status", "Loading memory"));
    assert!(!all_text(&h).contains("Nothing yet"));
    h.update(|s, _| (s.loading, s.failed) = (false, true));
    h.settle();
    assert!(all_text(&h).contains("Aiden couldn’t load Planner’s memory."));
    assert!(has_role_name(&h, "button", "Try again"));
    assert!(!all_text(&h).contains("Nothing yet"));
}

/// rust-only: `bot-memory-page.tsx:262`: Save waits for a change; the count is of what is typed.
#[test]
fn an_unchanged_memory_cannot_be_saved() {
    let mut h = mount_with(make_state(make_view(vec![short_entry()], vec![], true)), view);
    choose(&mut h, "u-short", "edit");
    assert!(super::states(&h, "button", "Save").iter().any(|state| state == "disabled"));
    h.update(|s, _| s.page.edit_dialog.as_mut().unwrap().draft = "Prefers short answers!".to_owned());
    h.settle();
    assert!(!super::states(&h, "button", "Save").iter().any(|state| state == "disabled"));
    assert!(memory_edit_error_message("over_budget", "About you", None).contains("“About you” too long"));
}

/// `maxLength={BOT_MEMORY_LIMITS.entryChars}` (renderer/main/bots/bot-memory-page.tsx:280).
#[test]
fn a_memory_takes_no_more_than_500_characters() {
    let mut h = mount_with(make_state(make_view(vec![short_entry()], vec![], true)), view);
    choose(&mut h, "u-short", "edit");
    h.focus("bot-memory-edit-input");
    h.type_text(&"a".repeat(600));
    h.settle();
    let draft = &h.state().page.edit_dialog.as_ref().expect("the editor").draft;
    assert_eq!(draft.chars().count(), 500);
    assert!(all_text(&h).contains("500 / 500"));
}

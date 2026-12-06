//! port-of: renderer/components/workspace-picker.test.tsx

use std::path::PathBuf;

use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{COMPOSER_INPUT_KEY, PICKER_TRIGGER_KEY, WorkspaceEntry, new_chat_headline};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El};

use super::{focused_on, mount, subtree_texts};

const SEARCH: &str = "workspace-search";

fn many() -> Vec<WorkspaceEntry> {
    ["web", "api", "docs", "infra", "mobile", "design", "notes"]
        .iter()
        .enumerate()
        .map(|(i, name)| WorkspaceEntry::new(name, name, 1_000 - i as i64))
        .collect()
}

fn worktree() -> WorkspaceEntry {
    let mut w = WorkspaceEntry::new("api-wt", "api-fix", 900);
    w.managed_worktree = true;
    w
}

fn hidden() -> WorkspaceEntry {
    let mut w = WorkspaceEntry::new("hidden", "No workspace", 2_000);
    w.folder_path = Some("/Users/me/Library/Application Support/Aiden Agent/chat-folders/kind-fern-hike".to_owned());
    w.no_workspace = true;
    w
}

fn picker(workspaces: Vec<WorkspaceEntry>, active: &str) -> Harness<FakeComposerHost> {
    mount(FakeComposerHost::new().with_workspaces(workspaces, Some(active)))
}

/// Mounted first, then asked to open, as the headline name and the palette do.
fn open_menu(workspaces: Vec<WorkspaceEntry>, active: &str) -> Harness<FakeComposerHost> {
    let mut h = picker(workspaces, active);
    h.update(aiden_feature_composer::open_picker);
    h.settle();
    h
}

fn option_names(h: &Harness<FakeComposerHost>) -> Vec<String> {
    h.all_by_role("option").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn click_option(h: &mut Harness<FakeComposerHost>, prefix: &str) {
    let node = h
        .all_by_role("option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with(prefix)))
        .unwrap_or_else(|| panic!("no option starting {prefix}"));
    let key = node.key().to_owned();
    h.update(|_, tx| tx.scroll_into_view(key));
    h.settle();
    let node = h.by_key(node.key()).expect("still there");
    h.click_node(&node);
    h.settle();
}

fn type_search(h: &mut Harness<FakeComposerHost>, text: &str) {
    h.focus(SEARCH);
    h.press("mod+a");
    h.press("Backspace");
    if !text.is_empty() {
        h.type_text(text);
    }
    h.settle();
}

/// ts: the trigger opens a menu with the five most recent workspaces and the actions, without worktrees
#[test]
fn the_trigger_opens_a_menu_with_the_five_most_recent_workspaces_and_the_actions() {
    let mut workspaces = many();
    workspaces.push(worktree());
    let mut h = picker(workspaces, "api");
    assert!(h.by_role("button", "api. Choose a workspace.").is_some());
    assert!(h.click(PICKER_TRIGGER_KEY));
    h.settle();
    let names = option_names(&h);
    let first: Vec<&str> = names[..5].iter().map(|n| n.split(' ').next().unwrap_or("")).collect();
    assert_eq!(first, ["web", "api", "docs", "infra", "mobile"]);
    assert!(names[0].ends_with("days ago") || names[0].ends_with("day ago"), "{}", names[0]);
    assert!(!names.iter().any(|n| n.starts_with("api-fix")), "managed worktrees are left out");
    assert_eq!(names[5], "All workspaces (7)");
    assert!(names[6].starts_with("Open folder…"));
    // Adapted: Clone repository… is v0.2 (D10, hidden), so Scratch chat follows Open folder….
    assert!(names[7].starts_with("Scratch chat"));
    assert!(names[8].starts_with("No workspace"));
    assert!(!names.iter().any(|n| n.contains("Don't work in a workspace") || n.contains("Don’t work in a workspace")));
    assert_eq!(h.elements().iter().filter(|e| !e.inert && e.label.as_deref() == Some("Current workspace")).count(), 1);
    assert!(focused_on(&h, SEARCH), "the search field is focused on open");

    click_option(&mut h, "All workspaces (7)");
    let workspaces_shown = option_names(&h)
        .into_iter()
        .filter(|n| !["Open folder", "Clone", "Scratch", "No workspace"].iter().any(|p| n.starts_with(p)))
        .count();
    assert_eq!(workspaces_shown, 7);
}

/// ts: typing searches all workspaces, past the recent five
#[test]
fn typing_searches_all_workspaces_past_the_recent_five() {
    let mut h = open_menu(many(), "api");
    type_search(&mut h, "notes");
    let names = option_names(&h);
    assert!(names[0].starts_with("notes"), "{names:?}");
    assert!(names.iter().any(|n| n.starts_with("Scratch chat")), "actions stay available");
}

/// ts: Scratch chat keeps today's scratch-folder behaviour
#[test]
fn scratch_chat_keeps_todays_scratch_folder_behaviour() {
    let mut h = open_menu(many(), "api");
    click_option(&mut h, "Scratch chat");
    assert_eq!(h.state().scratch_created, 1);
    assert!(h.by_role("dialog", "Choose a workspace").is_none(), "the menu closes");
}

/// ts: No workspace is one choice: hidden chat folders are never listed, and choosing it moves the draft
#[test]
fn no_workspace_is_one_choice_and_choosing_it_moves_the_draft() {
    let mut workspaces = many();
    workspaces.push(hidden());
    let mut h = open_menu(workspaces, "api");
    let names = option_names(&h);
    assert_eq!(names.iter().filter(|n| n.starts_with("No workspace")).count(), 1);
    assert!(!names.iter().any(|n| n.contains("kind-fern-hike")));
    type_search(&mut h, "fern");
    assert!(!option_names(&h).iter().any(|n| n.contains("kind-fern-hike")), "search skips them too");
    type_search(&mut h, "");
    click_option(&mut h, "No workspace");
    assert_eq!(h.state().no_workspace_chosen, 1);
    assert!(h.by_role("dialog", "Choose a workspace").is_none(), "the menu closes");
}

/// ts: a draft that already has no workspace shows that row as current, and choosing it changes nothing
#[test]
fn a_draft_with_no_workspace_shows_that_row_as_current_and_choosing_it_changes_nothing() {
    let mut workspaces = many();
    workspaces.push(hidden());
    let mut h = open_menu(workspaces, "hidden");
    let row = h
        .all_by_role("option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("No workspace")))
        .expect("the No workspace row");
    let all = h.elements();
    let current = all.iter().position(|e| e.label.as_deref() == Some("Current workspace")).expect("a current mark");
    let mut parent = all[current].parent;
    let mut under_row = false;
    while let Some(p) = parent {
        if all[p].key.as_deref() == Some(row.key()) {
            under_row = true;
        }
        parent = all[p].parent;
    }
    assert!(under_row, "the No workspace row carries the current mark");
    click_option(&mut h, "No workspace");
    assert_eq!(h.state().no_workspace_chosen, 0);
    assert!(h.state().selected.is_empty());
    assert!(h.by_role("dialog", "Choose a workspace").is_none());
}

/// ts: Esc closes the list and returns focus to the composer
#[test]
fn esc_closes_the_list_and_returns_focus_to_the_composer() {
    let mut h = open_menu(many(), "api");
    assert!(focused_on(&h, SEARCH));
    h.press("Escape");
    h.settle();
    assert!(h.by_role("combobox", "Search workspaces").is_none());
    assert!(focused_on(&h, COMPOSER_INPUT_KEY), "focus is on {:?}", h.focused());
}

fn headline_only(host: &FakeComposerHost, cx: &mut Cx<FakeComposerHost>) -> El {
    let p =
        aiden_ui::Pal::fallback(if cx.system_dark() { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light });
    let t = aiden_ui::Type::at(14.0, 12.0);
    let workspace = host.snap.workspaces.first();
    new_chat_headline::<FakeComposerHost>(workspace, None, &p, &t)
}

/// ts: the headline names the workspace as a menu button, and a scratch chat asks what's on your mind
#[test]
fn the_headline_names_the_workspace_as_a_menu_button_and_a_scratch_chat_asks_whats_on_your_mind() {
    let project = WorkspaceEntry::new("api", "api", 1);
    let mut h = mount(FakeComposerHost::new().with_workspaces(vec![project.clone()], Some("api")));
    let name = h.by_role("button", "api").expect("the name is a button");
    // React's headline is an inline run: the sentence is plain StaticText, not a labelled group.
    let headline = h.by_key("new-chat-headline").expect("headline");
    assert_eq!(headline.info.label, None);
    let texts = subtree_texts(&h, "new-chat-headline");
    assert!(texts.iter().any(|t| t == "What should we build in "), "{texts:?}");
    assert!(texts.iter().any(|t| t == "?"), "{texts:?}");
    h.click_node(&name);
    h.settle();
    assert!(h.state().state.picker.open, "the name opens the picker");

    // Without a way to change the workspace the name is plain text.
    let mut plain = Harness::mount(
        FakeComposerHost::new().with_workspaces(vec![project], Some("api")),
        headline_only,
        (600.0, 200.0),
        false,
    );
    plain.settle();
    assert!(plain.by_role("button", "api").is_none());

    // Only a workspace made by Scratch chat is a scratch chat, whatever its folder.
    let mut lookalike = WorkspaceEntry::new("l", "calm-moon-run", 1);
    lookalike.folder_path = Some("/Users/me/aiden/calm-moon-run".to_owned());
    let h = mount(FakeComposerHost::new().with_workspaces(vec![lookalike], Some("l")));
    assert!(h.by_role("button", "calm-moon-run").is_some());
    let mut scratch = WorkspaceEntry::new("s", "Landing page", 1);
    scratch.folder_path = Some("/srv/home/me/aiden/x".to_owned());
    scratch.scratch = true;
    let h = mount(FakeComposerHost::new().with_workspaces(vec![scratch], Some("s")));
    assert!(h.by_label("What’s on your mind?").is_some());
    assert!(h.by_role("button", "Landing page").is_none());

    // A No workspace chat has no project to name either.
    let h = mount(FakeComposerHost::new().with_workspaces(vec![hidden()], Some("hidden")));
    assert!(h.by_label("What’s on your mind?").is_some());
}

/// ts: a blocked picker stays closed, even when asked to open, and describes why on its trigger
#[test]
fn a_blocked_picker_stays_closed_and_describes_why_on_its_trigger() {
    let reason = "Wait for the current Git operation to finish before switching workspaces.";
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.snap.workspace_blocked_reason = Some(reason.to_owned());
    let mut h = mount(host);
    assert!(h.click(PICKER_TRIGGER_KEY));
    h.settle();
    h.update(aiden_feature_composer::open_picker);
    h.settle();
    assert!(h.by_role("combobox", "Search workspaces").is_none());
    let trigger = h.by_role("button", &format!("api. Workspace unavailable: {reason}")).expect("the trigger");
    assert_eq!(trigger.info.description.as_deref(), Some(reason));
    let status = h.by_key("workspace-picker-blocked").expect("the described-by element");
    assert_eq!(status.info.role, "status");
    assert_eq!(status.info.text.as_deref(), Some(reason));
}

/// ts: a busy draft's menu won't open on request, and its rows can't move the draft
#[test]
fn a_busy_drafts_menu_wont_open_and_its_rows_cant_move_the_draft() {
    let busy = "Wait for the message to finish sending before changing workspaces.";
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.snap.workspace_busy_reason = Some(busy.to_owned());
    let mut h = mount(host);
    h.update(aiden_feature_composer::open_picker);
    h.settle();
    assert!(h.by_role("dialog", "Choose a workspace").is_none(), "requests are refused");

    // Already open when the send starts: the rows stop working.
    let mut h = open_menu(many(), "api");
    h.update(|s, _| s.snap.workspace_busy_reason = Some(busy.to_owned()));
    h.settle();
    click_option(&mut h, "docs");
    click_option(&mut h, "Scratch chat");
    assert_eq!((h.state().selected.clone(), h.state().scratch_created), (Vec::<String>::new(), 0));
}

/// The scripted file dialog answers Open folder…: the folder is registered and the draft moves
/// there (D26; no TS twin, the React test stubs `onOpenFolder`).
#[test]
fn open_folder_registers_the_chosen_folder_and_moves_the_draft() {
    let mut h = open_menu(many(), "api");
    assert!(subtree_texts(&h, "workspace-options").iter().any(|t| t == "Open folder…"));
    click_option(&mut h, "Open folder…");
    assert!(h.rt.file_dialog().is_some(), "Open folder… asks the host's file dialog");
    h.rt.resolve_file_dialog(Some(PathBuf::from("/Users/me/projects/fresh"))).expect("a dialog was open");
    h.settle();
    assert_eq!(h.state().opened_folders, [PathBuf::from("/Users/me/projects/fresh")]);
    assert_eq!(h.state().snap.active_workspace_id.as_deref(), Some("opened-1"));

    // Choosing an existing workspace moves the draft without registering anything.
    h.update(aiden_feature_composer::open_picker);
    h.settle();
    click_option(&mut h, "docs");
    assert_eq!(h.state().selected, ["docs"]);
}

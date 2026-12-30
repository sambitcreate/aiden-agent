//! port-of: renderer/components/workspace-picker.test.tsx

use std::path::PathBuf;

use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    CLONE_DEST_KEY, CLONE_URL_KEY, COMPOSER_INPUT_KEY, PICKER_TRIGGER_KEY, PickerMode, WorkspaceCloneOutcome,
    WorkspaceClonePreview, WorkspaceCloneProgress, WorkspaceEntry, WorkspacePathInspection, deliver_clone_outcome,
    deliver_clone_progress, deliver_path_inspection, finish_clone_selection, new_chat_headline, open_picker_in_mode,
    sync_picker_queries,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El};

use super::{focused_on, mount, states, subtree_texts};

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

/// The accessibility node keyed `key`, as assistive tech reads it.
fn a11y_node(h: &Harness<FakeComposerHost>, key: &str) -> Option<serde_json::Value> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(|k| k.as_str()) == Some(key) {
            return Some(v.clone());
        }
        v.get("children").and_then(|c| c.as_array()).and_then(|c| c.iter().find_map(|child| walk(child, key)))
    }
    walk(&h.a11y(), key)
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
    assert!(names[7].starts_with("Clone repository…"));
    assert!(names[8].starts_with("Scratch chat"));
    assert!(names[9].starts_with("No workspace"));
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
    new_chat_headline::<FakeComposerHost>(workspace, &[], None, t.strong, &p, &t)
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

fn type_and_sync(h: &mut Harness<FakeComposerHost>, key: &str, value: &str) {
    h.focus(key);
    h.press("mod+a");
    h.press("Backspace");
    if !value.is_empty() {
        h.type_text(value);
    }
    h.update(|s, _| sync_picker_queries(s));
    h.settle();
}

fn start_clone_view(mut host: FakeComposerHost) -> Harness<FakeComposerHost> {
    host.preview_clone_handler = Some(Box::new(|url| {
        Some(WorkspaceClonePreview::Ok {
            url: format!("https://github.com/{url}.git"),
            repo_name: "site".to_owned(),
            destination: "/Users/me/projects/site".to_owned(),
        })
    }));
    let mut h = mount(host);
    h.update(|s, tx| open_picker_in_mode(s, PickerMode::Clone, tx));
    h.settle();
    assert!(focused_on(&h, CLONE_URL_KEY), "the URL field is focused");
    type_and_sync(&mut h, CLONE_URL_KEY, "acme/site");
    assert_eq!(h.state().state.picker.clone_destination.text, "/Users/me/projects/site");
    h
}

/// Plan D10: a host that can't clone hides "Clone repository…" and never opens the clone view.
#[test]
fn a_host_without_clone_hides_clone_repository() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.clone_unsupported = true;
    let mut h = mount(host);
    h.update(|s, tx| open_picker_in_mode(s, PickerMode::Clone, tx));
    h.settle();
    assert!(h.by_role("combobox", "Search workspaces").is_some(), "a clone request opens the list");
    let names = option_names(&h);
    assert!(names.iter().any(|n| n.starts_with("Open folder…")));
    assert!(!names.iter().any(|n| n.starts_with("Clone repository")), "{names:?}");
    assert!(names.last().is_some_and(|n| n.starts_with("No workspace")));
}

/// ts: a typed path offers Open for a folder and moves the draft to the registered workspace
#[test]
fn a_typed_path_offers_open_for_a_folder_and_moves_the_draft_to_the_registered_workspace() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.inspect_path_handler = Some(Box::new(|_, _| {
        Some(WorkspacePathInspection::Folder { path: "/Users/me/repo".to_owned(), is_git_repo: true })
    }));
    host.open_path_handler = Some(Box::new(|_, _, _| Ok(WorkspaceEntry::new("repo", "repo", 5))));
    let mut h = mount(host);
    h.update(aiden_feature_composer::open_picker);
    h.settle();

    type_and_sync(&mut h, SEARCH, "~/repo");
    let option = h
        .all_by_role("option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Open /Users/me/repo")))
        .expect("Open /Users/me/repo option");
    let opt_name = option.name().unwrap_or("").to_owned();
    assert!(opt_name.contains("Git repository"));
    assert!(states(&h, "option", &opt_name).iter().any(|s| s == "selected"), "the path row becomes the default choice");
    assert_eq!(h.state().inspected_paths, vec![("~/repo".to_owned(), Some("api".to_owned()))]);

    h.click_node(&option);
    h.settle();
    assert_eq!(h.state().opened_paths, vec![("~/repo".to_owned(), false, Some("api".to_owned()))]);
    assert_eq!(h.state().selected, vec!["repo".to_owned()]);
}

/// ts: a missing folder offers Create folder and open, which asks main to create it
#[test]
fn a_missing_folder_offers_create_folder_and_open_which_asks_main_to_create_it() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.inspect_path_handler =
        Some(Box::new(|_, _| Some(WorkspacePathInspection::Creatable { path: "/Users/me/new".to_owned() })));
    host.open_path_handler = Some(Box::new(|_, _, _| Ok(WorkspaceEntry::new("new", "new", 5))));
    let mut h = mount(host);
    h.update(aiden_feature_composer::open_picker);
    h.settle();

    type_and_sync(&mut h, SEARCH, "~/new");
    click_option(&mut h, "Create folder and open /Users/me/new");
    assert_eq!(h.state().opened_paths, vec![("~/new".to_owned(), true, Some("api".to_owned()))]);
    assert_eq!(h.state().selected, vec!["new".to_owned()]);
}

/// ts: a path that is already a workspace selects it without registering anything
#[test]
fn a_path_that_is_already_a_workspace_selects_it_without_registering_anything() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.inspect_path_handler = Some(Box::new(|_, _| {
        Some(WorkspacePathInspection::ExistingWorkspace {
            workspace_id: "docs".to_owned(),
            path: "/Users/me/projects/docs".to_owned(),
        })
    }));
    let mut h = mount(host);
    h.update(aiden_feature_composer::open_picker);
    h.settle();

    type_and_sync(&mut h, SEARCH, "~/projects/docs");
    let option = h
        .all_by_role("option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("docs")))
        .expect("existing workspace option");
    assert!(option.name().unwrap_or("").contains("Already a workspace"));
    h.click_node(&option);
    h.settle();
    assert_eq!(h.state().selected, vec!["docs".to_owned()]);
    assert!(h.state().opened_paths.is_empty());
}

/// ts: an invalid path shows main's reason as a message, not a choice
#[test]
fn an_invalid_path_shows_mains_reason_as_a_message_not_a_choice() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.inspect_path_handler = Some(Box::new(|_, _| {
        Some(WorkspacePathInspection::Invalid {
            code: "parent-missing".to_owned(),
            reason: "The parent folder doesn't exist.".to_owned(),
        })
    }));
    let mut h = mount(host);
    h.update(aiden_feature_composer::open_picker);
    h.settle();

    type_and_sync(&mut h, SEARCH, "~/nowhere/deep");
    let texts = subtree_texts(&h, "workspace-options");
    assert!(texts.iter().any(|t| t == "The parent folder doesn't exist."), "{texts:?}");
    assert!(!option_names(&h).iter().any(|name| name.contains("nowhere") || name.contains("parent folder")));
}

/// ts: a slow answer for an older path never replaces the newer one
#[test]
fn a_slow_answer_for_an_older_path_never_replaces_the_newer_one() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.inspect_path_handler = Some(Box::new(|query, _| {
        if query == "~/a" {
            None // deferred
        } else {
            Some(WorkspacePathInspection::Folder { path: "/Users/me/ab".to_owned(), is_git_repo: false })
        }
    }));
    let mut h = mount(host);
    h.update(aiden_feature_composer::open_picker);
    h.settle();

    type_and_sync(&mut h, SEARCH, "~/a");
    let older_seq = h.state().state.picker.inspect_seq;
    type_and_sync(&mut h, SEARCH, "~/ab");
    assert!(option_names(&h).iter().any(|n| n.starts_with("Open /Users/me/ab")));

    // Late answer for "~/a" arrives out of order and must be ignored.
    h.update(|s, _| {
        deliver_path_inspection(s, older_seq, WorkspacePathInspection::Creatable { path: "/Users/me/a".to_owned() });
    });
    h.settle();
    assert!(option_names(&h).iter().any(|n| n.starts_with("Open /Users/me/ab")));
    assert!(!option_names(&h).iter().any(|n| n.contains("Create folder")));
}

/// ts: Clone shows progress for its own clone only, then a failure inline with the URL kept
#[test]
fn clone_shows_progress_for_its_own_clone_only_then_a_failure_inline_with_the_url_kept() {
    let host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    let mut h = start_clone_view(host);
    assert!(
        subtree_texts(&h, "workspace-clone-view")
            .iter()
            .any(|t| t == "Uses your git credentials. Runs only when you press Clone.")
    );

    let clone_btn = h.by_role("button", "Clone").expect("Clone button");
    h.click_node(&clone_btn);
    h.settle();
    assert_eq!(h.state().clone_requests.len(), 1);
    let req = h.state().clone_requests[0].clone();
    assert_eq!(req.url, "acme/site");
    assert_eq!(req.destination, None, "an untouched destination is main's default");

    h.update(|s, _| {
        deliver_clone_progress(
            s,
            WorkspaceCloneProgress {
                clone_id: "someone-elses".to_owned(),
                phase: "Resolving deltas".to_owned(),
                percent: Some(90),
            },
        );
        deliver_clone_progress(
            s,
            WorkspaceCloneProgress {
                clone_id: req.clone_id.clone(),
                phase: "Receiving objects".to_owned(),
                percent: Some(40),
            },
        );
    });
    h.settle();
    let texts = subtree_texts(&h, "workspace-clone-view");
    assert!(texts.iter().any(|t| t == "Receiving objects · 40%"), "{texts:?}");
    assert_eq!(h.by_key("workspace-clone-status").and_then(|n| n.info.text).as_deref(), Some("Receiving objects"));
    assert!(!texts.iter().any(|t| t.contains("Resolving deltas")));
    let bar = a11y_node(&h, "workspace-clone-progress").expect("Clone progress");
    assert_eq!(bar.get("name").and_then(|n| n.as_str()), Some("Clone progress"));
    assert_eq!(bar["range"][0].as_f64(), Some(40.0), "aria-valuenow: {bar}");

    h.update(|s, tx| {
        deliver_clone_outcome(
            s,
            &req.clone_id,
            WorkspaceCloneOutcome::Err {
                code: "not-found".to_owned(),
                reason: "That repository wasn't found, or you don't have access to it.".to_owned(),
                destination: None,
            },
            tx,
        );
    });
    h.settle();
    assert!(
        h.by_role("alert", "That repository wasn't found, or you don't have access to it.").is_some(),
        "alert shows inline failure reason"
    );
    assert_eq!(h.state().state.picker.clone_url.text, "acme/site");
    assert!(h.by_role("progressbar", "Clone progress").is_none());
    assert!(h.state().selected.is_empty());
}

/// ts: an edited destination is sent, and a finished clone moves the draft there
#[test]
fn an_edited_destination_is_sent_and_a_finished_clone_moves_the_draft_there() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.start_clone_handler = Some(Box::new(|_| {
        Some(WorkspaceCloneOutcome::Ok {
            workspace: WorkspaceEntry::new("site", "site", 5),
            destination: "/Users/me/code/site".to_owned(),
        })
    }));
    let mut h = start_clone_view(host);
    type_and_sync(&mut h, CLONE_DEST_KEY, "~/code/site");
    let clone_btn = h.by_role("button", "Clone").expect("Clone button");
    h.click_node(&clone_btn);
    h.settle();

    assert_eq!(h.state().clone_requests[0].destination.as_deref(), Some("~/code/site"));
    assert_eq!(h.state().selected, vec!["site".to_owned()]);
    assert!(h.by_role("dialog", "Clone repository").is_none(), "the menu closes on success");
}

/// ts: Esc during a clone cancels it, then steps back to the list
#[test]
fn esc_during_a_clone_cancels_it_then_steps_back_to_the_list() {
    let host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    let mut h = start_clone_view(host);
    let clone_btn = h.by_role("button", "Clone").expect("Clone button");
    h.click_node(&clone_btn);
    h.settle();
    let clone_id = h.state().clone_requests[0].clone_id.clone();

    h.press("Escape");
    h.settle();
    assert_eq!(h.state().cancelled_clones, vec![clone_id]);
    assert!(h.by_role("button", "Clone").is_some(), "still in the clone view, ready to retry");

    h.press("Escape");
    h.settle();
    assert!(h.by_role("combobox", "Search workspaces").is_some(), "back to the list");
}

/// ts: the invalid-URL reason describes the URL field
#[test]
fn the_invalid_url_reason_describes_the_url_field() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.preview_clone_handler = Some(Box::new(|_| {
        Some(WorkspaceClonePreview::Invalid {
            code: "invalid-url".to_owned(),
            reason: "Enter a repository URL.".to_owned(),
        })
    }));
    let mut h = mount(host);
    h.update(|s, tx| open_picker_in_mode(s, PickerMode::Clone, tx));
    h.settle();

    type_and_sync(&mut h, CLONE_URL_KEY, "not a url");
    let url = h.by_key(CLONE_URL_KEY).expect("URL field");
    assert_eq!(url.info.description.as_deref(), Some("Enter a repository URL."));
    let field = a11y_node(&h, CLONE_URL_KEY).expect("URL field");
    let invalid = field["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "invalid"));
    assert!(invalid, "aria-invalid: {field}");
    assert_eq!(
        h.by_key("workspace-clone-url-error").and_then(|n| n.info.text).as_deref(),
        Some("Enter a repository URL.")
    );
}

/// ts: a finished clone stays busy until the draft has moved, so it can't start twice
#[test]
fn a_finished_clone_stays_busy_until_the_draft_has_moved_so_it_cant_start_twice() {
    let mut host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    host.defer_clone_select = true;
    host.start_clone_handler = Some(Box::new(|_| {
        Some(WorkspaceCloneOutcome::Ok {
            workspace: WorkspaceEntry::new("site", "site", 5),
            destination: "/x/site".to_owned(),
        })
    }));
    let mut h = start_clone_view(host);
    let clone_btn = h.by_role("button", "Clone").expect("Clone button");
    h.click_node(&clone_btn);
    h.settle();

    assert!(h.by_role("button", "Clone").is_none());
    assert!(states(&h, "button", "Cancel").iter().any(|s| s == "disabled"), "Cancel disabled while selecting");
    assert!(
        states(&h, "textbox", "Git URL or owner/repo").iter().any(|s| s == "disabled"),
        "URL input disabled while selecting"
    );

    h.update(|s, tx| {
        if let Some(id) = s.pending_clone_select.take() {
            s.selected.push(id);
        }
        finish_clone_selection(s, tx);
    });
    h.settle();
    assert_eq!(h.state().selected, vec!["site".to_owned()]);
    assert_eq!(h.state().clone_requests.len(), 1);
}

/// ts: a clone that finishes after Cancel is added to the list but does not move the draft
#[test]
fn a_clone_that_finishes_after_cancel_is_added_to_the_list_but_does_not_move_the_draft() {
    let host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    let mut h = start_clone_view(host);
    let clone_btn = h.by_role("button", "Clone").expect("Clone button");
    h.click_node(&clone_btn);
    h.settle();
    let clone_id = h.state().clone_requests[0].clone_id.clone();

    let cancel = h.by_role("button", "Cancel").expect("Cancel button");
    h.click_node(&cancel);
    h.settle();
    assert_eq!(h.state().cancelled_clones, vec![clone_id.clone()]);

    h.update(|s, tx| {
        deliver_clone_outcome(
            s,
            &clone_id,
            WorkspaceCloneOutcome::Ok {
                workspace: WorkspaceEntry::new("late", "late", 5),
                destination: "/x/late".to_owned(),
            },
            tx,
        );
    });
    h.settle();
    assert!(h.state().snap.workspaces.iter().any(|w| w.id == "late"), "the registered clone is listed");
    assert!(h.state().selected.is_empty());
}

/// ts: closing the menu mid-clone cancels the clone
#[test]
fn closing_the_menu_mid_clone_cancels_the_clone() {
    let host = FakeComposerHost::new().with_workspaces(many(), Some("api"));
    let mut h = start_clone_view(host);
    let clone_btn = h.by_role("button", "Clone").expect("Clone button");
    h.click_node(&clone_btn);
    h.settle();
    let clone_id = h.state().clone_requests[0].clone_id.clone();

    assert!(h.click(PICKER_TRIGGER_KEY));
    h.settle();
    assert!(h.by_role("dialog", "Clone repository").is_none());
    assert_eq!(h.state().cancelled_clones, vec![clone_id]);
}

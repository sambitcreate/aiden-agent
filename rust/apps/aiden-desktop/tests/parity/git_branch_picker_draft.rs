//! port-of: renderer/components/git-branch-picker-draft.test.tsx
//!
//! The real branch menu over the real draft store and the real Environment branch picker, with Git
//! reads from a real repository. Boolean oracles: a failing assert on a live tree prints the tree.

use std::path::Path;
use std::process::Command;

use aiden_desktop::environment_ui::{BRANCH_SEARCH_KEY, NEW_BRANCH_NAME_KEY};
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_desktop::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY;
use aiden_desktop::worktree_send::{
    BRANCH_NAME_INPUT_KEY, BRANCH_NAME_ROW_KEY, FROM_ORIGIN_SWITCH_KEY, WORK_IN_MENU_KEY,
};
use aiden_e2e::{AppHarness, Node, Options};
use aiden_json::json;
use aiden_shell::top_bar::TITLE_KEY;
use aiden_shell_core::drafts::git_memory::ChatDraftGitMode;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").arg("-C").arg(dir).args(args).status().expect("git command should run");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git command should run");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_git_repo(dir: &Path) {
    assert!(Command::new("git").args(["init", "-b", "main"]).arg(dir).status().expect("git init").success());
    git(
        dir,
        &["-c", "user.email=e2e@example.com", "-c", "user.name=Aiden E2E", "commit", "--allow-empty", "-m", "init"],
    );
}

/// A repository workspace (`main`, one commit, `develop`, optionally a remote) through onboarding.
fn launch_repo(extra: impl FnOnce(&Path)) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    init_git_repo(&ws);
    git(&ws, &["branch", "develop"]);
    extra(&ws);
    app.resize((1600.0, 800.0));
    app.finish_lm_studio_onboarding();
    // The repository was made after launch, so the shared GitService's display cache still holds
    // "not a repository" until its one-second freshness lapses (it runs on the real clock).
    aiden_git::runner::pause(std::time::Duration::from_millis(1_100));
    // The display query's freshness is five seconds (`GIT_STALE_MS`).
    app.advance_clock(5_100);
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = None;
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    app
}

/// The started chat's branch picker: Environment → Quick View → Environment card → Branch.
fn open_started_branch_menu(app: &mut AppHarness) {
    // The Quick View → Environment → Branch route is covered by `environment_focus`; the menu
    // itself is the real popover, so open it directly.
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.environment_ui.branch_picker_open = true;
        s.sync();
    });
    app.pump();
    assert!(app.h.by_key("branch-picker-popover").is_some(), "the branch picker popover");
}

fn start_persisted_chat(app: &mut AppHarness) {
    app.fill(COMPOSER_INPUT_KEY, "Branch picker check");
    app.click_button("Send message");
    app.wait_until("chat title menu", |a| a.h.by_key(TITLE_KEY).is_some() && a.state().top.persisted);
    app.pump();
}

fn bar_button(app: &AppHarness, name: &str) -> Option<Node> {
    let bar = app.role("group", "Composer workspace bar")?;
    app.within(&bar.info.path, "button").into_iter().find(|n| n.name() == Some(name))
}

fn radio_in(app: &AppHarness, group: &str, prefix: &str) -> Option<Node> {
    let g = app.role("radiogroup", group)?;
    app.within(&g.info.path, "radio").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with(prefix)))
}

fn texts_under(app: &AppHarness, key: &str) -> String {
    let Some(node) = app.h.by_key(key) else { return String::new() };
    let prefix = format!("{}/", node.info.path);
    app.h
        .elements()
        .into_iter()
        .filter(|n| n.path == node.info.path || n.path.starts_with(&prefix))
        .filter_map(|n| n.text.or(n.label))
        .collect::<Vec<_>>()
        .join(" ")
}

fn click_node(app: &mut AppHarness, what: &str, find: impl Fn(&AppHarness) -> Option<Node>) {
    app.wait_until(what, |a| find(a).is_some_and(|n| a.hittable(&n)));
    let node = find(app).expect(what);
    app.h.click_node(&node);
    app.pump();
}

fn open_work_in_menu(app: &mut AppHarness) {
    app.h.update(|s, _| {
        aiden_desktop::workspace_folder::refresh_composer_branch(s);
        s.workspace_folder.branch_menu_open = true;
        s.sync();
    });
    app.pump();
    assert!(app.h.by_key(WORK_IN_MENU_KEY).is_some(), "the Work in menu");
}

fn checked(app: &AppHarness, node: &Node) -> bool {
    app.has_state(node.info.role, node.name().unwrap_or_default(), "checked")
}

fn draft(app: &AppHarness) -> aiden_shell_core::drafts::ChatDraft {
    let id = app.state().draft_id.clone();
    app.state().shell_cores.drafts.get(&id).expect("the draft").clone()
}

/// Adds an Aiden-managed worktree workspace record (`managedWorktree`, no folder on disk).
fn seed_managed_worktree(app: &mut AppHarness, id: &str, branch: &str, updated_at: f64) {
    let record = json!({
        "id": id,
        "name": branch,
        "folderPath": format!("/worktrees/{id}"),
        "permission": "full",
        "createdAt": 1,
        "updatedAt": updated_at,
        "managedWorktree": {
            "repositoryPath": app.workspace_dir().to_string_lossy(),
            "worktreePath": format!("/worktrees/{id}"),
            "branch": branch,
            "createdFromHead": "abc",
        },
    });
    app.h.update(move |s, _| {
        s.services.stores.save_workspace(&record, None).expect("save workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
}

/// ts: a started chat keeps today's menu: branches and the create-now worktree, no Work in
#[test]
fn a_started_chat_keeps_todays_menu_branches_and_the_create_now_worktree_no_work_in() {
    let mut app = launch_repo(|_| {});
    start_persisted_chat(&mut app);
    open_started_branch_menu(&mut app);

    assert!(app.role("radiogroup", "Work in").is_none(), "a started chat has no Work in");
    assert!(app.role("option", "New isolated worktree…").is_some(), "the create-now worktree is offered");
    assert!(app.role("option", "develop").is_some(), "the branch list is shown");
}

/// ts: the new-branch form ignores the Enter that confirms an IME composition
#[test]
fn the_new_branch_form_ignores_the_enter_that_confirms_an_ime_composition() {
    let mut app = launch_repo(|_| {});
    start_persisted_chat(&mut app);
    open_started_branch_menu(&mut app);
    app.fill(BRANCH_SEARCH_KEY, "feature/ログイン");
    app.pump();
    app.press("Enter");
    app.wait_until("the new branch form", |a| a.h.by_key(NEW_BRANCH_NAME_KEY).is_some());
    app.h.focus(NEW_BRANCH_NAME_KEY);

    // The IME's candidate confirmation arrives as Enter while still composing.
    app.h.rt.ime(rune::Ime::Preedit("ロ".to_owned(), Some((0, 3)), Vec::new()));
    app.h.rt.frame(0.0);
    app.press("Enter");
    app.pump();
    assert_eq!(
        git_out(app.workspace_dir(), &["branch", "--show-current"]).trim(),
        "main",
        "a composing Enter created the branch"
    );

    app.h.rt.ime(rune::Ime::Preedit(String::new(), None, Vec::new()));
    app.h.rt.ime(rune::Ime::Disabled);
    app.h.rt.frame(0.0);
    app.press("Enter");
    app.wait_until("the created branch", |a| {
        Command::new("git")
            .arg("-C")
            .arg(a.workspace_dir())
            .args(["branch", "--show-current"])
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "feature/ログイン")
    });
}

/// ts: a draft chooses where to run; existing worktrees are listed only when the repo has some
#[test]
fn a_draft_chooses_where_to_run_and_existing_worktrees_are_listed_only_when_the_repo_has_some() {
    let mut app = launch_repo(|_| {});
    open_work_in_menu(&mut app);
    assert!(app.role("radiogroup", "Work in").is_some());
    let checkout = radio_in(&app, "Work in", "This checkout").expect("This checkout radio");
    assert!(checked(&app, &checkout), "This checkout is selected");
    let new_worktree = radio_in(&app, "Work in", "New worktree").expect("New worktree radio");
    assert!(!checked(&app, &new_worktree));
    let worktree_rows =
        app.all("radio").into_iter().filter(|n| n.name().is_some_and(|n| n.contains("worktree"))).count();
    assert_eq!(worktree_rows, 1, "only the New worktree radio, no existing worktree rows");
    assert!(!app.has_text_containing("New isolated worktree"), "a draft creates its worktree on send");

    seed_managed_worktree(&mut app, "wt-old", "aiden/old-idea", 10.0);
    app.advance_clock(1_000);
    seed_managed_worktree(&mut app, "wt-new", "aiden/new-idea", 20.0);
    open_work_in_menu(&mut app);
    let rows: Vec<String> = app
        .all("radio")
        .into_iter()
        .filter_map(|n| n.name().map(str::to_owned))
        .filter(|name| name.starts_with("aiden/"))
        .collect();
    assert!(
        rows.len() == 2 && rows[0].starts_with("aiden/new-idea") && rows[1].starts_with("aiden/old-idea"),
        "most recent first: {rows:?}"
    );

    click_node(&mut app, "the older worktree", |a| radio_in(a, "Work in", "aiden/old-idea"));
    assert_eq!(draft(&app).chat.workspace_id, "wt-old", "the draft moved to that worktree");
    app.h.update(|s, _| {
        s.workspace_folder.cached_branch = Some(("wt-old".to_owned(), Some("aiden/old-idea".to_owned())));
        s.sync();
    });
    let chip = bar_button(&app, "aiden/old-idea, worktree").expect("the worktree chip");
    app.h.click_node(&chip);
    app.pump();
    let older = radio_in(&app, "Work in", "aiden/old-idea").expect("the older worktree radio");
    assert!(checked(&app, &older));
    assert!(app.has_text_containing("Runs in the worktree for aiden/old-idea"));
}

/// ts: uncommitted changes keep this checkout on its branch, and the escape hatch picks New worktree
#[test]
fn uncommitted_changes_keep_this_checkout_on_its_branch_and_the_escape_hatch_picks_new_worktree() {
    let mut app = launch_repo(|ws| {
        std::fs::write(ws.join("a.txt"), "a\n").unwrap();
        std::fs::write(ws.join("b.txt"), "b\n").unwrap();
    });
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    open_work_in_menu(&mut app);
    let develop = app.role("option", "develop").expect("the develop branch row");
    assert!(
        app.has_state(develop.info.role, develop.name().unwrap_or_default(), "disabled"),
        "other branches are disabled: {:?}",
        develop.name()
    );
    app.h.click_node(&develop);
    app.pump();
    assert_eq!(git_out(app.workspace_dir(), &["branch", "--show-current"]).trim(), "main", "no checkout ran");

    click_node(&mut app, "the escape hatch", |a| a.button("Use a new worktree instead"));
    assert_eq!(draft(&app).git_mode, ChatDraftGitMode::Worktree);
    let new_worktree = radio_in(&app, "Work in", "New worktree").expect("the New worktree radio");
    assert!(checked(&app, &new_worktree));
    assert!(app.role("radiogroup", "Start from").is_some());
    assert!(bar_button(&app, "Branch: new worktree from main").is_some());
    assert!(bar_button(&app, "main, 2 uncommitted changes").is_none(), "the change count is dropped");
}

/// ts: New worktree offers Start from, the origin toggle only with a remote, and an editable name
#[test]
fn new_worktree_offers_start_from_the_origin_toggle_only_with_a_remote_and_an_editable_name() {
    let mut app = launch_repo(|ws| {
        git(ws, &["remote", "add", "origin", "https://example.invalid/repo.git"]);
    });
    open_work_in_menu(&mut app);
    click_node(&mut app, "the New worktree radio", |a| radio_in(a, "Work in", "New worktree"));
    // The base resolves to the default branch while the menu is open.
    assert!(bar_button(&app, "Branch: new worktree from main").is_some());
    let worktree = draft(&app).worktree.expect("seeded defaults");
    assert_eq!(worktree.base_ref, "main");
    assert!(worktree.from_origin);

    click_node(&mut app, "the develop base", |a| radio_in(a, "Start from", "develop"));
    assert_eq!(draft(&app).worktree.expect("a base").base_ref, "develop");
    assert!(draft(&app).worktree.expect("a base").from_origin);
    let origin = app.h.by_key(FROM_ORIGIN_SWITCH_KEY).expect("the origin switch");
    app.h.click_node(&origin);
    app.pump();
    assert!(!draft(&app).worktree.expect("a base").from_origin);

    assert!(texts_under(&app, BRANCH_NAME_ROW_KEY).contains("Auto (from first message)"));
    click_node(&mut app, "the Branch name row", |a| a.h.by_key(BRANCH_NAME_ROW_KEY));
    app.wait_until("the branch name field", |a| a.h.by_key(BRANCH_NAME_INPUT_KEY).is_some());
    app.h.focus(BRANCH_NAME_INPUT_KEY);
    app.type_text("bad..name");
    app.press("Enter");
    app.pump();
    assert!(app.has_text_containing("Enter a valid Git branch name."));
    assert_eq!(draft(&app).worktree.expect("a base").branch_name, None);

    // The Enter that confirms an IME candidate must not save the half-typed name.
    app.h.update(|s, _| {
        s.worktree_sends.branch_name_edit = Some(rune::TextEdit::new("feature/login"));
    });
    app.pump();
    app.h.rt.ime(rune::Ime::Preedit("ロ".to_owned(), Some((0, 3)), Vec::new()));
    app.h.rt.frame(0.0);
    app.press("Enter");
    app.pump();
    assert_eq!(draft(&app).worktree.expect("a base").branch_name, None, "a composing Enter saved the name");
    assert!(app.h.by_key(BRANCH_NAME_INPUT_KEY).is_some(), "the field stays open");

    app.h.rt.ime(rune::Ime::Preedit(String::new(), None, Vec::new()));
    app.h.rt.ime(rune::Ime::Disabled);
    app.h.rt.frame(0.0);
    app.h.focus(BRANCH_NAME_INPUT_KEY);
    app.press("Enter");
    app.pump();
    assert_eq!(draft(&app).worktree.expect("a base").branch_name.as_deref(), Some("feature/login"));
    assert!(app.h.by_key(BRANCH_NAME_INPUT_KEY).is_none(), "the saved name closes the editor");
}

/// ts: This checkout from an existing worktree moves the draft back to the repository
#[test]
fn this_checkout_from_an_existing_worktree_moves_the_draft_back_to_the_repository() {
    let mut app = launch_repo(|_| {});
    seed_managed_worktree(&mut app, "wt-1", "aiden/fix", 5.0);
    app.h.update(|s, _| {
        aiden_feature_composer::ComposerHost::select_workspace(s, "wt-1");
        // The fixture's worktree folder is not on disk; its branch is the worktree's own.
        s.workspace_folder.cached_branch = Some(("wt-1".to_owned(), Some("aiden/fix".to_owned())));
        s.sync();
    });
    app.pump();
    let chip = bar_button(&app, "aiden/fix, worktree").expect("the worktree chip");
    app.h.click_node(&chip);
    app.pump();
    click_node(&mut app, "the This checkout radio", |a| radio_in(a, "Work in", "This checkout"));
    let repository = app.state().workspaces.iter().find(|w| !w.managed_worktree).map(|w| w.id.clone());
    assert_eq!(Some(draft(&app).chat.workspace_id.clone()), repository);
    assert_eq!(draft(&app).git_mode, ChatDraftGitMode::Checkout);
}

/// ts: Escape restores focus to the branch trigger, or to the programmatic origin for /worktree
#[test]
fn escape_restores_focus_to_the_branch_trigger_or_to_the_programmatic_origin_for_worktree() {
    let mut app = launch_repo(|_| {});
    app.h.focus(COMPOSER_BRANCH_BUTTON_KEY);
    app.h.click(COMPOSER_BRANCH_BUTTON_KEY);
    app.wait_until("the branch menu", |a| a.h.by_key(WORK_IN_MENU_KEY).is_some());
    app.h.focus(COMPOSER_BRANCH_BUTTON_KEY);
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key(WORK_IN_MENU_KEY).is_none(), "Escape closes the menu");
    assert_eq!(
        app.h.focused().as_deref(),
        Some(COMPOSER_BRANCH_BUTTON_KEY),
        "focus returns to the trigger (focused: {:?})",
        app.h.focused()
    );

    // `/worktree` opens the same menu programmatically through the composer's slash command
    // palette; Escape closes it and returns focus to the composer.
    app.fill(COMPOSER_INPUT_KEY, "/worktree");
    app.wait_until("the /worktree command palette option", |a| a.h.by_key("slash-option-worktree").is_some());
    // First Enter picks `/worktree` from the palette (completing `/worktree ` for optional branch
    // argument); second Enter submits it to open the branch menu programmatically.
    app.press("Enter");
    app.pump();
    app.press("Enter");
    app.pump();
    app.wait_until("the branch menu from /worktree", |a| a.h.by_key(WORK_IN_MENU_KEY).is_some());
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key(WORK_IN_MENU_KEY).is_none(), "Escape closes the menu");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY), "focus returns to the composer");
}

/// ts: focus moved to the composer after Escape is not stolen back when close auto-focus or its frame runs
#[test]
fn focus_moved_to_the_composer_after_escape_is_not_stolen_back() {
    let mut app = launch_repo(|_| {});
    open_work_in_menu(&mut app);
    click_node(&mut app, "the New worktree radio", |a| radio_in(a, "Work in", "New worktree"));
    click_node(&mut app, "the Branch name row", |a| a.h.by_key(BRANCH_NAME_ROW_KEY));
    app.wait_until("the branch name field", |a| a.h.by_key(BRANCH_NAME_INPUT_KEY).is_some());
    app.h.focus(BRANCH_NAME_INPUT_KEY);
    app.type_text("aiden/taken");
    app.press("Enter");
    app.pump();

    app.press("Escape");
    app.pump();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.pump();
    app.h.settle();
    app.pump();
    assert!(app.h.by_key(WORK_IN_MENU_KEY).is_none(), "Escape closes the menu");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY), "focus stays in the composer");

    // The second half: a queued restoring frame cannot take focus back either.
    let chip = bar_button(&app, "Branch: new worktree from main").expect("the New worktree chip");
    app.h.click_node(&chip);
    app.pump();
    assert!(app.h.by_key(WORK_IN_MENU_KEY).is_some());
    app.press("Escape");
    app.pump();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
}

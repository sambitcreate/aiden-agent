//! Environment and composer Git surfaces, and the follow-through slash commands, through the app
//! path (`renderer/components/composer.tsx` `composerContextChips` + `GitBranchPicker`,
//! `renderer/components/git-branch-picker.tsx`, `renderer/components/environment-overview.tsx`
//! `FolderRow`, `renderer/shared/slash-commands.ts` `goal`/`until`/`follow`).

use std::path::Path;
use std::process::Command;

use aiden_desktop::core::external_editors::{EditorLaunch, ResolvedExternalEditor};
use aiden_desktop::environment_ui::{
    NEW_BRANCH_NAME_KEY, NEW_WORKTREE_NAME_KEY, QV_CARD_ENV_KEY, QV_ROW_BRANCH_KEY, QV_ROW_FILES_KEY,
};
use aiden_desktop::quick_view::QV_ROW_OPEN_EDITOR_KEY;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_desktop::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY;
use aiden_e2e::{AppHarness, Options};

const MENU_KEY: &str = "branch-picker-popover";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", message]);
}

/// Lets toasts time out and entrance motion settle, so snapshots show a settled frame.
fn settle(app: &mut AppHarness) {
    app.advance_clock(4_500);
    for _ in 0..120 {
        app.pump();
    }
    app.h.settle();
}

fn snap_if_requested(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    let dark = crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1");
    for _ in 0..40 {
        app.pump();
    }
    app.h.settle();
    if let Some(shot) = app.h.snap() {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("create snap dir");
        shot.write_png(&dir.join(format!("{name}-{}.png", if dark { "dark" } else { "light" }))).expect("write snap");
    }
}

fn launch(workspace: &str) -> AppHarness {
    let dark = crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1");
    AppHarness::launch(Options { dark, ..Options::default().with_workspace(workspace) })
}

fn rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h.by_key(key).unwrap_or_else(|| panic!("expected element {key}")).info.rect
}

/// The texts drawn inside the element keyed `key`.
fn texts_under(app: &AppHarness, key: &str) -> Vec<String> {
    let node = app.h.by_key(key).unwrap_or_else(|| panic!("expected element {key}"));
    let prefix = format!("{}/", node.info.path);
    app.h.elements().into_iter().filter(|e| e.path.starts_with(&prefix)).filter_map(|e| e.text.clone()).collect()
}

/// Git changed outside the app (the fixture ran `git`): re-read it as window activation does
/// (`renderer/lib/git-query-sync.ts`).
fn reread_git(app: &mut AppHarness) {
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
}

/// A started chat in a repository on `main` with two untracked files.
fn started_chat_in_a_dirty_repo() -> AppHarness {
    let mut app = launch("Started Branch Repo");
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    commit(&ws, "Init");
    git(&ws, &["branch", "feature/other"]);
    std::fs::write(ws.join("a.txt"), "hello\n").expect("write a.txt");
    std::fs::write(ws.join("b.txt"), "world\n").expect("write b.txt");
    app.finish_lm_studio_onboarding();
    app.resize((1280.0, 800.0));
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    reread_git(&mut app);
    settle(&mut app);
    app
}

fn open_chip_menu(app: &mut AppHarness) {
    assert!(app.h.click(COMPOSER_BRANCH_BUTTON_KEY), "click the composer branch chip");
    app.wait_until("the branch menu opens from the chip", |a| a.h.by_key(MENU_KEY).is_some());
}

fn open_worktree_form_from_slash(app: &mut AppHarness) {
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/worktree");
    app.pump();
    // The first Enter completes the argument command's token (`/worktree `), the second runs it.
    app.press("Enter");
    app.pump();
    assert_eq!(app.state().composer.edit.text, "/worktree ");
    app.press("Enter");
    app.pump();
    app.wait_until("the worktree form opens from /worktree", |a| a.h.by_key(NEW_WORKTREE_NAME_KEY).is_some());
}

/// `CustomDropdownMenuContent align="start" sideOffset={6}`, flipped above the composer bar.
fn assert_above_and_left_aligned(app: &AppHarness, what: &str) {
    let chip = rect(app, COMPOSER_BRANCH_BUTTON_KEY);
    let menu = rect(app, MENU_KEY);
    assert!((menu[0] - chip[0]).abs() <= 1.0, "{what} {menu:?} left-aligns with the branch chip {chip:?}");
    assert!(
        (menu[1] + menu[3] - (chip[1] - 6.0)).abs() <= 1.5,
        "{what} {menu:?} ends 6pt above the branch chip {chip:?}"
    );
}

// ── Composer branch chip on a started chat ──────────────────────────────────────────────────

#[test]
fn started_chat_branch_chip_names_the_branch_and_badges_its_uncommitted_changes() {
    let app = started_chat_in_a_dirty_repo();
    let chip = app.h.by_key(COMPOSER_BRANCH_BUTTON_KEY).expect("the composer branch chip on a started chat");
    // `branchChipState`: `${branch}, ${changesPhrase(changes)}` names the chip.
    assert_eq!(chip.name(), Some("main, 2 uncommitted changes"));
    assert_eq!(texts_under(&app, COMPOSER_BRANCH_BUTTON_KEY), ["main", "2"], "the label, then the warning badge");
}

#[test]
fn started_chat_in_a_folder_without_git_has_no_branch_chip() {
    let mut app = launch("Plain Folder");
    app.finish_lm_studio_onboarding();
    app.send("Start the conversation");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    reread_git(&mut app);
    // `composerContextChips`: `branch = gitRepo && hasFolder && !accessOff`.
    assert!(app.h.by_key(COMPOSER_BRANCH_BUTTON_KEY).is_none());
}

#[test]
fn started_chat_branch_chip_opens_the_branch_menu_above_it() {
    let mut app = started_chat_in_a_dirty_repo();
    open_chip_menu(&mut app);
    assert_above_and_left_aligned(&app, "the branch menu");
    assert_eq!(
        app.h.by_key(COMPOSER_BRANCH_BUTTON_KEY).map(|n| app.has_state(
            "button",
            n.name().unwrap_or_default(),
            "expanded"
        )),
        Some(true),
        "the chip reports its menu open"
    );
    snap_if_requested(&mut app, "started-branch-menu");
}

#[test]
fn escape_in_the_chip_branch_menu_returns_focus_to_the_chip() {
    let mut app = started_chat_in_a_dirty_repo();
    open_chip_menu(&mut app);
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key(MENU_KEY).is_none(), "Escape closes the menu");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_BRANCH_BUTTON_KEY));
}

#[test]
fn worktree_slash_on_a_started_chat_opens_its_form_above_the_branch_chip() {
    let mut app = started_chat_in_a_dirty_repo();
    open_worktree_form_from_slash(&mut app);
    assert_above_and_left_aligned(&app, "the /worktree form");
    // chat-pane's started-chat description, not the Environment overview's.
    assert!(app.has_text("Creates a separate workspace and opens a new chat. This conversation stays here."));
    snap_if_requested(&mut app, "started-worktree-form");
}

#[test]
fn escape_from_the_slash_worktree_form_returns_focus_to_the_composer() {
    let mut app = started_chat_in_a_dirty_repo();
    open_worktree_form_from_slash(&mut app);
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key(MENU_KEY).is_none(), "Escape closes the programmatic form");
    assert_eq!(app.h.focused().as_deref(), Some(COMPOSER_INPUT_KEY));
}

// ── Environment card ────────────────────────────────────────────────────────────────────────

/// A repository with 1 uncommitted change, 2 commits ahead of and 1 behind `origin/main` (a
/// local bare remote; nothing leaves the machine).
fn ahead_and_behind_repo(ws: &Path, scratch: &Path) {
    let bare = scratch.join("origin.git");
    std::fs::create_dir_all(&bare).expect("mkdir bare");
    git(&bare, &["init", "--bare", "-b", "main"]);
    git(ws, &["init", "-b", "main"]);
    git(ws, &["remote", "add", "origin", bare.to_str().expect("utf8 path")]);
    commit(ws, "Base");
    git(ws, &["push", "-u", "origin", "main"]);
    let peer = scratch.join("peer");
    git(scratch, &["clone", bare.to_str().expect("utf8 path"), peer.to_str().expect("utf8 path")]);
    commit(&peer, "Remote");
    git(&peer, &["push", "origin", "main"]);
    commit(ws, "Local 1");
    commit(ws, "Local 2");
    git(ws, &["fetch", "origin"]);
    std::fs::write(ws.join("dirty.txt"), "uncommitted\n").expect("write dirty");
}

fn open_environment_card(app: &mut AppHarness) {
    app.resize((1600.0, 800.0));
    reread_git(app);
    assert!(app.h.click(aiden_shell::top_bar::QUICK_VIEW_TOGGLE_KEY), "open Quick View");
    app.pump();
    assert!(app.h.click(QV_CARD_ENV_KEY), "expand the Environment card");
    app.wait_until("the Environment folder row", |a| a.h.by_key(QV_ROW_FILES_KEY).is_some());
    settle(app);
}

fn open_environment_branch_menu(app: &mut AppHarness) {
    open_environment_card(app);
    app.wait_until("the Environment branch row", |a| a.h.by_key(QV_ROW_BRANCH_KEY).is_some());
    assert!(app.h.click(QV_ROW_BRANCH_KEY), "open the branch menu");
    app.wait_until("the branch menu opens", |a| a.h.by_key(MENU_KEY).is_some());
}

fn vscode() -> ResolvedExternalEditor {
    ResolvedExternalEditor {
        id: "vscode".to_owned(),
        label: "Visual Studio Code".to_owned(),
        launch: EditorLaunch::FileManager,
        app_path: std::path::PathBuf::new(),
    }
}

#[test]
fn environment_branch_row_summarises_changes_ahead_behind_and_upstream() {
    let mut app = launch("Env Card Repo");
    let scratch = tempfile::tempdir().expect("tempdir");
    ahead_and_behind_repo(app.workspace_dir(), scratch.path());
    app.finish_lm_studio_onboarding();
    open_environment_card(&mut app);
    app.wait_until("the Environment branch row", |a| a.h.by_key(QV_ROW_BRANCH_KEY).is_some());
    // `statusSummary`: `1 change · ↑2 · ↓1 · origin/main (last fetched)`.
    let summary = "1 change \u{b7} \u{2191}2 \u{b7} \u{2193}1 \u{b7} origin/main (last fetched)";
    let row = app.h.by_key(QV_ROW_BRANCH_KEY).expect("the branch row");
    assert_eq!(row.name(), Some(format!("Branch main, {summary}").as_str()));
    assert!(texts_under(&app, QV_ROW_BRANCH_KEY).iter().any(|t| t == summary), "the row shows the summary");
    snap_if_requested(&mut app, "environment-card");
}

#[test]
fn environment_folder_row_opens_the_workspace_in_the_preferred_editor() {
    let mut app = launch("Editor Repo");
    let ws = app.workspace_dir().to_path_buf();
    app.finish_lm_studio_onboarding();
    app.set_external_editors(vec![vscode()]);
    open_environment_card(&mut app);
    let button = app.h.by_key(QV_ROW_OPEN_EDITOR_KEY).expect("the Open in editor button");
    assert_eq!(button.name(), Some("Open in Visual Studio Code"));
    let (browse, open) = (rect(&app, QV_ROW_FILES_KEY), rect(&app, QV_ROW_OPEN_EDITOR_KEY));
    assert!(browse[0] + browse[2] <= open[0] + 0.5, "the button {open:?} follows the folder row {browse:?}");
    snap_if_requested(&mut app, "environment-open-in-editor");
    assert!(app.h.click(QV_ROW_OPEN_EDITOR_KEY), "click Open in editor");
    app.pump();
    assert_eq!(app.opened_editors(), [("vscode".to_owned(), ws)]);
}

#[test]
fn environment_folder_row_has_no_open_in_editor_without_an_editor() {
    let mut app = launch("No Editor Repo");
    app.finish_lm_studio_onboarding();
    app.set_external_editors(Vec::new());
    open_environment_card(&mut app);
    assert!(app.h.by_key(QV_ROW_FILES_KEY).is_some(), "the folder row is drawn");
    assert!(app.h.by_key(QV_ROW_OPEN_EDITOR_KEY).is_none(), "`preferredEditor ? <Button> : null`");
}

// ── Branch menu list ────────────────────────────────────────────────────────────────────────

#[test]
fn branch_menu_lists_local_branches_under_their_caption_with_the_current_one_checked() {
    let mut app = launch("Branch List Repo");
    let scratch = tempfile::tempdir().expect("tempdir");
    ahead_and_behind_repo(app.workspace_dir(), scratch.path());
    app.finish_lm_studio_onboarding();
    open_environment_branch_menu(&mut app);
    assert!(app.has_text("Local branches"), "the list's caption");
    let main = app.role("option", "main").expect("the main row");
    // The current row carries `currentSummary` and the accent check.
    assert_eq!(
        texts_under(&app, &main.info.key.clone().expect("keyed row")),
        ["main", "1 change \u{b7} \u{2191}2 \u{b7} \u{2193}1 \u{b7} origin/main (last fetched)"]
    );
    snap_if_requested(&mut app, "branch-list");
}

#[test]
fn branch_menu_disables_a_branch_checked_out_in_another_worktree() {
    let mut app = launch("Worktree Badge Repo");
    let ws = app.workspace_dir().to_path_buf();
    let scratch = tempfile::tempdir().expect("tempdir");
    git(&ws, &["init", "-b", "main"]);
    commit(&ws, "Init");
    let other = scratch.path().join("wt-feature");
    git(&ws, &["worktree", "add", "-b", "feature/wt", other.to_str().expect("utf8 path")]);
    app.finish_lm_studio_onboarding();
    open_environment_branch_menu(&mut app);
    let key = app.role("option", "feature/wt").expect("the feature/wt row").info.key.clone().expect("keyed row");
    // The other checkouts are a query of their own (`worktrees`, git-branch-picker.tsx).
    app.wait_until("the other checkout", |a| texts_under(a, &key) == ["feature/wt", "Checked out in wt-feature"]);
    assert!(app.is_disabled("option", "feature/wt"), "a branch checked out elsewhere can't be switched to");
    assert!(!app.is_disabled("option", "main"));
}

#[test]
fn branch_menu_reads_default_branch_under_the_remote_default() {
    let mut app = launch("Default Branch Repo");
    let ws = app.workspace_dir().to_path_buf();
    let scratch = tempfile::tempdir().expect("tempdir");
    ahead_and_behind_repo(&ws, scratch.path());
    git(&ws, &["remote", "set-head", "origin", "main"]);
    git(&ws, &["checkout", "-b", "develop"]);
    app.finish_lm_studio_onboarding();
    open_environment_branch_menu(&mut app);
    let key = app.role("option", "main").expect("the main row").info.key.clone().expect("keyed row");
    assert_eq!(texts_under(&app, &key), ["main", "Default branch"]);
}

#[test]
fn branch_menu_always_offers_create_and_checkout_new_branch() {
    let mut app = launch("Create Branch Repo");
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    commit(&ws, "Init");
    app.finish_lm_studio_onboarding();
    open_environment_branch_menu(&mut app);
    // `forceMount`: offered with an empty search too, and it opens the name form empty.
    assert!(!app.is_disabled("option", "Create and checkout new branch\u{2026}"));
    app.click_role("option", "Create and checkout new branch\u{2026}");
    app.wait_until("the new branch form", |a| a.h.by_key(NEW_BRANCH_NAME_KEY).is_some());
    assert_eq!(app.state().environment_ui.new_branch_name.text, "");
}

// ── /goal, /until and /follow ───────────────────────────────────────────────────────────────

fn slash_option_name(app: &AppHarness, command: &str) -> String {
    app.h
        .by_key(&format!("slash-option-{command}"))
        .unwrap_or_else(|| panic!("/{command} in the slash palette"))
        .name()
        .unwrap_or_default()
        .to_owned()
}

fn slash_option_disabled(app: &AppHarness, command: &str) -> bool {
    app.is_disabled("option", &slash_option_name(app, command))
}

fn open_slash_palette(app: &mut AppHarness) {
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/");
    app.pump();
}

fn started_slash_chat() -> AppHarness {
    let mut app = launch("Slash Goals Repo");
    app.finish_lm_studio_onboarding();
    app.resize((1280.0, 800.0));
    app.send("Start chat");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    settle(&mut app);
    app
}

#[test]
fn slash_palette_on_a_draft_offers_goal_but_not_until_or_follow() {
    let mut app = launch("Slash Draft Repo");
    app.finish_lm_studio_onboarding();
    open_slash_palette(&mut app);
    // `goal-chat`: a new chat works too, the objective is its first message.
    assert!(!slash_option_disabled(&app, "goal"));
    // `workspace-chat`: `Send a message first, then add this.`
    for command in ["until", "follow"] {
        assert!(slash_option_disabled(&app, command), "/{command} is unavailable on a draft");
        assert!(slash_option_name(&app, command).contains("Send a message first, then add this."));
    }
}

#[test]
fn slash_palette_on_a_started_chat_offers_goal_until_and_follow() {
    let mut app = started_slash_chat();
    open_slash_palette(&mut app);
    for command in ["goal", "until", "follow"] {
        assert!(!slash_option_disabled(&app, command), "/{command} is available");
    }
    snap_if_requested(&mut app, "slash-palette");
}

#[test]
fn slash_until_and_follow_need_folder_access_but_goal_does_not() {
    let mut app = started_slash_chat();
    let ws_id = app.state().top_bar_workspace_entry().expect("workspace").id.clone();
    app.h.update(|s, _| s.set_workspace_permission(&ws_id, "none"));
    app.pump();
    open_slash_palette(&mut app);
    assert!(!slash_option_disabled(&app, "goal"), "`goalBlockedReason` only refuses chats off this computer");
    for command in ["until", "follow"] {
        assert!(slash_option_disabled(&app, command), "/{command} needs folder access");
        assert!(slash_option_name(&app, command).contains("Turn on folder access for this chat first."));
    }
}

#[test]
fn slash_goal_with_an_objective_sends_it_as_the_message_and_sets_the_goal() {
    let mut app = started_slash_chat();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/goal Ship the patch");
    app.press("Enter");
    app.wait_until("the goal bar", |a| a.role("group", "Goal: Ship the patch").is_some());
    let chat_id = app.state().open_chat_id().expect("chat").to_owned();
    assert_eq!(app.state().goal_for(&chat_id).map(|g| g.objective), Some("Ship the patch".to_owned()));
    let user_texts: Vec<String> = app
        .state()
        .transcript
        .messages
        .iter()
        .filter(|m| m.role == aiden_protocol::ChatRole::User)
        .map(|m| m.content.to_string())
        .collect();
    // `sendComposerPayload({ sendText: command.objective, goal })`: the objective is the message.
    assert_eq!(user_texts, ["Start chat", "Ship the patch"]);
}

#[test]
fn slash_goal_clear_runs_while_an_answer_is_generating() {
    let mut app = started_slash_chat();
    app.provider.hold_completions();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/goal Ship the patch");
    app.press("Enter");
    app.wait_until("the goal bar", |a| a.role("group", "Goal: Ship the patch").is_some());
    assert!(app.state().open_chat_busy(), "the objective's answer is still generating");
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/goal clear");
    app.press("Enter");
    app.wait_until("/goal clear clears the goal", |a| a.role("group", "Goal: Ship the patch").is_none());
    let chat_id = app.state().open_chat_id().expect("chat").to_owned();
    assert!(app.state().goal_for(&chat_id).is_none());
    assert!(app.state().composer_snap.queued.is_empty(), "`/goal clear` is not queued as a message");
    app.provider.release_completions();
}

#[test]
fn slash_until_sets_a_check_goal_through_the_goal_engine() {
    let mut app = started_slash_chat();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/until echo ok");
    app.press("Enter");
    let chat_id = app.state().open_chat_id().expect("chat").to_owned();
    app.wait_until("the check goal", |a| a.state().goal_for(&chat_id).is_some());
    let goal = app.state().goal_for(&chat_id).expect("goal");
    assert_eq!(goal.check.map(|c| c.command), Some("echo ok".to_owned()));
    assert_eq!(goal.source, aiden_chat_orchestration::goal::GoalSource::Until);
    assert_eq!(app.state().composer.edit.text, "", "the command leaves the composer once the goal is set");
}

#[test]
fn slash_follow_without_a_pull_request_says_so() {
    let mut app = started_slash_chat();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.type_text("/follow");
    app.press("Enter");
    // `resolvePullRequestTarget`: the chat has no current pull request (no Git remote here).
    let message = "This chat has no pull request yet. Give its link.";
    app.wait_until("the follow refusal", |a| a.state().live_toasts().iter().any(|t| t == message));
    let chat_id = app.state().open_chat_id().expect("chat").to_owned();
    assert!(app.state().follow_through_for(&chat_id).pull_requests.is_empty(), "nothing is followed");
}

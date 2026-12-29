//! Environment menu "New isolated worktree…" dialog and unborn-repo gating e2e
//! (`renderer/components/git-branch-picker.tsx`, `renderer/components/environment-overview.tsx`).

use std::path::Path;
use std::process::Command;

use aiden_desktop::environment_ui::{
    BRANCH_SEARCH_KEY, NEW_BRANCH_NAME_KEY, NEW_WORKTREE_NAME_KEY, QV_CARD_ENV_KEY, QV_ROW_BRANCH_KEY,
    WORKTREE_CANCEL_KEY, WORKTREE_CREATE_KEY,
};
use aiden_e2e::{AppHarness, Options};
use aiden_shell::host::TopBarToolTab;
use aiden_shell::top_bar::{
    CHIP_KEY, ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY, TOOL_BUTTONS_KEY, TOP_BAR_KEY, tool_button_key,
};

fn git(dir: &Path, args: &[&str]) {
    let out =
        Command::new("git").arg("-C").arg(dir).args(args).output().unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn click_when_actionable(app: &mut AppHarness, key: &str) {
    app.wait_until(&format!("{key} actionable"), |a| {
        let Some(node) = a.h.by_key(key) else { return false };
        let r = node.info.rect;
        r[2] > 0.0 && r[3] > 0.0
    });
    assert!(app.h.click(key), "click {key}");
}

fn expand_env_card(app: &mut AppHarness) {
    click_when_actionable(app, QV_CARD_ENV_KEY);
    app.pump();
}

pub(crate) fn open_environment_branch_picker(app: &mut AppHarness) {
    app.resize((1600.0, 800.0));
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    click_when_actionable(app, ENVIRONMENT_TOGGLE_KEY);
    app.pump();
    click_when_actionable(app, QUICK_VIEW_TOGGLE_KEY);
    app.pump();
    expand_env_card(app);
    click_when_actionable(app, QV_ROW_BRANCH_KEY);
    app.pump();
    app.wait_until("branch picker popover opens", |a| a.h.by_key("branch-picker-popover").is_some());
}

/// Lets Sonner's 4 s toasts time out and unmount, then pumps until motion settles.
fn settle(app: &mut AppHarness) {
    app.advance_clock(4_500);
    for _ in 0..120 {
        app.pump();
    }
}

fn rect(app: &AppHarness, key: &str) -> [f32; 4] {
    app.h.by_key(key).unwrap_or_else(|| panic!("{key} is on screen")).info.rect
}

/// The header lays out inside its own column: the trailing tools end at its `px-4` padding, the
/// title never runs into the workspace chip, and the chip (when the container query keeps it)
/// holds its own icon and name. React's `@container chat-toolbar` thresholds decide the chip
/// (hidden at or below 560) and the folded tools (below 680) from the header's own width.
fn assert_top_bar_lays_out_in_its_column(app: &AppHarness, what: &str) {
    let bar = rect(app, TOP_BAR_KEY);
    let tools = rect(app, TOOL_BUTTONS_KEY);
    let bar_right = bar[0] + bar[2];
    assert!(
        (tools[0] + tools[2] - (bar_right - 16.0)).abs() <= 1.0,
        "{what}: the tools end at the header's px-4 (bar {bar:?}, tools {tools:?})"
    );
    let content_w = bar[2] - 28.0 - 16.0;
    let heading = app
        .h
        .elements()
        .into_iter()
        .find(|e| e.role == "heading" && !e.exiting)
        .unwrap_or_else(|| panic!("{what}: the chat title heading"));
    let chip = app.h.by_key(CHIP_KEY);
    if content_w <= 560.0 {
        assert!(chip.is_none(), "{what}: the chip hides at a {content_w} pt header");
    } else {
        let chip = chip.unwrap_or_else(|| panic!("{what}: the chip shows at a {content_w} pt header"));
        let c = chip.info.rect;
        assert!(
            heading.rect[0] + heading.rect[2] <= c[0] + 0.5,
            "{what}: the title {:?} ends before the chip {c:?}",
            heading.rect
        );
        assert!(c[0] + c[2] <= tools[0] + 0.5, "{what}: the chip {c:?} ends before the tools {tools:?}");
        for e in app.h.elements().into_iter().filter(|e| e.path.starts_with(&chip.info.path) && !e.exiting) {
            let r = e.rect;
            assert!(
                r[0] >= c[0] - 0.5 && r[0] + r[2] <= c[0] + c[2] + 0.5,
                "{what}: the chip's {} {:?} stays inside the chip {c:?}",
                e.role,
                r
            );
        }
    }
    let folded = app.h.by_key(&tool_button_key(TopBarToolTab::Review)).is_none();
    assert_eq!(folded, content_w < 680.0, "{what}: Changes folds into More only below a 680 pt header ({content_w})");
}

fn snap_if_requested(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).expect("create snap dir");
        drop(app.h.snap_to(Path::new(&dir).join(name)));
    }
}

#[test]
fn environment_new_isolated_worktree_dialog_matches_react_layout_and_keyboard() {
    let dark = crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1");
    let mut app = AppHarness::launch(Options { dark, ..Options::default().with_workspace("Worktree Dialog Repo") });
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    git(&ws, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "Init"]);
    app.finish_lm_studio_onboarding();

    open_environment_branch_picker(&mut app);

    // Seed search text so we can verify Cancel/Escape keeps it on return to the list.
    app.fill(BRANCH_SEARCH_KEY, "feature/isolated");
    app.pump();

    // Open the "New isolated worktree…" form.
    assert!(app.h.click("branch-option-create-worktree"), "click New isolated worktree…");
    app.pump();
    app.wait_until("worktree create form opens", |a| a.h.by_key(NEW_WORKTREE_NAME_KEY).is_some());

    // Title, description, input label, and Cancel / Create workspace buttons match React.
    assert!(app.has_text_containing("Isolated worktree from main"), "form title must name the current branch");
    assert!(
        app.has_text_containing("Creates a separate workspace and keeps this checkout unchanged."),
        "form description must match React's Environment overview worktreeDescription"
    );
    assert_eq!(
        app.h.by_key(NEW_WORKTREE_NAME_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("New branch name")
    );
    assert_eq!(app.state().environment_ui.new_branch_name.text, "feature/isolated");
    assert!(app.h.by_key(WORKTREE_CANCEL_KEY).is_some(), "Cancel button present");
    assert!(app.h.by_key(WORKTREE_CREATE_KEY).is_some(), "Create workspace button present");
    assert!(app.button("Cancel").is_some(), "Cancel button labelled");
    assert!(app.button("Create workspace").is_some(), "Create workspace button labelled");

    // Capture offscreen screenshot when requested (light or dark), once onboarding's toast has
    // left and motion has settled.
    if crate::snap_env("AIDEN_SNAP_DIR").is_some() {
        settle(&mut app);
        let snap_name = if dark { "worktree-dialog-dark.png" } else { "worktree-dialog-light.png" };
        snap_if_requested(&mut app, snap_name);
    }

    // Clearing the branch name disables "Create workspace".
    app.fill(NEW_WORKTREE_NAME_KEY, "");
    app.pump();
    assert!(
        app.has_state("button", "Create workspace", "disabled"),
        "Create workspace must be disabled when branch name is empty"
    );

    // Escape returns to the branch list (preserving search query) instead of closing the popover.
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key("branch-picker-popover").is_some(), "Escape returns to branch list");
    assert!(app.h.by_key(NEW_WORKTREE_NAME_KEY).is_none(), "create form closed");
    assert_eq!(app.h.focused().as_deref(), Some(BRANCH_SEARCH_KEY), "search regains focus");
    assert_eq!(app.state().environment_ui.branch_search.text, "feature/isolated", "search query preserved");

    // Re-open and click Cancel: also returns to the branch list.
    assert!(app.h.click("branch-option-create-worktree"), "re-open New isolated worktree…");
    app.pump();
    app.wait_until("worktree create form re-opens", |a| a.h.by_key(WORKTREE_CANCEL_KEY).is_some());
    assert!(app.h.click(WORKTREE_CANCEL_KEY), "click Cancel");
    app.pump();
    assert!(app.h.by_key("branch-picker-popover").is_some(), "Cancel returns to branch list");
    assert!(app.h.by_key(NEW_WORKTREE_NAME_KEY).is_none(), "create form closed after Cancel");
    assert_eq!(app.h.focused().as_deref(), Some(BRANCH_SEARCH_KEY), "search regains focus after Cancel");

    // Re-open, enter a branch name, and submit with "Create workspace".
    assert!(app.h.click("branch-option-create-worktree"), "re-open New isolated worktree…");
    app.pump();
    app.wait_until("worktree create form ready to submit", |a| a.h.by_key(NEW_WORKTREE_NAME_KEY).is_some());
    app.fill(NEW_WORKTREE_NAME_KEY, "feature/isolated-ui");
    app.pump();
    assert!(
        !app.has_state("button", "Create workspace", "disabled"),
        "Create workspace enabled with a non-empty branch name"
    );
    assert!(app.h.click(WORKTREE_CREATE_KEY), "click Create workspace");
    app.pump();

    app.wait_until("managed worktree created and popover closed", |a| {
        a.h.by_key("branch-picker-popover").is_none() && a.state().workspaces.iter().any(|w| w.managed_worktree)
    });
    let worktree_list = Command::new("git").arg("-C").arg(&ws).args(["worktree", "list"]).output().unwrap();
    assert!(
        String::from_utf8_lossy(&worktree_list.stdout).contains("[feature/isolated-ui]"),
        "git worktree list should contain the new branch: {}",
        String::from_utf8_lossy(&worktree_list.stdout)
    );
}

#[test]
fn unborn_repo_disables_new_isolated_worktree_and_labels_no_commits_yet() {
    let dark = crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1");
    let mut app = AppHarness::launch(Options { dark, ..Options::default().with_workspace("Unborn Repo") });
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    // No commits! The repository is unborn.
    app.finish_lm_studio_onboarding();

    open_environment_branch_picker(&mut app);

    assert!(app.state().environment_ui.git_probe.unborn, "git_probe must detect an unborn repository");
    assert_eq!(
        app.h.by_key(QV_ROW_BRANCH_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("Branch main, No commits yet")
    );
    assert!(app.has_text_containing("No commits yet"), "active branch row shows No commits yet");
    if crate::snap_env("AIDEN_SNAP_DIR").is_some() {
        settle(&mut app);
        snap_if_requested(&mut app, if dark { "unborn-dark.png" } else { "unborn-light.png" });
    }

    // "New isolated worktree…" is disabled and clicking it does not open the form.
    assert!(
        app.has_state("option", "New isolated worktree\u{2026}", "disabled"),
        "New isolated worktree… must be disabled for an unborn repo"
    );
    assert!(app.h.click("branch-option-create-worktree"), "attempt click on disabled worktree option");
    app.pump();
    assert!(app.h.by_key(NEW_WORKTREE_NAME_KEY).is_none(), "clicking disabled worktree option must not open form");

    // Searching a new branch name shows a disabled "Create branch …" option and Enter does not open it.
    app.fill(BRANCH_SEARCH_KEY, "feature/first");
    app.pump();
    assert!(
        app.has_state("option", "Create branch \u{201c}feature/first\u{201d}\u{2026}", "disabled"),
        "Create branch option must be disabled for an unborn repo"
    );
    app.press("Enter");
    app.pump();
    assert!(app.h.by_key(NEW_BRANCH_NAME_KEY).is_none(), "Enter must not open create-branch form for unborn repo");
}

/// The chat header beside a docked Environment panel, and the branch menu under its trigger
/// (`CustomDropdownMenuContent align="start"`, `sideOffset` 6), at 1600 and 1280 wide.
#[test]
fn docked_environment_keeps_the_header_in_its_column_and_the_branch_menu_under_its_trigger() {
    let dark = crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1");
    let mut app = AppHarness::launch(Options { dark, ..Options::default().with_workspace("Worktree Dialog Repo") });
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    git(&ws, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "Init"]);
    app.finish_lm_studio_onboarding();

    open_environment_branch_picker(&mut app);
    settle(&mut app);
    assert!(app.state().environment_ui.is_docked(app.state().environment_container_width()), "docked at 1600");
    assert_top_bar_lays_out_in_its_column(&app, "1600 docked");

    // The menu hangs below the branch row it opened from, left edges aligned, so the row (and
    // the Environment card's other rows) stay readable above it.
    let trigger = rect(&app, QV_ROW_BRANCH_KEY);
    let menu = rect(&app, "branch-picker-popover");
    assert!((menu[0] - trigger[0]).abs() <= 1.0, "menu {menu:?} aligns with its trigger {trigger:?}");
    assert!((menu[1] - (trigger[1] + trigger[3] + 6.0)).abs() <= 1.0, "menu {menu:?} sits 6 below {trigger:?}");
    assert!(app.has_text_containing("Local"), "the Environment card lists the Local row");
    snap_if_requested(&mut app, if dark { "top-bar-1600-dark.png" } else { "top-bar-1600-light.png" });

    app.press("Escape");
    app.pump();
    app.resize((1280.0, 800.0));
    settle(&mut app);
    assert_top_bar_lays_out_in_its_column(&app, "1280");
    snap_if_requested(&mut app, if dark { "top-bar-1280-dark.png" } else { "top-bar-1280-light.png" });
}

/// `/worktree` on a started chat (`createWorktreeFromSlash`): no name opens the composer picker's
/// worktree form with chat-pane's description; an invalid name stays in the draft with the
/// validator's reason; a valid name creates the worktree at once and says so.
#[test]
fn worktree_slash_on_a_started_chat_opens_the_form_or_creates_at_once() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Worktree Slash Repo"));
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["init", "-b", "main"]);
    git(&ws, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "Init"]);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 800.0));
    app.send("Start the session");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    settle(&mut app);

    // Enter on the palette completes "/worktree " and waits for a name; Enter again runs it.
    app.send("/worktree");
    app.pump();
    app.press("Enter");
    app.pump();
    app.wait_until("the worktree form opens from /worktree", |a| a.h.by_key(NEW_WORKTREE_NAME_KEY).is_some());
    assert!(
        app.has_text_containing("Creates a separate workspace and opens a new chat. This conversation stays here."),
        "a started chat's form says a new chat opens"
    );
    assert_eq!(app.state().environment_ui.new_branch_name.text, "", "no name typed, none seeded");
    // React's composer picker hangs off the composer's workspace bar, above the message box.
    let menu = rect(&app, "branch-picker-popover");
    let composer = rect(&app, aiden_feature_composer::COMPOSER_KEY);
    assert!(menu[1] + menu[3] <= composer[1] + 0.5, "the form {menu:?} opens above the composer {composer:?}");
    app.press("Escape");
    app.pump();
    assert!(app.h.by_key("branch-picker-popover").is_none(), "Escape closes the programmatic form");
    assert_eq!(app.h.focused().as_deref(), Some(aiden_desktop::view::COMPOSER_INPUT_KEY));

    app.send("/worktree bad branch");
    app.pump();
    assert!(
        app.state().live_toasts().iter().any(|t| t == "Enter a valid Git branch name, such as feature/my-change."),
        "{:?}",
        app.state().live_toasts()
    );
    assert_eq!(app.state().composer.edit.text, "/worktree bad branch", "the invalid command stays in the draft");
    assert!(app.h.by_key("branch-picker-popover").is_none(), "an invalid name opens nothing");
    assert!(!app.state().workspaces.iter().any(|w| w.managed_worktree), "an invalid name creates nothing");
    app.h.update(|s, _| s.composer.edit = rune::TextEdit::new(""));
    settle(&mut app);

    app.send("/worktree feature/from-slash");
    app.wait_until("the named worktree is created at once", |a| {
        a.state().workspaces.iter().any(|w| w.managed_worktree)
            && a.state().live_toasts().iter().any(|t| t == "Isolated worktree created")
    });
    assert!(app.h.by_key("branch-picker-popover").is_none(), "a named /worktree never opens the form");
    let list = Command::new("git").arg("-C").arg(&ws).args(["worktree", "list"]).output().unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("[feature/from-slash]"));
}

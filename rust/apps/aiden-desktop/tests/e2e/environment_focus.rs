//! port-of: tests/e2e/environment-focus.spec.ts

use std::path::Path;
use std::process::Command;

use aiden_desktop::environment_ui::{
    BRANCH_SEARCH_KEY, CLOSE_ENV_KEY, NEW_BRANCH_NAME_KEY, QV_CARD_CHANGES_KEY, QV_CARD_ENV_KEY,
    QV_CHANGES_SIDEBAR_KEY, QV_ROW_BRANCH_KEY, QV_ROW_CHANGES_KEY, QV_ROW_COMPARE_KEY, QV_ROW_FILES_KEY, TAB_FILES_KEY,
    TAB_REVIEW_KEY,
};
use aiden_e2e::{AppHarness, Options};
use aiden_shell::top_bar::{ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY};

fn init_repository_with_edits(dir: &Path) {
    assert!(Command::new("git").args(["init", "-b", "main"]).arg(dir).status().unwrap().success());
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-m",
                "Fixture"
            ])
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(dir.join("notes.md"), "Uncommitted edit\n").unwrap();
}

fn key_has_state(app: &AppHarness, key: &str, state: &str) -> bool {
    let Some(node) = app.h.by_key(key) else { return false };
    let Some(name) = node.name() else { return false };
    app.has_state(node.info.role, name, state)
}

/// Playwright's click actionability: wait until `key` is inside the viewport and holds the same
/// box for two frames, then click. Without it a click can land mid-animation: the top bar's tools
/// slide after a resize (motion on), and how far they have run depends on how many frames the
/// launch's waits took, so under load the toggle can still sit past the window's edge.
fn click_when_actionable(app: &mut AppHarness, key: &str) {
    let last = std::cell::Cell::new(None);
    app.wait_until(&format!("{key} to be visible and stable"), |a| {
        let Some(rect) = a.h.by_key(key).map(|n| n.info.rect) else { return false };
        let (vw, vh) = a.h.viewport();
        let inside = rect[0] >= 0.0 && rect[1] >= 0.0 && rect[0] + rect[2] <= vw && rect[1] + rect[3] <= vh;
        let stable = last.replace(Some(rect)) == Some(rect);
        inside && stable
    });
    assert!(app.h.click(key), "{key} is clickable");
}

fn expand_card(app: &mut AppHarness, key: &str) {
    assert!(!key_has_state(app, key, "expanded"), "card {key} should start collapsed");
    click_when_actionable(app, key);
    app.pump();
    assert!(key_has_state(app, key, "expanded"), "card {key} should expand on click");
}

fn run_quick_view_rows_transfer_focus(reduced_motion: bool) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    init_repository_with_edits(&ws);
    app.finish_lm_studio_onboarding();
    app.h.rt.set_system_reduced_motion(reduced_motion);
    app.h.update(|s, _| {
        s.system_reduced_motion = reduced_motion;
        s.apply_appearance();
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();

    let rows = [
        (QV_ROW_FILES_KEY, TAB_FILES_KEY, None),
        (QV_ROW_CHANGES_KEY, TAB_REVIEW_KEY, Some("Changes")),
        (QV_ROW_COMPARE_KEY, TAB_REVIEW_KEY, Some("Compare")),
    ];

    for width in [900.0_f32, 1600.0] {
        app.resize((width, 800.0));
        app.pump();
        click_when_actionable(&mut app, QUICK_VIEW_TOGGLE_KEY);
        app.pump();
        if width == 900.0 {
            expand_card(&mut app, QV_CARD_ENV_KEY);
            expand_card(&mut app, QV_CARD_CHANGES_KEY);
        }
        for (index, (row_key, tab_key, review_subtab)) in rows.iter().enumerate() {
            if index == 1 {
                app.h.focus(row_key);
                app.press("Enter");
            } else {
                click_when_actionable(&mut app, row_key);
            }
            app.pump();
            assert!(app.role("complementary", "Environment work surface").is_some());
            assert_eq!(app.h.focused().as_deref(), Some(*tab_key), "tab {tab_key} focused at width {width}");
            assert_eq!(app.state().environment_ui.is_stacked(width), width == 900.0);
            assert!(!app.state().environment_ui.tools_inert(width));
            if let Some(sub) = review_subtab {
                assert!(app.has_state("tab", sub, "selected"), "subtab {sub} should be selected");
            }
            if width == 900.0 {
                assert!(app.role("complementary", "Quick View").is_none());
            } else {
                assert!(app.role("complementary", "Quick View").is_some());
            }
            app.press("Escape");
            app.pump();
            assert!(app.role("complementary", "Environment work surface").is_none());
            assert!(app.role("complementary", "Quick View").is_some());
            assert_eq!(app.h.focused().as_deref(), Some(*row_key), "closing tools restores focus to {row_key}");
        }
        app.press("Escape");
        app.pump();
        assert!(app.role("complementary", "Quick View").is_none());
        assert_eq!(app.h.focused().as_deref(), Some(QUICK_VIEW_TOGGLE_KEY));
    }
}

/// ts: Quick View rows transfer focus to tools (reduced motion: ${reducedMotion})
#[test]
fn quick_view_rows_transfer_focus_to_tools_reduced_motion() {
    for reduced_motion in [false, true] {
        run_quick_view_rows_transfer_focus(reduced_motion);
    }
}

/// ts: Escape closes Quick View and returns focus to its toggle
#[test]
fn escape_closes_quick_view_and_returns_focus_to_its_toggle() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    click_when_actionable(&mut app, QUICK_VIEW_TOGGLE_KEY);
    app.pump();
    assert!(app.role("complementary", "Quick View").is_some());
    assert_eq!(app.h.focused().as_deref(), Some(QV_CARD_ENV_KEY));
    app.press("Escape");
    app.pump();
    assert!(app.role("complementary", "Quick View").is_none());
    assert_eq!(app.h.focused().as_deref(), Some(QUICK_VIEW_TOGGLE_KEY));
}

/// ts: Quick View rows still open tools after Quick View unmounts for Settings
#[test]
fn quick_view_rows_still_open_tools_after_quick_view_unmounts_for_settings() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    click_when_actionable(&mut app, QUICK_VIEW_TOGGLE_KEY);
    app.pump();
    expand_card(&mut app, QV_CARD_ENV_KEY);

    app.press("mod+,");
    app.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    assert!(app.role("complementary", "Quick View").is_none());

    app.click_button("Back to app");
    app.wait_until("Quick View back", |a| a.role("complementary", "Quick View").is_some());
    assert!(app.role("complementary", "Environment work surface").is_none());

    click_when_actionable(&mut app, QV_ROW_FILES_KEY);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(TAB_FILES_KEY));
}

/// ts: closing Environment restores focus after its opening trigger disappears
#[test]
fn closing_environment_restores_focus_after_its_opening_trigger_disappears() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    click_when_actionable(&mut app, ENVIRONMENT_TOGGLE_KEY);
    app.pump();
    app.h.update(|s, _| s.environment_ui.hide_environment_toggle = true);
    click_when_actionable(&mut app, CLOSE_ENV_KEY);
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_none());
    assert_eq!(app.h.focused().as_deref(), Some("app"));
}

/// ts: Quick View rows and surface close controls respect an in-flight Git operation
#[test]
fn quick_view_rows_and_surface_close_controls_respect_an_in_flight_git_operation() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    init_repository_with_edits(&ws);
    assert!(Command::new("git").arg("-C").arg(&ws).args(["branch", "focus-test"]).status().unwrap().success());
    let checkouts = crate::environment_tools::branch_switch::HeldCheckout::in_repository(&ws);
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 800.0));
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();

    click_when_actionable(&mut app, ENVIRONMENT_TOGGLE_KEY);
    app.pump();
    click_when_actionable(&mut app, QUICK_VIEW_TOGGLE_KEY);
    app.pump();
    expand_card(&mut app, QV_CARD_ENV_KEY);
    expand_card(&mut app, QV_CARD_CHANGES_KEY);

    app.click_key(QV_ROW_BRANCH_KEY);
    app.click_role("option", "focus-test");
    app.pump();

    assert!(key_has_state(&app, QUICK_VIEW_TOGGLE_KEY, "disabled"));
    // Dismiss the branch picker while its operation remains pending.
    app.press("Escape");
    app.pump();

    for key in [QV_ROW_FILES_KEY, QV_ROW_CHANGES_KEY, QV_ROW_COMPARE_KEY, QV_CHANGES_SIDEBAR_KEY] {
        assert!(key_has_state(&app, key, "disabled"), "{key} should be disabled during git checkout");
    }
    app.press("Escape");
    app.pump();
    assert!(app.role("complementary", "Quick View").is_some(), "Escape does not close Quick View while git is busy");
    click_when_actionable(&mut app, CLOSE_ENV_KEY);
    app.pump();
    assert!(
        app.role("complementary", "Environment work surface").is_some(),
        "Close does not close Environment while git is busy"
    );

    // Release the held git checkout.
    checkouts.release();
    app.wait_until("the checkout to end", |a| !a.state().environment_ui.git_busy);

    assert!(!key_has_state(&app, QUICK_VIEW_TOGGLE_KEY, "disabled"));
    assert!(!key_has_state(&app, QV_ROW_FILES_KEY, "disabled"));
    click_when_actionable(&mut app, QV_ROW_FILES_KEY);
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some(TAB_FILES_KEY));
    click_when_actionable(&mut app, CLOSE_ENV_KEY);
    app.pump();
    assert!(app.role("complementary", "Environment work surface").is_none());
}

/// ts: creates a missing branch from the search text with the keyboard
#[test]
fn creates_a_missing_branch_from_the_search_text_with_the_keyboard() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    assert!(Command::new("git").args(["init", "-b", "main"]).arg(&ws).status().unwrap().success());
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&ws)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-m",
                "Fixture"
            ])
            .status()
            .unwrap()
            .success()
    );
    app.finish_lm_studio_onboarding();
    app.resize((1600.0, 800.0));
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();

    click_when_actionable(&mut app, ENVIRONMENT_TOGGLE_KEY);
    app.pump();
    click_when_actionable(&mut app, QUICK_VIEW_TOGGLE_KEY);
    app.pump();
    expand_card(&mut app, QV_CARD_ENV_KEY);
    click_when_actionable(&mut app, QV_ROW_BRANCH_KEY);
    app.pump();

    app.fill(BRANCH_SEARCH_KEY, "release/next");
    app.pump();
    assert!(app.role("option", "Create branch \u{201c}release/next\u{201d}\u{2026}").is_some());
    app.press("Enter");
    app.pump();

    assert_eq!(app.state().environment_ui.new_branch_name.text, "release/next");
    assert_eq!(app.h.focused().as_deref(), Some(NEW_BRANCH_NAME_KEY));
    app.press("Enter");
    app.wait_until("the new branch", |a| !a.state().environment_ui.git_busy);

    assert_eq!(
        app.h.by_key(QV_ROW_BRANCH_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(),
        Some("Branch release/next")
    );
    let output = Command::new("git").arg("-C").arg(&ws).args(["branch", "--show-current"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "release/next");
}

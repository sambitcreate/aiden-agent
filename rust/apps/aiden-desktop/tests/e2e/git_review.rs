//! Environment → Review through the real app: the reviewed change list, the frozen diff, the
//! Commit dialog and the Push dialog. Rust-only e2e (there is no TS spec for the Rune mounts);
//! the behaviour it asserts is the TS `review-panel.tsx` / `git-commit-dialog.tsx` /
//! `git-push-dialog.tsx` flow over `main/services/git.ts`.

use std::path::Path;
use std::process::Command;

use aiden_core::{Clock as _, SystemClock};
use aiden_desktop::git_review_ui::review_diff::{REVIEW_DIFF_ADDED_KEY, REVIEW_DIFF_REMOVED_KEY};
use aiden_desktop::git_review_ui::{
    COMMIT_CONFIRM_KEY, COMMIT_DIALOG_KEY, COMMIT_MESSAGE_KEY, PARSED_DIFF_CAPACITY, PUSH_CONFIRM_KEY,
    PUSH_DESTINATION_KEY, PUSH_DIALOG_KEY, REVIEW_COMMIT_KEY, REVIEW_DIFF_KEY, REVIEW_DIFF_MODE_KEY,
    REVIEW_DIFF_VIEW_KEY, REVIEW_FILE_ROW_PREFIX, REVIEW_PUSH_KEY,
};
use aiden_e2e::{AppHarness, Options};
use rune_kit::diff::DiffMode;

pub(crate) mod comments;
mod create_pull_request;
mod held_git;
mod surfaces;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn fixture_workspace(dir: &Path) {
    assert!(Command::new("git").args(["init", "-b", "main"]).arg(dir).status().unwrap().success());
    git(
        dir,
        &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "Fixture"],
    );
    std::fs::write(dir.join("reviewed.txt"), "reviewed contents\n").unwrap();
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let ws = app.workspace_dir().to_path_buf();
    fixture_workspace(&ws);
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    app
}

fn open_review_panel(app: &mut AppHarness) {
    // The Environment tools open on their Review tab (the tab strip has no entry until the tab
    // exists); the change list below is read and drawn by the real Review body.
    app.h.update(|s, _| {
        s.environment_ui.tools_open = true;
        s.environment_ui.active_tab = aiden_desktop::environment_ui::EnvironmentTab::Review;
        if !s.environment_ui.open_tabs.contains(&aiden_desktop::environment_ui::EnvironmentTab::Review) {
            s.environment_ui.open_tabs.push(aiden_desktop::environment_ui::EnvironmentTab::Review);
        }
        s.git_review_refresh();
    });
    app.pump();
}

fn open_review(app: &mut AppHarness) {
    open_review_panel(app);
    app.wait_until("the reviewed file list", |app| {
        app.h.by_key(&format!("{REVIEW_FILE_ROW_PREFIX}reviewed.txt")).is_some()
    });
}

/// A reviewed working tree lists its files, opens a frozen diff, and commits the snapshot
/// through the Commit dialog.
#[test]
fn review_lists_files_shows_a_frozen_diff_and_commits() {
    let mut app = launched();
    open_review(&mut app);

    assert!(app.h.by_key(REVIEW_COMMIT_KEY).is_some());
    assert!(app.h.by_key(REVIEW_PUSH_KEY).is_some());
    app.h.click(&format!("{REVIEW_FILE_ROW_PREFIX}reviewed.txt"));
    app.pump();
    app.wait_until("the diff", |app| app.state().git.diff.is_some());
    assert!(app.h.by_key(REVIEW_DIFF_KEY).is_some(), "the diff pane renders");
    let diff = app.state().git.diff.clone().expect("a frozen diff");
    assert!(diff.patch.lines().any(|line| line == "+reviewed contents"), "{}", diff.patch);

    app.h.click(REVIEW_COMMIT_KEY);
    app.pump();
    assert!(app.h.by_key(COMMIT_MESSAGE_KEY).is_some(), "the commit dialog opens");
    app.fill(COMMIT_MESSAGE_KEY, "Commit from review");
    app.h.click(COMMIT_CONFIRM_KEY);
    app.pump();
    app.wait_until("the commit to land", |app| {
        !app.state().git.commit_dialog.open
            && app.state().git.review.as_ref().is_some_and(|review| review.summary.file_count == 0)
    });

    let ws = app.workspace_dir().to_path_buf();
    assert_eq!(git(&ws, &["log", "-1", "--format=%s"]).trim(), "Commit from review");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert!(
        app.state().live_toasts().iter().any(|toast| toast.contains("Commit from review")),
        "a success toast names the commit: {:?}",
        app.state().live_toasts()
    );
}

/// Captures the Environment → Review panel offscreen when `AIDEN_SNAP_DIR` is set (the visual
/// comparison artefact; the harness renders the real app, never a window on the screen).
#[test]
fn review_panel_snapshot_for_visual_review() {
    let mut app = launched();
    open_review(&mut app);
    app.h.click(&format!("{REVIEW_FILE_ROW_PREFIX}reviewed.txt"));
    app.wait_until("the diff", |app| app.state().git.diff.is_some());
    // Let the onboarding overlay and its toast finish fading before the visual capture.
    for _ in 0..400 {
        app.pump();
    }
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join("review-panel-dirty.png")));
    }
}

/// Lines in the long fixture file, and how often one is edited: 200 hunks, a ~1,800-line patch.
const LONG_LINES: usize = 2_000;
const LONG_EVERY: usize = 10;
/// Rows the review's diff may mount at once: the view and a little either side, never the file.
const MOUNTED_ROWS_MAX: usize = 120;

fn long_line(i: usize, edited: bool) -> String {
    if edited { format!("let value_{i} = compute({i}) + 1;\n") } else { format!("let value_{i} = compute({i});\n") }
}

/// The fixture workspace with a committed 2,000-line `long.rs` whose every tenth line is now
/// edited, Review open and `long.rs` selected.
fn launched_with_long_change() -> AppHarness {
    let mut app = launched();
    let ws = app.workspace_dir().to_path_buf();
    std::fs::write(ws.join("long.rs"), (1..=LONG_LINES).map(|i| long_line(i, false)).collect::<String>()).unwrap();
    git(&ws, &["add", "long.rs"]);
    git(&ws, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "Long file"]);
    let edited: String = (1..=LONG_LINES).map(|i| long_line(i, i % LONG_EVERY == 0)).collect();
    std::fs::write(ws.join("long.rs"), edited).unwrap();
    open_review(&mut app);
    let long_row = format!("{REVIEW_FILE_ROW_PREFIX}long.rs");
    app.wait_until("the long file in the change list", |app| app.h.by_key(&long_row).is_some());
    app.h.click(&long_row);
    app.pump();
    app.wait_until("the long diff", |app| app.state().git.diff.as_ref().is_some_and(|d| d.path == "long.rs"));
    app.pump();
    app
}

/// The keys of the review diff's rows mounted right now (`df{file}`, `df{file}.{c|o|n|g}{line}`).
fn mounted_diff_rows(app: &AppHarness) -> Vec<String> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.contains(REVIEW_DIFF_VIEW_KEY))
        .filter_map(|e| e.key.and_then(|k| k.rsplit('/').next().map(str::to_owned)))
        .filter(|k| k.starts_with("df"))
        .collect()
}

fn row_mounted(app: &AppHarness, key: &str) -> bool {
    mounted_diff_rows(app).iter().any(|k| k == key)
}

/// A diff far past the old 220-line cut renders whole: every hunk is parsed and reachable by
/// scrolling to the end, while only the rows in view are ever mounted.
#[test]
fn a_long_diff_renders_every_hunk_and_mounts_only_the_rows_in_view() {
    let mut app = launched_with_long_change();
    let diff = app.state().git.diff.clone().expect("the long diff");
    let patch_lines = diff.patch.lines().count();
    assert!(patch_lines > 500, "a long patch: {patch_lines} lines");
    assert!(!diff.truncated, "the fixture stays under Aiden's output bound");
    assert!(app.h.by_key(REVIEW_DIFF_KEY).is_some(), "the File diff region");
    assert!(app.h.by_role("region", "File diff").is_some());
    assert!(app.h.by_key(REVIEW_DIFF_VIEW_KEY).is_some(), "the virtualised diff view");

    let view = &app.state().git.diff_view;
    let files = view.state().files();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].hunks.len(), LONG_LINES / LONG_EVERY, "every hunk parsed, none cut");
    assert_eq!(files[0].additions(), LONG_LINES / LONG_EVERY);
    assert_eq!(files[0].deletions(), LONG_LINES / LONG_EVERY);

    let clock = SystemClock::new();
    let start = clock.monotonic();
    let parsed = rune_kit::diff::parse(&diff.patch);
    let state = rune_kit::diff::DiffState::new(parsed);
    let parse_ms = clock.monotonic().saturating_sub(start).as_secs_f64() * 1_000.0;
    drop(state);

    let mounted = mounted_diff_rows(&app);
    assert!(row_mounted(&app, "df0.n10"), "the first change is on screen: {mounted:?}");
    assert!(mounted.len() < MOUNTED_ROWS_MAX, "{} rows mounted for a {patch_lines}-line patch", mounted.len());
    assert!(!row_mounted(&app, "df0.n2000"), "the last change is not built until it scrolls in");

    let start = clock.monotonic();
    for _ in 0..40 {
        app.h.wheel(REVIEW_DIFF_VIEW_KEY, -100_000.0);
    }
    for _ in 0..60 {
        app.pump();
    }
    let scroll_ms = clock.monotonic().saturating_sub(start).as_secs_f64() * 1_000.0;
    let mounted = mounted_diff_rows(&app);
    assert!(row_mounted(&app, "df0.n2000"), "the last change renders at the end: {mounted:?}");
    assert!(!row_mounted(&app, "df0.n10"), "the first change left the view");
    assert!(mounted.len() < MOUNTED_ROWS_MAX, "{} rows mounted at the end", mounted.len());
    eprintln!(
        "[perf:git-review-diff-open] patch {patch_lines} lines, parse+state {parse_ms:.2} ms (dev profile), \
         scroll-to-end 40 wheels + 60 frames {scroll_ms:.1} ms, mounted rows {}",
        mounted.len()
    );
}

/// Unified and Split switch from the toggle above the diff, the choice stays when another file
/// opens, and reopening a file shown before reuses its kept parse.
#[test]
fn the_diff_switches_between_unified_and_split_and_keeps_the_choice() {
    let mut app = launched_with_long_change();
    assert_eq!(app.state().git.diff_view.mode(), DiffMode::Unified);
    assert!(app.h.by_role("radiogroup", "Diff layout").is_some(), "the layout choice is labelled");
    assert!(row_mounted(&app, "df0.n10") && row_mounted(&app, "df0.o10"), "unified: removed and added rows");

    app.h.click(&format!("{REVIEW_DIFF_MODE_KEY}-split"));
    app.pump();
    assert_eq!(app.state().git.diff_view.mode(), DiffMode::Split);
    assert!(row_mounted(&app, "df0.o10"), "split: the pair shares one row");
    assert!(!row_mounted(&app, "df0.n10"), "split: no separate added row");

    // Another file and back: still split, and the long patch comes from the kept parse.
    app.h.click(&format!("{REVIEW_FILE_ROW_PREFIX}reviewed.txt"));
    app.pump();
    app.wait_until("the other diff", |app| app.state().git.diff.as_ref().is_some_and(|d| d.path == "reviewed.txt"));
    app.pump();
    assert_eq!(app.state().git.diff_view.mode(), DiffMode::Split);
    assert_eq!(app.state().git.diff_view.parsed_count(), 2);
    app.h.click(&format!("{REVIEW_FILE_ROW_PREFIX}long.rs"));
    app.pump();
    app.wait_until("the long diff again", |app| app.state().git.diff.as_ref().is_some_and(|d| d.path == "long.rs"));
    app.pump();
    assert_eq!(app.state().git.diff_view.parsed_count(), 2, "the long patch was not parsed again");
    assert!(app.state().git.diff_view.parsed_count() <= PARSED_DIFF_CAPACITY);
    assert!(row_mounted(&app, "df0.o10"));

    app.h.click(&format!("{REVIEW_DIFF_MODE_KEY}-unified"));
    app.pump();
    assert_eq!(app.state().git.diff_view.mode(), DiffMode::Unified);
    assert!(row_mounted(&app, "df0.n10"), "unified again");

    // Leaving Review lets the kept parses go (one a poll); the shown diff stays drawn.
    app.h.update(|s, _| s.environment_ui.tools_open = false);
    for _ in 0..(PARSED_DIFF_CAPACITY + 2) {
        app.pump();
    }
    assert_eq!(app.state().git.diff_view.parsed_count(), 0, "hidden Review keeps no parses");
    assert_eq!(app.state().git.diff_view.state().files().len(), 1, "the shown diff is kept");
}

/// The review diff's elements keyed `key`, as `(row, rect)`.
fn markers(app: &AppHarness, key: &str) -> Vec<(String, [f32; 4])> {
    let row = |path: &str| path.split('/').find(|part| part.starts_with("df0.")).unwrap_or_default().to_owned();
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.rsplit('/').next() == Some(key)))
        .map(|e| (row(&e.path), e.rect))
        .collect()
}

/// rust-only (main: `diff-line-marker`, `renderer/components/review-panel.tsx:258` and
/// `renderer/styles.css:653-667`): a changed line has a "+" or "\u{2212}" before its code, in
/// both layouts, until Appearance says colours alone mark it
#[test]
fn changed_lines_have_markers_until_appearance_says_colors_alone() {
    let mut app = launched_with_long_change();
    let set = |app: &mut AppHarness, markers| {
        app.h.update(move |s, _| {
            let mut next = s.appearance.clone();
            next.diff_markers = markers;
            aiden_feature_settings::SettingsHost::preview_appearance(s, &next);
            s.sync();
        });
        app.pump();
    };
    let number = |app: &AppHarness, row: &str, cell: &str| {
        let found = app.h.elements().into_iter().find(|e| {
            !e.exiting && e.path.contains(&format!("/{row}/")) && e.key.as_deref().is_some_and(|k| k.ends_with(cell))
        });
        found.unwrap_or_else(|| panic!("{row} {cell}")).rect
    };
    let (added, removed) = (markers(&app, REVIEW_DIFF_ADDED_KEY), markers(&app, REVIEW_DIFF_REMOVED_KEY));
    let (row, plus) = added.first().cloned().expect("a plus");
    assert_eq!(row, "df0.n10", "{added:?}");
    assert_eq!(removed.first().map(|(row, _)| row.as_str()), Some("df0.o10"), "{removed:?}");
    assert!(added.iter().all(|(row, _)| row.starts_with("df0.n")), "only added lines have one: {added:?}");
    let numbers = number(&app, "df0.n10", "nn");
    assert!((plus[0] - (numbers[0] + numbers[2])).abs() < 1.0, "right after the numbers: {plus:?} {numbers:?}");
    assert!((plus[1] - numbers[1]).abs() < 1.0, "on the line itself: {plus:?} {numbers:?}");

    app.h.click(&format!("{REVIEW_DIFF_MODE_KEY}-split"));
    app.pump();
    app.wait_until("both markers of a changed pair", |app| {
        !markers(app, REVIEW_DIFF_ADDED_KEY).is_empty() && !markers(app, REVIEW_DIFF_REMOVED_KEY).is_empty()
    });
    let (added, removed) = (markers(&app, REVIEW_DIFF_ADDED_KEY), markers(&app, REVIEW_DIFF_REMOVED_KEY));
    assert_eq!((added[0].0.as_str(), removed[0].0.as_str()), ("df0.o10", "df0.o10"), "a pair shares one row");
    let view = app.h.by_key("git-review-diff-body").expect("the diff").info.rect;
    let middle = view[0] + view[2] / 2.0;
    assert!(removed[0].1[0] < middle && added[0].1[0] > middle, "each on its own side: {removed:?} {added:?}");

    set(&mut app, aiden_theme::DiffMarkers::Color);
    assert!(markers(&app, REVIEW_DIFF_ADDED_KEY).is_empty() && markers(&app, REVIEW_DIFF_REMOVED_KEY).is_empty());
    assert!(row_mounted(&app, "df0.o10"), "the lines stay");
    set(&mut app, aiden_theme::DiffMarkers::Symbols);
    assert!(!markers(&app, REVIEW_DIFF_ADDED_KEY).is_empty());
}

/// With the diff focused, `j` walks hunks down the file (scrolling rows in), and a line picked
/// from the gutter copies with Cmd-C (Ctrl-C off macOS) as the file's text.
#[test]
fn the_diff_scrolls_by_hunk_from_the_keyboard_and_copies_a_selected_line() {
    let mut app = launched_with_long_change();
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    assert!(!row_mounted(&app, "df0.n500"), "hunk 50 starts off screen");
    app.h.focus("git-review-diff-body");
    for _ in 0..50 {
        app.h.press("j");
    }
    for _ in 0..60 {
        app.pump();
    }
    assert!(row_mounted(&app, "df0.n500"), "j walked to hunk 50: {:?}", mounted_diff_rows(&app));
    assert!(!row_mounted(&app, "df0.n10"), "the first hunk scrolled away");
    for _ in 0..50 {
        app.h.press("k");
    }
    for _ in 0..60 {
        app.pump();
    }
    assert!(row_mounted(&app, "df0.n10"), "k walked back to the top");

    let number = app
        .h
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.path.contains("/df0.n10/") && e.key.as_deref().is_some_and(|k| k.ends_with("nn")))
        .expect("line 10's new-side number");
    let (x, y) = (number.rect[0] + number.rect[2] / 2.0, number.rect[1] + number.rect[3] / 2.0);
    app.h.click_at(x, y);
    app.pump();
    assert!(app.state().git.diff_view.state().selection().is_some(), "the gutter click picks the line");
    app.h.focus("git-review-diff-body");
    app.h.press("mod+c");
    app.pump();
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("let value_10 = compute(10) + 1;"));
    app.h.press("Escape");
    app.pump();
    assert!(app.state().git.diff_view.state().selection().is_none(), "Escape clears the picked line");
    assert!(app.state().environment_ui.tools_open, "Escape with a picked line does not close the panel");
}

pub(crate) fn set_theme(app: &mut AppHarness, mode: aiden_theme::AppearanceMode) {
    app.h.update(move |s, _| {
        let mut next = s.appearance.clone();
        next.mode = mode;
        aiden_feature_settings::SettingsHost::preview_appearance(s, &next);
        s.sync();
    });
}

/// The long diff in both layouts, light and dark, captured offscreen when `AIDEN_SNAP_DIR` is
/// set (the visual check that the diff's tints, gutters and header come from Aiden's tokens).
#[test]
fn long_diff_snapshots_for_visual_review() {
    let mut app = launched_with_long_change();
    let dir = crate::snap_env("AIDEN_SNAP_DIR");
    for mode in [aiden_theme::AppearanceMode::Light, aiden_theme::AppearanceMode::Dark] {
        set_theme(&mut app, mode);
        for layout in ["unified", "split"] {
            app.h.click(&format!("{REVIEW_DIFF_MODE_KEY}-{layout}"));
            for _ in 0..60 {
                app.pump();
            }
            assert!(row_mounted(&app, "df0.o10"), "{mode:?} {layout}: the diff draws");
            if let Some(dir) = &dir {
                std::fs::create_dir_all(dir).unwrap();
                drop(app.h.snap_to(Path::new(dir).join(format!("review-diff-{layout}-{mode:?}.png").to_lowercase())));
            }
        }
    }
}

/// A reviewed branch pushes its exact head to an explicit remote branch through the Push dialog.
#[test]
fn review_pushes_the_reviewed_head_to_an_explicit_remote_branch() {
    let mut app = launched();
    let root = app.root().to_path_buf();
    let remote = root.join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    assert!(
        Command::new("git").arg("-C").arg(&remote).args(["init", "--bare", "-b", "main"]).status().unwrap().success()
    );
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["remote", "add", "origin", remote.to_str().unwrap()]);

    open_review(&mut app);
    app.h.update(|s, _| s.git_review_refresh());
    app.pump();

    // Commit first so the branch has a head to push.
    app.h.click(REVIEW_COMMIT_KEY);
    app.pump();
    app.fill(COMMIT_MESSAGE_KEY, "Push me");
    app.h.click(COMMIT_CONFIRM_KEY);
    app.pump();
    app.wait_until("the commit before pushing", |app| {
        app.state().git.review.as_ref().is_some_and(|review| review.summary.file_count == 0)
    });

    app.h.update(|s, _| s.git_refresh_capability());
    app.pump();
    app.wait_until("an allowed push", |app| {
        app.state().git.capability.as_ref().is_some_and(|capability| capability.allowed)
    });
    app.h.click(REVIEW_PUSH_KEY);
    app.wait_until("the push dialog", |app| app.h.by_key(PUSH_DESTINATION_KEY).is_some());
    assert_eq!(app.state().git.push_destination.text.trim(), "main");
    assert_eq!(app.state().git.push_remote, "origin");
    app.h.click(PUSH_CONFIRM_KEY);
    app.pump();
    app.wait_until("the push to finish", |app| !app.state().git.push_dialog.open);

    let head = git(&ws, &["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(git(&remote, &["rev-parse", "refs/heads/main"]).trim(), head);
    assert!(
        app.state().live_toasts().iter().any(|toast| toast.contains("Pushed")),
        "a success toast names the push: {:?}",
        app.state().live_toasts()
    );
}

/// A clean reviewed tree disables Commit, and an unavailable push explains itself instead of
/// opening the dialog.
#[test]
fn clean_tree_disables_commit_and_pushes_explain_unavailable_states() {
    let mut app = launched();
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["add", "-A"]);
    git(&ws, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "Clean"]);
    open_review_panel(&mut app);
    app.h.update(|s, _| s.git_review_refresh());
    app.pump();
    app.wait_until("a clean review", |app| {
        app.state().git.review.as_ref().is_some_and(|review| review.summary.file_count == 0)
    });
    let commit = app.h.by_key(REVIEW_COMMIT_KEY).expect("the Commit button");
    assert!(
        app.has_state(commit.info.role, commit.name().unwrap_or_default(), "disabled"),
        "a clean tree disables Commit"
    );

    app.h.update(|s, _| s.git_refresh_capability());
    app.wait_until("the push state", |app| !app.state().git_reading_push_state());
    let capability = app.state().git.capability.clone().expect("push state");
    assert!(!capability.allowed);
    assert!(capability.reason.unwrap_or_default().contains("Add a Git remote"));
    app.h.update(|s, tx| s.git_open_push(tx));
    app.wait_until("why it cannot push", |app| {
        app.state().live_toasts().iter().any(|toast| toast.contains("Add a Git remote"))
    });
    assert!(!app.state().git.push_dialog.open, "an unavailable push does not open the dialog");
}

/// A fresh profile launches with neither git dialog mounted (React renders `GitCommitDialog` /
/// `GitPushDialog` only while open): nothing covers onboarding or the chat, and once the
/// Commit dialog is opened from Review, Escape and Cancel close it and remove it from the tree.
#[test]
fn a_fresh_profile_launches_without_git_dialogs_and_escape_or_cancel_closes_them() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.pump();
    for key in [COMMIT_DIALOG_KEY, PUSH_DIALOG_KEY] {
        assert!(app.h.by_key(key).is_none(), "{key} is mounted at launch");
    }
    assert!(app.role("dialog", "Commit changes").is_none(), "the Commit dialog shows at launch");
    assert!(app.role("dialog", "Push branch").is_none(), "the Push dialog shows at launch");
    assert!(!app.state().git.commit_dialog.open && !app.state().git.push_dialog.open);

    // Onboarding takes clicks: a closed dialog above it would swallow them and time out here.
    let ws = app.workspace_dir().to_path_buf();
    fixture_workspace(&ws);
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.refresh_workspace_git_probe();
        s.sync();
    });
    app.pump();
    assert!(app.h.by_key(COMMIT_DIALOG_KEY).is_none(), "the Commit dialog shows after onboarding");
    open_review(&mut app);

    app.click_key(REVIEW_COMMIT_KEY);
    assert!(app.state().git.commit_dialog.open);
    assert!(app.role("dialog", "Commit changes").is_some(), "the Commit dialog opens");
    app.press("Escape");
    app.wait_until("Escape to close the Commit dialog", |app| {
        !app.state().git.commit_dialog.open && app.h.by_key(COMMIT_DIALOG_KEY).is_none()
    });

    app.click_key(REVIEW_COMMIT_KEY);
    assert!(app.role("dialog", "Commit changes").is_some(), "the Commit dialog reopens");
    app.click_key("git-commit-cancel");
    app.wait_until("Cancel to close the Commit dialog", |app| {
        !app.state().git.commit_dialog.open && app.h.by_key(COMMIT_DIALOG_KEY).is_none()
    });
    assert!(app.h.by_key(PUSH_DIALOG_KEY).is_none(), "the Push dialog never mounted");
}

/// Radix portals the Commit dialog (z-50) to the body, above the floating Environment panel (which
/// has no z-index of its own). The dialog's Commit button sits where the panel is drawn, so it
/// must paint over the panel and take the pointer there.
#[test]
fn the_commit_dialog_paints_above_the_floating_environment_panel() {
    let mut app = launched();
    app.resize((1280.0, 800.0));
    open_review(&mut app);
    let cw = app.state().environment_container_width();
    assert!(!app.state().environment_ui.is_docked(cw), "the panel floats over the chat at this width");
    // The modal hides the page from the accessibility tree, so read the panel's bounds first.
    let p =
        app.h.by_key(aiden_desktop::environment_ui::ENVIRONMENT_PANEL_KEY).expect("the Environment panel").info.rect;

    app.click_key(REVIEW_COMMIT_KEY);
    app.wait_until("the Commit dialog", |a| a.h.by_key(COMMIT_DIALOG_KEY).is_some());
    app.fill(COMMIT_MESSAGE_KEY, "Above the panel");
    for _ in 0..60 {
        app.pump();
    }
    let confirm = app.h.by_key(COMMIT_CONFIRM_KEY).expect("the Commit button");
    let c = confirm.info.rect;
    assert!(c[0] + c[2] / 2.0 > p[0], "the fixture places the Commit button over the panel: {c:?} vs {p:?}");
    assert!(app.hittable(&confirm), "the Commit button takes the pointer over the Environment panel");
    // Paint: the enabled Commit button's accent fill is what shows left of its label, not the panel.
    let png = app.root().join("commit-over-panel.png");
    drop(app.h.snap_to(&png));
    let img = image::open(&png).expect("the snapshot").to_rgba8();
    let scale = img.width() as f32 / 1280.0;
    let (x, y) = (((c[0] + 6.0) * scale) as u32, ((c[1] + c[3] / 2.0) * scale) as u32);
    assert!(c[0] + 6.0 > p[0], "that point is over the panel too: {c:?} vs {p:?}");
    let [r, g, b, _] = img.get_pixel(x, y).0;
    // The light accent fill is blue (dimmed while the button is disabled); the panel is white.
    assert!(
        b > r + 60 && b > g + 30,
        "the Commit button paints over the panel: pixel ({r},{g},{b}) at ({x},{y}) is not the accent fill"
    );
}

/// NOTE S-final3. Rust-only (TS awaits `gitApi.commit` in the renderer, so the window never
/// blocks): a commit whose pre-commit hook takes two seconds runs off the UI thread. Frames keep
/// drawing with "Committing…" shown, dismissal stays locked, and the commit lands afterwards.
#[test]
fn a_slow_commit_hook_runs_off_the_ui_thread_and_the_window_stays_responsive() {
    let mut app = launched();
    let ws = app.workspace_dir().to_path_buf();
    let hook = ws.join(".git").join("hooks").join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nsleep 2\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    open_review(&mut app);
    app.click_key(REVIEW_COMMIT_KEY);
    app.fill(COMMIT_MESSAGE_KEY, "Slow hook commit");

    // Wall-clock on purpose: the click must return while the real hook process still sleeps.
    #[allow(clippy::disallowed_methods, reason = "measures that the UI thread did not wait on a real 2 s hook")]
    let started = std::time::Instant::now();
    app.h.click(COMMIT_CONFIRM_KEY);
    for _ in 0..10 {
        app.pump();
    }
    assert!(started.elapsed() < std::time::Duration::from_millis(1_500), "the click returned while the hook ran");
    assert!(app.state().environment_ui.git_busy, "the commit is still running");
    assert!(app.h.by_label("Committing\u{2026}").is_some(), "the button reports progress");
    // `dismissDisabled={busy}`: Escape leaves the dialog open while the hook runs.
    app.press("Escape");
    app.pump();
    assert!(app.state().git.commit_dialog.open, "dismissal stays locked while committing");

    app.wait_until("the slow commit to land", |app| {
        !app.state().git.commit_dialog.open && !app.state().environment_ui.git_busy
    });
    assert!(started.elapsed() >= std::time::Duration::from_secs(2), "the hook ran to completion");
    assert_eq!(git(&ws, &["log", "-1", "--format=%s"]).trim(), "Slow hook commit");
}

/// A chat whose branch was just pushed to a bare repository: the dialog says "Pushed".
fn pushed_from_a_chat() -> (AppHarness, std::path::PathBuf) {
    use aiden_desktop::git_review_ui::{PUSH_AND_CREATE_KEY, PUSHED_STATUS_KEY};
    let mut app = launched();
    let remote = app.root().join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    assert!(
        Command::new("git").arg("-C").arg(&remote).args(["init", "--bare", "-b", "main"]).status().unwrap().success()
    );
    let ws = app.workspace_dir().to_path_buf();
    git(&ws, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&ws, &["add", "-A"]);
    git(&ws, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "Ready to push"]);

    app.send("Push this branch");
    app.wait_until("the reply", |a| a.has_text_containing(aiden_e2e::E2E_ASSISTANT_RESPONSE));
    assert!(app.state().open_chat_id().is_some(), "a chat is open");
    open_review_panel(&mut app);
    app.h.update(|s, _| s.git_refresh_capability());
    app.pump();
    app.wait_until("an allowed push", |app| {
        app.state().git.capability.as_ref().is_some_and(|capability| capability.allowed)
    });
    app.click_key(REVIEW_PUSH_KEY);
    app.wait_until("Push & create pull request, which a chat offers", |app| {
        app.h.by_key(PUSH_AND_CREATE_KEY).is_some()
    });
    app.h.click(PUSH_CONFIRM_KEY);
    app.pump();
    app.wait_until("the Pushed state", |app| app.h.by_key(PUSHED_STATUS_KEY).is_some());
    (app, remote)
}

/// NOTE S-final3. `git-push-dialog.tsx` from a chat: the dialog stays open as "Pushed", says what
/// was pushed, and explains that a non-GitHub destination cannot be matched to a pull request.
/// Close dismisses it. (A push without an open chat closes the dialog, as above.)
#[test]
fn a_push_from_a_chat_keeps_the_dialog_open_as_pushed() {
    use aiden_desktop::git_review_ui::PUSHED_NONE_KEY;
    let (mut app, remote) = pushed_from_a_chat();
    let ws = app.workspace_dir().to_path_buf();

    assert!(app.state().git.push_dialog.open, "the dialog stays open after a push from a chat");
    assert!(app.role("dialog", "Pushed").is_some(), "the dialog is titled Pushed");
    assert!(app.has_text_containing("Pushed main to origin/main."));
    assert!(app.h.by_key(PUSHED_NONE_KEY).is_some());
    assert!(
        app.has_text_containing("cannot be identified for GitHub pull requests"),
        "a local remote cannot be matched to a GitHub pull request"
    );
    assert!(app.h.by_key(PUSH_CONFIRM_KEY).is_none(), "Push is hidden once pushed");
    let head = git(&ws, &["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(git(&remote, &["rev-parse", "refs/heads/main"]).trim(), head);
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        for _ in 0..60 {
            app.pump();
        }
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join("push-dialog-pushed.png")));
    }

    app.click_key("git-push-cancel");
    app.wait_until("Close to dismiss the Pushed dialog", |app| {
        !app.state().git.push_dialog.open && app.state().git.pushed.is_none()
    });
}

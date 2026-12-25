//! Review → Compare (`CompareBranchPanel`).

use super::*;

/// `feature` one commit ahead of `main`, whose own copy was fetched as `origin/main`; `spare`
/// points at `feature`.
fn feature_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    commit_file(dir, "base.txt", "base\n");
    git(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(dir, &["checkout", "-q", "-b", "feature"]);
    commit_file(dir, "feature.txt", "from the feature\n");
    git(dir, &["branch", "spare"]);
}

fn compared(app: &AppHarness) -> bool {
    app.starting_with("text", "↑").is_some() || app.has_text_containing("↑")
}

/// The panel suggests a branch, lists `main` and the fetched branches beside the local ones,
/// and leaves the current branch out.
#[test]
fn compare_suggests_a_target_and_offers_main_and_fetched_branches() {
    let mut app = launch(feature_repo);
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("the suggested comparison", compared);
    assert!(app.has_text("feature"), "the current branch is named");
    assert!(app.has_text("Compared from merge base · no fetch"));

    app.click_role("combobox", "Comparison branch");
    app.wait_until("the branches", |a| a.role("option", "main").is_some());
    assert!(app.role("option", "spare").is_some());
    assert!(app.role("option", "Last fetched · origin/main").is_some());
    assert!(app.role("option", "feature").is_none(), "a branch is not compared with itself");

    app.click_role("option", "main");
    app.wait_until("the comparison with main", |a| listed_files(a) == ["feature.txt"]);
    app.wait_until("the first file's diff", |a| diff_text(a).contains("+from the feature"));
    app.click_role("combobox", "Comparison branch");
    app.click_role("option", "Last fetched · origin/main");
    app.wait_until("the comparison with the fetched branch", |a| listed_files(a) == ["feature.txt"]);
}

/// A repository with a remote compares against the remote's default branch or the upstream.
#[test]
fn compare_prefers_the_upstream_branch() {
    let mut app = launch(|dir| {
        feature_repo(dir);
        git(dir, &["remote", "add", "origin", &dir.with_file_name("none.git").to_string_lossy()]);
        git(dir, &["update-ref", "refs/remotes/origin/feature", "main"]);
        git(dir, &["config", "branch.feature.remote", "origin"]);
        git(dir, &["config", "branch.feature.merge", "refs/heads/feature"]);
    });
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("the upstream as the suggestion", |a| a.has_text("Last fetched · origin/feature"));
    app.wait_until("its comparison", |a| listed_files(a) == ["feature.txt"]);
}

/// Two names for one commit are identical, and new commits show after a refresh.
#[test]
fn identical_branches_say_so_and_a_refresh_reads_new_commits() {
    let mut app = launch(feature_repo);
    let dir = app.workspace_dir().to_path_buf();
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("a comparison", compared);
    app.click_role("combobox", "Comparison branch");
    app.click_role("option", "spare");
    app.wait_until("identical branches", |a| a.has_text("Branches are identical"));
    assert!(app.has_text("Both references point to the same history."));

    commit_file(&dir, "later.txt", "later\n");
    app.click_button("Refresh branch comparison");
    app.wait_until("the new commit", |a| listed_files(a) == ["later.txt"]);
}

/// The newest other branch is suggested. A comparison that fails says why and can be tried again.
#[test]
fn a_failed_comparison_offers_try_again() {
    let mut app = launch(|dir| {
        feature_repo(dir);
        git(dir, &["checkout", "-q", "--orphan", "island"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "Unrelated"]);
        git(dir, &["checkout", "-q", "feature"]);
    });
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("the failure", |a| a.has_text("Comparison unavailable"));
    assert!(app.button("Try again").is_some());

    let dir = app.workspace_dir().to_path_buf();
    git(&dir, &["branch", "-f", "island", "main"]);
    app.click_button("Try again");
    app.wait_until("the comparison", |a| listed_files(a) == ["feature.txt"]);
}

/// With one branch there is nothing to compare, and a folder without Git says so.
#[test]
fn a_repository_with_one_branch_has_nothing_to_compare() {
    let mut app = launch(|dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        commit_file(dir, "base.txt", "base\n");
    });
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("the empty state", |a| a.has_text("No branch to compare"));
    assert!(app.is_disabled("combobox", "Comparison branch"));

    let mut app = launch(|_| {});
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("the folder without Git", |a| a.has_text("Not a Git workspace"));
}

/// The diff of a compared file is read beside the window: a choice returns at once, shows that it
/// loads, and an answer for a file no longer chosen never lands.
#[test]
fn a_compared_files_diff_loads_beside_the_window() {
    let mut app = launch(|dir| {
        feature_repo(dir);
        commit_file(dir, "second.txt", "from the second\n");
    });
    open_review(&mut app, ReviewSubtab::Compare);
    app.click_role("combobox", "Comparison branch");
    app.click_role("option", "main");
    app.wait_until("the first diff", |a| diff_text(a).contains("+from the feature"));

    let mut waiting = false;
    app.h.update(|s, _| {
        s.git_review_select("second.txt");
        waiting = s.git.diff.is_none() && s.git.diff_error.is_none();
    });
    assert!(waiting, "the choice waited for Git");
    app.wait_until("the second diff", |a| diff_text(a).contains("+from the second"));

    app.h.update(|s, _| {
        s.git_review_select("feature.txt");
        s.git_review_select("second.txt");
        s.git_review_select("feature.txt");
    });
    app.wait_until("the last choice", |a| a.state().git.diff.is_some());
    assert!(diff_text(&app).contains("+from the feature"));
    app.try_wait_until(300, &|a| diff_text(a).contains("+from the second"));
    assert!(diff_text(&app).contains("+from the feature"), "an older choice landed");
}

/// Commits show without Refresh once Git says it changed.
#[test]
fn a_comparison_follows_git_changes() {
    let mut app = launch(feature_repo);
    open_review(&mut app, ReviewSubtab::Compare);
    app.click_role("combobox", "Comparison branch");
    app.click_role("option", "main");
    app.wait_until("the comparison", |a| listed_files(a) == ["feature.txt"]);
    commit_file(app.workspace_dir(), "later.txt", "later\n");
    app.with_app(|s| {
        let workspace = s.top_bar_workspace_entry().expect("the workspace").id.clone();
        s.git_changed(&workspace);
    });
    app.wait_until("the new commit", |a| listed_files(a) == ["feature.txt", "later.txt"]);
}

/// A refresh that fails keeps the last branches and files, and says they are old.
#[test]
fn a_failed_refresh_keeps_the_last_comparison() {
    let mut app = launch(feature_repo);
    let dir = app.workspace_dir().to_path_buf();
    open_review(&mut app, ReviewSubtab::Compare);
    app.click_role("combobox", "Comparison branch");
    app.click_role("option", "main");
    app.wait_until("the comparison", |a| listed_files(a) == ["feature.txt"]);

    // `main` is another history now: there is no common commit to compare from.
    git(&dir, &["checkout", "-q", "--orphan", "island"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "Unrelated"]);
    git(&dir, &["branch", "-f", "main", "island"]);
    git(&dir, &["checkout", "-q", "feature"]);
    app.click_button("Refresh branch comparison");
    app.wait_until("the warning", |a| a.has_text("Refresh failed. Showing the last comparison snapshot."));
    assert_eq!(listed_files(&app), ["feature.txt"]);
    assert!(!app.has_text("Branch refresh failed. Showing the last local branch list."));

    // Git cannot list the branches at all. The service keeps a list for a second, and the app reads
    // one by itself now and then, so the wait comes after the break.
    std::fs::write(dir.join(".git/packed-refs"), "not a ref\n").expect("break the refs");
    app.advance_clock(1_500);
    app.click_button("Refresh branch comparison");
    app.wait_until("the branch warning", |a| a.has_text("Branch refresh failed. Showing the last local branch list."));
    assert_eq!(listed_files(&app), ["feature.txt"]);
}

/// Histories can differ while the files do not.
#[test]
fn a_comparison_without_file_changes_says_so() {
    let mut app = launch(|dir| {
        git(dir, &["init", "-q", "-b", "main"]);
        commit_file(dir, "base.txt", "base\n");
        git(dir, &["checkout", "-q", "-b", "feature"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "Nothing"]);
    });
    open_review(&mut app, ReviewSubtab::Compare);
    app.wait_until("the note", |a| a.has_text("No file differences"));
}

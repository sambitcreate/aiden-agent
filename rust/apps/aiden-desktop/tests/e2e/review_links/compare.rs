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

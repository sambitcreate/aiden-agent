//! port-of: renderer/components/environment-overview.test.tsx
//!
//! The rows inside Quick View's Environment and Changes cards. The TS cases stub the Git and
//! GitHub channels; these read real repositories and an in-process fake GitHub.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aiden_core::{Clock as _, OpenRequest};
use aiden_desktop::core::external_editors::{EditorLaunch, ResolvedExternalEditor};
use aiden_desktop::environment_ui::{
    EnvironmentTab, QV_ROW_BRANCH_KEY, QV_ROW_CHANGES_KEY, QV_ROW_COMPARE_KEY, QV_ROW_FILES_KEY, ReviewSubtab,
};
use aiden_desktop::quick_view::{
    QUICK_VIEW_CHANGES_NOTE_KEY, QUICK_VIEW_GIT_ACTION_KEY, QUICK_VIEW_OPEN_FOLDER_KEY, QUICK_VIEW_PULL_REQUEST_KEY,
    QUICK_VIEW_TOGGLE_KEY, QV_ROW_OPEN_EDITOR_KEY, QuickViewSectionId,
};
use aiden_e2e::{AppHarness, Options};
use aiden_github::chat_pull_requests::{ChatPullRequestState, ChatPullRequestView};
use aiden_github::credentials::{
    GitHubCredential, GitHubCredentialProvider, GitHubCredentialResult, GitHubCredentialSourceKind,
};
use aiden_github::fake_server::{FakeGitHub, FakePullRequest};

const PR_URL: &str = "https://github.com/example/aiden/pull/42";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// The workspace "atlas", prepared by `prepare` before the app first reads its folder.
fn launch(options: Options, prepare: impl FnOnce(&Path)) -> AppHarness {
    let mut app = AppHarness::launch(Options { viewport: (1400.0, 900.0), ..options.with_workspace("atlas") });
    prepare(app.workspace_dir());
    app.finish_lm_studio_onboarding();
    app
}

/// A clean repository on `feature/x` with two committed files.
fn clean_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "feature/x"]);
    std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").expect("write a.txt");
    std::fs::write(dir.join("b.txt"), "kept\n").expect("write b.txt");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "Fixture"]);
}

/// Pushes the branch to a bare remote beside the workspace.
fn push_upstream(dir: &Path) {
    let remote = dir.parent().expect("the profile root").join("overview-remote.git");
    git(dir, &["init", "-q", "--bare", &remote.to_string_lossy()]);
    git(dir, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(dir, &["push", "-q", "-u", "origin", "feature/x"]);
}

/// Two changed files: +12 −3.
fn edit_files(dir: &Path) {
    let ten: String = (1..=10).map(|n| format!("line {n}\n")).collect();
    std::fs::write(dir.join("a.txt"), ten).expect("edit a.txt");
    std::fs::write(dir.join("b.txt"), "kept\nmore\nlines\n").expect("edit b.txt");
}

fn open_quick_view(app: &mut AppHarness, card: QuickViewSectionId) {
    if !app.state().environment_ui.quick_view_open {
        app.click_key(QUICK_VIEW_TOGGLE_KEY);
    }
    let header = card.header_key();
    app.wait_until("the card", |a| a.h.by_key(&header).is_some());
    if !app.state().quick_view.layout.is_expanded(card) {
        app.click_key(&header);
    }
    app.pump();
}

fn shows(app: &AppHarness, card: QuickViewSectionId) -> bool {
    app.h.by_key(&card.section_key()).is_some()
}

fn name_of(app: &AppHarness, key: &str) -> String {
    app.h.by_key(key).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

/// The text drawn inside `key`.
fn text_of(app: &AppHarness, key: &str) -> String {
    let path = app.h.by_key(key).unwrap_or_else(|| panic!("{key} is shown")).info.path;
    let inside = format!("{path}/");
    app.h.elements().into_iter().filter(|e| e.path.starts_with(&inside)).filter_map(|e| e.text).collect()
}

fn header_summary(app: &AppHarness, card: QuickViewSectionId) -> String {
    app.h.by_key(&card.header_key()).and_then(|n| n.info.description).unwrap_or_default()
}

fn buttons_starting(app: &AppHarness, prefix: &str) -> usize {
    app.all("button").iter().filter(|n| n.name().is_some_and(|name| name.starts_with(prefix))).count()
}

struct TestCredentials;

impl GitHubCredentialProvider for TestCredentials {
    fn resolve(&self, host: &str) -> GitHubCredentialResult {
        GitHubCredentialResult::Ok(GitHubCredential {
            host: host.to_owned(),
            token: "e2e-token".into(),
            fingerprint: format!("{host}:e2e"),
            source: GitHubCredentialSourceKind::Gh,
        })
    }
    fn invalidate(&self, _host: &str, _fingerprint: Option<&str>) {}
}

/// Serves `example/aiden` from an in-process GitHub, with PR 42 on `feature/x` when `open`.
fn serve_github(app: &mut AppHarness, open: bool) -> Arc<FakeGitHub> {
    let now = app.clock.now_ms();
    let pull = FakePullRequest {
        repository: "example/aiden".into(),
        number: 42,
        title: "Quick View cards".into(),
        state: "OPEN".into(),
        is_draft: false,
        head_ref_name: "feature/x".into(),
        base_ref_name: "main".into(),
        head_ref_oid: "0123456789abcdef0123456789abcdef01234567".into(),
        head_owner: "example".into(),
        checks: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    let pulls = if open { vec![pull] } else { Vec::new() };
    let github = FakeGitHub::new("github.com", vec!["example/aiden".into()], pulls, Some(app.clock.clone()));
    let transport = github.clone();
    app.h.update(move |s, _| s.services.github.rebind_for_test(Arc::new(TestCredentials), transport));
    github
}

fn github_repo(dir: &Path) {
    clean_repo(dir);
    git(dir, &["remote", "add", "origin", "https://github.com/example/aiden.git"]);
}

fn pr_view(title: Option<&str>, state: ChatPullRequestState) -> ChatPullRequestView {
    let mut view = serde_json::json!({
        "host": "github.com", "repository": "example/aiden", "number": 42, "url": PR_URL,
        "linked": true, "isDraft": false, "headBranch": "feature/x",
        "state": serde_json::to_value(state).expect("a state"),
    });
    if let Some(title) = title {
        view["title"] = title.into();
    }
    serde_json::from_value(view).expect("a pull request view")
}

fn editor(id: &str, label: &str) -> ResolvedExternalEditor {
    ResolvedExternalEditor {
        id: id.to_owned(),
        label: label.to_owned(),
        app_path: PathBuf::from(format!("/Applications/{label}.app")),
        launch: EditorLaunch::Bundle { bundle_id: format!("test.{id}") },
    }
}

/// Moves the workspace entry's folder, as a workspace saved elsewhere would have it.
fn place_folder(app: &mut AppHarness, folder: &str) {
    app.with_app(|s| {
        let entry = s.workspaces.iter_mut().find(|w| !w.no_workspace).expect("the workspace");
        entry.folder_path = Some(folder.to_owned());
    });
    app.h.rt.frame(0.0);
}

/// ts: Changes rows show line totals, commit/push and compare for a repository
#[test]
fn changes_rows_show_line_totals_commit_push_and_compare_for_a_repository() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        push_upstream(dir);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "Ahead"]);
        edit_files(dir);
    });
    open_quick_view(&mut app, QuickViewSectionId::Changes);
    app.wait_until("the line totals", |a| {
        name_of(a, QV_ROW_CHANGES_KEY).contains("Changes, 2 files, 12 known additions, 3 known deletions")
    });
    let commit = name_of(&app, QUICK_VIEW_GIT_ACTION_KEY);
    assert!(commit.contains("Commit or push, 2 changed files, 1 commits ahead"), "{commit}");
    assert!(name_of(&app, QV_ROW_COMPARE_KEY).starts_with("Compare branch"));
}

/// ts: Changes rows render nothing outside a Git repository
#[test]
fn changes_rows_render_nothing_outside_a_git_repository() {
    let mut app = launch(Options::default(), |_| {});
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    app.advance_clock(1_500);
    for key in [QV_ROW_CHANGES_KEY, QUICK_VIEW_GIT_ACTION_KEY, QV_ROW_COMPARE_KEY, QUICK_VIEW_PULL_REQUEST_KEY] {
        assert!(app.h.by_key(key).is_none(), "{key}");
    }
}

/// ts: Changes and Compare rows open the matching review mode
#[test]
fn changes_and_compare_rows_open_the_matching_review_mode() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        edit_files(dir);
    });
    for (key, mode) in [(QV_ROW_CHANGES_KEY, ReviewSubtab::Changes), (QV_ROW_COMPARE_KEY, ReviewSubtab::Compare)] {
        open_quick_view(&mut app, QuickViewSectionId::Changes);
        app.click_key(key);
        assert!(app.state().environment_ui.tools_open, "{key}");
        assert_eq!(app.state().environment_ui.active_tab, EnvironmentTab::Review, "{key}");
        assert_eq!(app.state().environment_ui.review_subtab, mode, "{key}");
    }
}

/// ts: the Pull request row appears once the chat has a PR and opens it on GitHub
#[test]
fn the_pull_request_row_appears_once_the_chat_has_a_pr_and_opens_it_on_github() {
    let mut app = launch(Options::default(), github_repo);
    let github = serve_github(&mut app, true);
    app.with_app(|s| {
        s.apply_browser_defaults(|d| d.link_opening = aiden_browser::link_routing::BrowserLinkOpening::External)
    });
    app.send("Look at my branch");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    // A clean tree: the pull request alone brings the card.
    open_quick_view(&mut app, QuickViewSectionId::Changes);
    app.wait_until("the pull request row", |a| a.button("Pull request #42, Open. Opens on GitHub").is_some());
    assert!(text_of(&app, QUICK_VIEW_PULL_REQUEST_KEY).contains("#42 Quick View cards"));
    assert!(github.served_count() > 0, "the chat's pull request came from the fake GitHub");
    app.click_key(QUICK_VIEW_PULL_REQUEST_KEY);
    app.wait_until("the pull request opens", |a| !a.opener.requests().is_empty());
    assert_eq!(app.opener.requests(), vec![OpenRequest::Url(PR_URL.to_owned())]);
}

/// ts: a merged PR without a title, or with an empty one, is named by its branch
#[test]
fn a_merged_pr_without_a_title_or_with_an_empty_one_is_named_by_its_branch() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        edit_files(dir);
    });
    app.send("A chat with a merged pull request");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    open_quick_view(&mut app, QuickViewSectionId::Changes);
    for title in [None, Some("")] {
        app.with_app(|s| s.github_pr.current = Some(pr_view(title, ChatPullRequestState::Merged)));
        app.pump();
        assert!(app.button("Pull request #42, Merged. Opens on GitHub").is_some(), "title {title:?}");
        assert!(text_of(&app, QUICK_VIEW_PULL_REQUEST_KEY).contains("#42 feature/x"), "title {title:?}");
    }
}

/// ts: no Pull request row until the chat has a PR, and never one without a chat
#[test]
fn no_pull_request_row_until_the_chat_has_a_pr_and_never_one_without_a_chat() {
    let mut app = launch(Options::default(), |dir| {
        github_repo(dir);
        edit_files(dir);
    });
    let github = serve_github(&mut app, true);
    open_quick_view(&mut app, QuickViewSectionId::Changes);
    app.advance_clock(1_500);
    assert!(app.h.by_key(QV_ROW_COMPARE_KEY).is_some());
    assert_eq!(github.served_count(), 0, "without a chat nothing asks GitHub");
    assert!(app.h.by_key(QUICK_VIEW_PULL_REQUEST_KEY).is_none());

    let github = serve_github(&mut app, false);
    app.send("A chat without a pull request");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.wait_until("GitHub is asked", |_| github.served_count() > 0);
    app.advance_clock(1_500);
    assert!(app.h.by_key(QV_ROW_COMPARE_KEY).is_some());
    assert!(app.h.by_key(QUICK_VIEW_PULL_REQUEST_KEY).is_none());
}

/// ts: a closed Quick View does not ask for the chat's pull request
#[test]
fn a_closed_quick_view_does_not_ask_for_the_chat_s_pull_request() {
    let mut app = launch(Options::default(), github_repo);
    let github = serve_github(&mut app, true);
    app.send("Keep Quick View closed");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    // The composer's own chip reads the pull request once per chat; a closed Quick View adds nothing.
    app.wait_until("the composer's read", |a| a.state().github_pr.current.is_some());
    let served = github.served_count();
    app.advance_clock(5_000);
    assert_eq!(github.served_count(), served);
    assert!(!app.state().quick_view.has_pull_request, "a closed Quick View takes no pull request");
}

/// ts: a blocked mutation disables Commit or push and explains why
#[test]
fn a_blocked_mutation_disables_commit_or_push_and_explains_why() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        edit_files(dir);
    });
    let prompt = "Keep working while I look at Git";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue the reply");
    app.send(prompt);
    reply.push("Working on it.");
    app.wait_until("the running answer", |a| a.has_text_containing("Working on it."));
    open_quick_view(&mut app, QuickViewSectionId::Changes);
    let name = name_of(&app, QUICK_VIEW_GIT_ACTION_KEY);
    assert!(name.starts_with("Commit or push"));
    assert!(app.is_disabled("button", &name));
    let note = app.h.by_key(QUICK_VIEW_CHANGES_NOTE_KEY).expect("the reason").info;
    assert_eq!(note.role, "status");
    assert_eq!(note.text.as_deref(), Some("Stop the current response before changing Git state."));

    reply.finish(false);
    app.wait_until("Commit or push is free again", |a| {
        a.state().turns.live.is_empty() && !a.is_disabled("button", &name_of(a, QUICK_VIEW_GIT_ACTION_KEY))
    });
    assert!(app.h.by_key(QUICK_VIEW_CHANGES_NOTE_KEY).is_none());
}

/// ts: Environment rows show the local runtime and the current branch
#[test]
fn environment_rows_show_the_local_runtime_and_the_current_branch() {
    let mut app = launch(Options::default(), clean_repo);
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    assert!(app.has_text("Local"));
    assert!(app.has_text("Runs on this device"));
    assert!(name_of(&app, QV_ROW_BRANCH_KEY).starts_with("Branch feature/x"));
}

/// ts: Environment rows describe a managed worktree and a folder outside Git
#[test]
fn environment_rows_describe_a_managed_worktree_and_a_folder_outside_git() {
    let mut app = launch(Options::default(), |_| {});
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    app.with_app(|s| {
        s.workspaces.iter_mut().find(|w| !w.no_workspace).expect("the workspace").managed_worktree = true;
    });
    app.h.rt.frame(0.0);
    assert!(app.has_text("Isolated worktree"));
    assert!(app.has_text("Not a Git repository"));
    assert_eq!(buttons_starting(&app, "Branch "), 0);
}

/// ts: the Changes summary reports line totals, a clean tree, or nothing outside Git
#[test]
fn the_changes_summary_reports_line_totals_a_clean_tree_or_nothing_outside_git() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        edit_files(dir);
    });
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("the totals", |a| {
        header_summary(a, QuickViewSectionId::Changes).contains("2 files, 12 known additions, 3 known deletions")
    });

    // Clean, with a pull request to keep the card.
    let mut app = launch(Options::default(), clean_repo);
    app.send("A clean tree");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.with_app(|s| s.github_pr.current = Some(pr_view(Some("Clean"), ChatPullRequestState::Open)));
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("a clean tree", |a| header_summary(a, QuickViewSectionId::Changes).to_lowercase().contains("clean"));

    let mut app = launch(Options::default(), |_| {});
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.advance_clock(1_500);
    assert!(!shows(&app, QuickViewSectionId::Changes));
    assert_eq!(header_summary(&app, QuickViewSectionId::Changes), "");
}

/// ts: the Changes card shows for working changes, unpushed commits, or the chat's PR, never for a clean repo
#[test]
fn the_changes_card_shows_for_working_changes_unpushed_commits_or_the_chat_s_pr_never_for_a_clean_repo() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        push_upstream(dir);
    });
    let dir = app.workspace_dir().to_path_buf();
    app.send("Watch my changes");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    let expect = |app: &mut AppHarness, what: &str, shown: bool| {
        app.advance_clock(1_500);
        app.wait_until(what, |a| shows(a, QuickViewSectionId::Changes) == shown);
        app.advance_clock(1_500);
        assert_eq!(shows(app, QuickViewSectionId::Changes), shown, "{what}");
    };
    expect(&mut app, "a clean repository", false);
    edit_files(&dir);
    expect(&mut app, "working changes", true);
    git(&dir, &["commit", "-q", "-am", "Edits"]);
    expect(&mut app, "an unpushed commit", true);
    git(&dir, &["push", "-q"]);
    expect(&mut app, "a pushed branch", false);
    app.with_app(|s| s.github_pr.current = Some(pr_view(Some("Edits"), ChatPullRequestState::Open)));
    expect(&mut app, "the chat's pull request", true);
    // Outside Git even a pull request brings no card.
    std::fs::rename(dir.join(".git"), dir.join("not-git")).expect("leave Git");
    expect(&mut app, "a folder outside Git", false);
}

/// ts: an inactive Changes visibility check asks Git nothing
#[test]
fn an_inactive_changes_visibility_check_asks_git_nothing() {
    let mut app = launch(Options::default(), |dir| {
        clean_repo(dir);
        edit_files(dir);
    });
    app.advance_clock(5_000);
    assert!(!app.state().environment_ui.quick_view_open);
    let quick_view = &app.state().quick_view;
    assert!(!quick_view.git_repo && quick_view.git_branch.is_none(), "a closed Quick View reads no Git status");
    assert!(!quick_view.visible_sections(false).contains(&QuickViewSectionId::Changes));
}

/// ts: the Environment summary names the branch, or Local outside Git
#[test]
fn the_environment_summary_names_the_branch_or_local_outside_git() {
    let mut app = launch(Options::default(), clean_repo);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert_eq!(header_summary(&app, QuickViewSectionId::Environment), "feature/x");

    let mut app = launch(Options::default(), |_| {});
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert_eq!(header_summary(&app, QuickViewSectionId::Environment), "Local");

    app.choose_folderless_workspace("No folder here");
    app.wait_until("no Environment card without a folder", |a| !shows(a, QuickViewSectionId::Environment));
}

/// ts: Quick View explains a missing folder or disabled file access, and nothing otherwise
#[test]
fn quick_view_explains_a_missing_folder_or_disabled_file_access_and_nothing_otherwise() {
    let mut app = launch(Options::default(), |_| {});
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert!(app.h.by_key("quick-view-unavailable").is_none());
    app.choose_folderless_workspace("No folder here");
    app.wait_until("the missing folder", |a| a.has_text("No workspace folder"));

    let mut app = launch(Options::default().with_workspace_permission("none"), |_| {});
    app.with_app(|s| s.environment_ui.quick_view_open = true);
    app.wait_until("file access is off", |a| a.has_text("File access is off"));
}

/// ts: the folder row browses files and offers the preferred editor
#[test]
fn the_folder_row_browses_files_and_offers_the_preferred_editor() {
    let mut app = launch(Options::default(), |_| {});
    app.set_external_editors(vec![editor("vscode", "VS Code")]);
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    let dir = app.workspace_dir().to_path_buf();
    let browse = app.button("Browse files in atlas").expect("the folder row");
    assert_eq!(browse.info.help.as_deref(), Some(&*dir.to_string_lossy()));
    // Show in Finder lives in the Environment card header, not on the row.
    assert_eq!(buttons_starting(&app, "Show atlas in "), 1);
    assert_ne!(app.starting_with("button", "Show atlas in ").expect("the header button").key(), QV_ROW_FILES_KEY);
    app.click_button("Open in VS Code");
    assert_eq!(app.opened_editors(), vec![("vscode".to_owned(), dir)]);
    app.click_button("Browse files in atlas");
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(app.state().environment_ui.active_tab, EnvironmentTab::Files);

    // The parent folder follows the name, with the home folder shortened to ~.
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    place_folder(&mut app, "/Users/test/atlas");
    assert_eq!(text_of(&app, QV_ROW_FILES_KEY), "atlas \u{b7} ~");
}

/// ts: the folder row shows a nested parent folder relative to home
#[test]
fn the_folder_row_shows_a_nested_parent_folder_relative_to_home() {
    let mut app = launch(Options::default(), |_| {});
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    place_folder(&mut app, "/home/test/code/atlas");
    assert_eq!(text_of(&app, QV_ROW_FILES_KEY), "atlas \u{b7} ~/code");
}

/// ts: the folder row hides the editor action when no editor is installed
#[test]
fn the_folder_row_hides_the_editor_action_when_no_editor_is_installed() {
    let mut app = launch(Options::default(), |_| {});
    app.set_external_editors(Vec::new());
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    assert!(app.button("Browse files in atlas").is_some());
    assert!(app.h.by_key(QV_ROW_OPEN_EDITOR_KEY).is_none());
    assert_eq!(buttons_starting(&app, "Open in "), 0);
}

/// ts: the folder row leaves editor discovery failures to the toolbar picker
#[test]
fn the_folder_row_leaves_editor_discovery_failures_to_the_toolbar_picker() {
    // Discovery that cannot read the machine's apps answers with no editors, through the same event.
    let mut app = launch(Options::default(), |_| {});
    app.wait_for_toasts_to_clear();
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    let ui = app.state().services.ui.clone();
    ui.send(aiden_desktop::app::UiEvent::App(aiden_desktop::app::AppEvent::ExternalEditorsLoaded {
        editors: Vec::new(),
    }));
    app.wait_until("discovery answered", |a| a.state().external_editors.discovered);
    assert!(app.button("Browse files in atlas").is_some());
    assert!(app.state().live_toasts().is_empty(), "{:?}", app.state().live_toasts());
    assert_eq!(buttons_starting(&app, "Open in "), 0);
}

/// ts: the folder row is absent for a workspace without a folder and disabled without access
#[test]
fn the_folder_row_is_absent_for_a_workspace_without_a_folder_and_disabled_without_access() {
    let mut app = launch(Options::default(), |_| {});
    app.set_external_editors(vec![editor("vscode", "VS Code")]);
    open_quick_view(&mut app, QuickViewSectionId::Environment);
    assert!(app.button("Browse files in atlas").is_some());
    app.choose_folderless_workspace("No folder here");
    app.wait_until("no folder row", |a| buttons_starting(a, "Browse files in ") == 0);

    // Without access Quick View replaces its cards, so neither action can be pressed.
    let mut app = launch(Options::default().with_workspace_permission("none"), |_| {});
    app.set_external_editors(vec![editor("vscode", "VS Code")]);
    app.with_app(|s| s.environment_ui.quick_view_open = true);
    app.wait_until("file access is off", |a| a.has_text("File access is off"));
    assert!(app.h.by_key(QV_ROW_FILES_KEY).is_none());
    assert!(app.h.by_key(QV_ROW_OPEN_EDITOR_KEY).is_none());
}

/// ts: useShowWorkspaceFolder names the workspace and opens its folder
#[test]
fn useshowworkspacefolder_names_the_workspace_and_opens_its_folder() {
    let mut app = launch(Options::default(), |_| {});
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    let label = name_of(&app, QUICK_VIEW_OPEN_FOLDER_KEY);
    assert!(label == "Show atlas in Finder" || label == "Show atlas in Files", "{label}");
    app.click_key(QUICK_VIEW_OPEN_FOLDER_KEY);
    assert_eq!(app.opener.requests(), vec![OpenRequest::Reveal(app.workspace_dir().to_path_buf())]);
}

struct FolderIsGone;

impl aiden_core::Opener for FolderIsGone {
    fn open(&self, _request: OpenRequest) -> Result<(), String> {
        Err("Folder is gone".to_owned())
    }
}

/// ts: useShowWorkspaceFolder reports an open failure in a toast instead of throwing
#[test]
fn useshowworkspacefolder_reports_an_open_failure_in_a_toast_instead_of_throwing() {
    let mut app = launch(Options::default(), |_| {});
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.with_app(|s| s.env.opener = Arc::new(FolderIsGone));
    app.click_key(QUICK_VIEW_OPEN_FOLDER_KEY);
    app.wait_until("the failure toast", |a| a.has_text("Folder is gone"));
}

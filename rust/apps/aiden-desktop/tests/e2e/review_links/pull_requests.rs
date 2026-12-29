//! The composer's Pull requests popover: link, resolve a pending creation, refresh, View checks
//! and undo an unlink (`PullRequestRow`, `PendingCreateRow`, `PullRequestLinkDialog`).

use aiden_github::chat_pull_requests::{ChatPullRequestCreateIntent, ChatPullRequestSource};
use aiden_github::store::ChatPullRequestStore;

use super::*;

fn repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "fix/login"]);
    git(dir, &["remote", "add", "origin", GITHUB]);
    commit_file(dir, "base.txt", "base\n");
}

fn links(app: &AppHarness) -> Vec<(u64, Option<ChatPullRequestSource>)> {
    let chat = app.state().open_chat_id().expect("a chat");
    let list = app.state().services.github.pr_service.list(chat).expect("the saved links");
    list.links.iter().map(|view| (view.number, view.source)).collect()
}

fn open_popover(app: &mut AppHarness) {
    app.wait_until("the chip", |a| a.starting_with("button", "Pull requests for this chat").is_some());
    app.click_starting("button", "Pull requests for this chat");
    app.wait_until("the popover", |a| a.role("dialog", "Pull requests linked to this chat").is_some());
}

fn toasted(app: &AppHarness, text: &str) -> bool {
    app.state().live_toasts().iter().any(|toast| toast.contains(text))
}

/// Link an existing pull request by its URL, after a URL GitHub does not serve.
#[test]
fn an_existing_pull_request_links_by_url() {
    let mut app = launch(repo);
    let mut other = pull(&app, 9, "Someone else's branch");
    other.head_ref_name = "other".into();
    serve_github(&mut app, vec![other]);
    start_chat(&mut app);
    open_popover(&mut app);
    app.click_button("Link an existing pull request");
    app.wait_until("the dialog", |a| a.role("dialog", "Link pull request").is_some());
    assert!(app.is_disabled("button", "Link"), "nothing to link yet");
    app.type_text("https://example.com/nope");
    app.click_button("Link");
    app.wait_until("the refusal", |a| a.has_text("That is not a valid GitHub pull request URL."));
    assert!(links(&app).is_empty());

    app.fill("chat-pr-link-url", "https://github.com/acme/app/pull/9");
    app.press("Enter");
    app.wait_until("the dialog to close", |a| a.role("dialog", "Link pull request").is_none());
    assert!(toasted(&app, "Pull request linked to this chat."), "{:?}", app.state().live_toasts());
    assert_eq!(links(&app), [(9, Some(ChatPullRequestSource::Manual))]);
    app.wait_until("the chip's count", |a| a.has_text("1 open · 1 linked"));
}

/// The dialog lists the repository's open pull requests, each with Link or a Linked badge.
#[test]
fn an_open_pull_request_links_from_the_list() {
    let mut app = launch(repo);
    let mut other = pull(&app, 9, "Someone else's branch");
    other.head_ref_name = "other".into();
    let own = pull(&app, 7, PROMPT);
    serve_github(&mut app, vec![own, other]);
    start_chat(&mut app);
    open_popover(&mut app);
    app.click_button("Link an existing pull request");
    app.wait_until("the open pull requests", |a| a.has_text("#9 Someone else's branch"));
    assert!(app.has_text("acme/app · other → main"));
    app.click_button("Link pull request #9");
    app.wait_until("the dialog to close", |a| a.role("dialog", "Link pull request").is_none());
    assert_eq!(links(&app), [(9, Some(ChatPullRequestSource::Manual))]);

    open_popover_again(&mut app);
    app.click_button("Link an existing pull request");
    app.wait_until("the linked one", |a| a.has_text("Linked"));
}

fn open_popover_again(app: &mut AppHarness) {
    if app.role("dialog", "Pull requests linked to this chat").is_none() {
        open_popover(app);
    }
}

/// A row's menu: Open on GitHub, View checks, Refresh and Unlink, whose toast undoes it.
#[test]
fn a_rows_menu_views_checks_refreshes_and_unlinks_with_undo() {
    let mut app = launch(repo);
    let pr = pull(&app, 7, PROMPT);
    let github = serve_github(&mut app, vec![pr]);
    let chat = start_chat(&mut app);
    let service = Arc::clone(&app.state().services.github.pr_service);
    let target = aiden_github::chat_pull_requests::ChatPullRequestRef {
        host: "github.com".into(),
        repository: "acme/app".into(),
        number: 7,
    };
    service.link_existing(&chat, &target, ChatPullRequestSource::BranchDiscovered).expect("linked");
    app.h.update(|s, _| aiden_desktop::github_pr::chat_links_changed(s));
    open_popover(&mut app);
    app.wait_until("the row", |a| a.button("Actions for pull request #7").is_some());

    app.click_button("Actions for pull request #7");
    for item in ["Open on GitHub", "View checks", "Refresh", "Unlink from chat"] {
        assert!(app.role("menuitem", item).is_some(), "{item}");
    }
    app.click_role("menuitem", "View checks");
    app.wait_until("the checks page", |a| !a.opener.requests().is_empty());
    assert_eq!(app.opener.requests(), vec![aiden_core::OpenRequest::Url(format!("{PR_URL}/checks"))]);

    github.update_pull_request("acme/app", 7, |pr| {
        pr.title = "Fix the login for good".into();
        pr.updated_at += 1;
    });
    app.advance_clock(120_000);
    app.click_button("Actions for pull request #7");
    app.click_role("menuitem", "Refresh");
    app.wait_until("the new title", |a| a.has_text("#7 Fix the login for good"));

    app.click_button("Actions for pull request #7");
    app.click_role("menuitem", "Unlink from chat");
    app.wait_until("the unlink", |a| toasted(a, "Unlinked PR #7 from this chat."));
    assert!(links(&app).is_empty());
    app.click_button("Undo");
    app.wait_until("the link again", |a| links(a) == [(7, Some(ChatPullRequestSource::BranchDiscovered))]);
}

fn intent(head: Option<&str>) -> ChatPullRequestCreateIntent {
    ChatPullRequestCreateIntent {
        operation_id: "op-1".into(),
        host: "github.com".into(),
        repository: "acme/app".into(),
        head_branch: "fix/login".into(),
        base_branch: "main".into(),
        expected_head_sha: head.map(str::to_owned),
        title: PROMPT.into(),
        requested_at: 1,
    }
}

/// Quits while a creation is on its way and comes back to the chat, on a GitHub with `pulls`.
fn quit_while_creating(
    app: AppHarness,
    intent: &ChatPullRequestCreateIntent,
    pulls: Vec<FakePullRequest>,
) -> (AppHarness, String) {
    let chat = app.state().open_chat_id().expect("a chat").to_owned();
    let root = app.paths().user_data.join("chat-pull-requests");
    let mut app = app.relaunch_with(|_| {
        ChatPullRequestStore::at(root).record_create_intent(&chat, intent).expect("the interrupted creation");
    });
    // Aiden opens on the last chat, before the test can answer for GitHub: leave it and come back.
    app.click_button("New Agent");
    app.wait_until("the draft", |a| a.state().open_chat_id().is_none());
    serve_github(&mut app, pulls);
    let open = chat.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.wait_until("the chat", |a| a.state().open_chat_id().is_some());
    (app, chat)
}

/// The creations still pending for `chat`.
fn pending(app: &AppHarness, chat: &str) -> usize {
    app.state().services.github.pr_service.pending_creates(chat).expect("intents").len()
}

/// A creation GitHub answered twice for: the person picks which pull request it made.
#[test]
fn a_pending_creation_with_two_answers_is_resolved_by_picking_one() {
    let mut app = launch(repo);
    serve_github(&mut app, Vec::new());
    start_chat(&mut app);
    let pulls = vec![pull(&app, 7, PROMPT), pull(&app, 8, PROMPT)];
    let (mut app, _) = quit_while_creating(app, &intent(None), pulls);
    app.wait_until("the chip says so", |a| {
        a.role("button", "Pull requests for this chat, 1 pending creation needs review").is_some()
    });
    open_popover(&mut app);
    app.wait_until("the candidates", |a| a.starting_with("button", "#8 ").is_some());
    assert!(app.has_text("PR creation needs review"));
    assert!(app.has_text("Fix the login · fix/login → main"));
    app.click_starting("button", "#8 ");
    app.wait_until("the link", |a| toasted(a, "Linked pull request #8."));
    assert_eq!(links(&app), [(8, Some(ChatPullRequestSource::Created))]);
    app.wait_until("the notice to go", |a| !a.has_text("PR creation needs review"));
}

/// A creation GitHub shows nothing for is cleared only after the person confirms they checked.
#[test]
fn a_pending_creation_is_cleared_by_hand() {
    let mut app = launch(repo);
    serve_github(&mut app, Vec::new());
    start_chat(&mut app);
    let (mut app, chat) = quit_while_creating(app, &intent(Some(HEAD)), Vec::new());
    open_popover(&mut app);
    app.wait_until("the notice", |a| a.has_text("PR creation needs review"));
    assert!(app.has_text("Aiden is still checking whether GitHub created the pull request."));
    app.click_button("Resolve manually…");
    app.wait_until("the confirmation", |a| a.role("dialog", "Clear pending creation?").is_some());
    assert_eq!(pending(&app, &chat), 1);
    app.click_button("I checked GitHub — clear pending");
    app.wait_until("the notice to go", |a| !a.has_text("PR creation needs review"));
    assert_eq!(pending(&app, &chat), 0);
    assert!(app.role("dialog", "Clear pending creation?").is_none());
}

/// The list over the chip closes on a press outside it, and the chip's own press closes it once.
#[test]
fn the_list_closes_on_a_press_outside_it() {
    let mut app = launch(repo);
    let pr = pull(&app, 7, PROMPT);
    serve_github(&mut app, vec![pr]);
    start_chat(&mut app);
    open_popover(&mut app);
    app.wait_until("the row", |a| a.button("Actions for pull request #7").is_some());
    app.click_button("Actions for pull request #7");
    app.press("Escape");
    assert!(app.state().github_pr.popover_open, "a press inside keeps it");

    app.click_key(aiden_desktop::view::COMPOSER_INPUT_KEY);
    app.wait_until("the list to close", |a| a.role("dialog", "Pull requests linked to this chat").is_none());

    open_popover(&mut app);
    app.click_starting("button", "Pull requests for this chat");
    app.wait_until("the chip to close it", |a| a.role("dialog", "Pull requests linked to this chat").is_none());
}

/// On `fix/login` with pull request 7 on GitHub; `other` has pull request 9.
pub(super) fn two_branches() -> (AppHarness, Arc<FakeGitHub>) {
    let mut app = launch(|dir| {
        repo(dir);
        git(dir, &["branch", "other"]);
        std::fs::write(dir.join("notes.md"), "notes\n").expect("notes");
    });
    let own = pull(&app, 7, PROMPT);
    let mut other = pull(&app, 9, "The other branch");
    other.head_ref_name = "other".into();
    let github = serve_github(&mut app, vec![own, other]);
    start_chat(&mut app);
    (app, github)
}

/// Review's footer follows the branch, so View never opens the branch before's pull request.
#[test]
fn the_footer_follows_the_checked_out_branch() {
    let (mut app, _github) = two_branches();
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the first branch's", |a| a.has_text("PR #7 · Open"));
    git(app.workspace_dir(), &["checkout", "-q", "other"]);
    app.with_app(|s| {
        let workspace = s.top_bar_workspace_entry().expect("the workspace").id.clone();
        s.git_changed(&workspace);
    });
    app.wait_until("the other branch's", |a| a.has_text("PR #9 · Open"));
    assert!(!app.has_text("PR #7 · Open"));
}

/// A pull request made outside Aiden stands under Review the next time it opens on an old answer.
#[test]
fn opening_review_asks_for_a_pull_request_made_since() {
    let mut app = launch(repo);
    let github = serve_github(&mut app, Vec::new());
    start_chat(&mut app);
    open_review(&mut app, ReviewSubtab::Changes);
    assert!(!app.has_text_containing("PR #7"));
    app.h.update(|s, tx| s.close_environment_panel(tx));
    github.push_pull_request(pull(&app, 7, PROMPT));
    // Longer than the reader keeps a branch's answer (4 minutes).
    app.advance_clock(300_000);
    let asked = github.served_count();
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the footer", |a| a.has_text("PR #7 · Open"));
    assert!(github.served_count() > asked);

    // A fresh answer is not asked for again.
    let asked = github.served_count();
    app.h.update(|s, tx| s.close_environment_panel(tx));
    open_review(&mut app, ReviewSubtab::Changes);
    app.try_wait_until(200, &|_| false);
    assert_eq!(github.served_count(), asked);
}

/// `chats:pull-requests-changed` (a creation taken over, a detected push) asks for it too.
#[test]
fn a_changed_link_asks_for_the_current_pull_request() {
    let (mut app, github) = two_branches();
    let chat = app.state().open_chat_id().expect("a chat").to_owned();
    open_review(&mut app, ReviewSubtab::Changes);
    app.wait_until("the footer", |a| a.has_text("PR #7 · Open"));
    let target = aiden_github::chat_pull_requests::ChatPullRequestRef {
        host: "github.com".into(),
        repository: "acme/app".into(),
        number: 7,
    };
    let service = Arc::clone(&app.state().services.github.pr_service);
    service.link_existing(&chat, &target, ChatPullRequestSource::Created).expect("linked");
    github.update_pull_request("acme/app", 7, |pr| pr.state = "MERGED".into());
    app.advance_clock(120_000);
    // The service says the chat's links changed; nothing in this window asked.
    service.refresh(&chat, None).expect("read again");
    app.wait_until("the merged state", |a| a.has_text("PR #7 · Merged"));
}

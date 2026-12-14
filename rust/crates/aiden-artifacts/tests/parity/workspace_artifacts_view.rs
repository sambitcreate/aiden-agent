//! port-of: renderer/lib/workspace-artifacts-view.test.ts

use aiden_artifacts::view::{WORKSPACE_ARTIFACT_PAGE_IDEAS, workspace_artifact_new_page_request};

/// ts: a New page request keeps the person's words, only trimmed
#[test]
fn a_new_page_request_keeps_the_person_s_words_only_trimmed() {
    assert_eq!(
        workspace_artifact_new_page_request("  GitHub issues  "),
        "Make a workspace artifact page that shows GitHub issues."
    );
    assert_eq!(
        workspace_artifact_new_page_request("What's failing?"),
        "Make a workspace artifact page that shows What's failing?"
    );
    assert_eq!(
        workspace_artifact_new_page_request("the deploy log, newest first."),
        "Make a workspace artifact page that shows the deploy log, newest first."
    );
    assert_eq!(workspace_artifact_new_page_request("ship it!"), "Make a workspace artifact page that shows ship it!");
}

/// ts: an empty New page request asks for nothing
#[test]
fn an_empty_new_page_request_asks_for_nothing() {
    assert_eq!(workspace_artifact_new_page_request(""), "");
    assert_eq!(workspace_artifact_new_page_request(" \n "), "");
}

/// ts: a suggestion drafts its subject, not its label
#[test]
fn a_suggestion_drafts_its_subject_not_its_label() {
    let idea = WORKSPACE_ARTIFACT_PAGE_IDEAS.iter().find(|e| e.label == "Open pull requests");
    let idea = idea.expect("Open pull requests idea");
    assert_eq!(
        workspace_artifact_new_page_request(idea.subject),
        "Make a workspace artifact page that shows this repository's open pull requests."
    );
}

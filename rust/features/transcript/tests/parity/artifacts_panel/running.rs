//! A page's button or refresh that is on its way.

use aiden_feature_transcript::artifacts_panel::{artifact_action_ended, artifact_refresh_ended};

use super::*;

fn merge_page(id: &str) -> WorkspaceArtifactView {
    let opts = ViewOpts {
        approved: true,
        actions: vec![merge_action()],
        markup: Some(BUTTONS_MARKUP.to_owned()),
        pulls: Some(json!([{ "number": 12 }])),
        ..Default::default()
    };
    make_view(id, "Open PRs", opts)
}

/// `press` and `run` (artifacts-panel.tsx:672-745): one button at a time, and its answer replaces the
/// line that says it runs.
#[test]
fn one_page_button_runs_at_a_time_and_its_answer_shows_on_its_own_page() {
    let mut host = PanelHost::new(vec![merge_page("art1"), merge_page("art2")]);
    host.workspace.as_mut().unwrap().permission = WorkspaceArtifactPermission::Full;
    let mut h = mount_panel(host);
    press_role(&mut h, "button", "Merge #12");
    assert!(has_text(&h, "Merge pull request\u{2026}"));
    press_role(&mut h, "button", "Merge #12");
    assert!(has_text(&h, "Another button on this page is still running."));
    assert_eq!(h.state().runs.len(), 1);

    let refreshes = h.state().refreshes.len();
    update_panel(&mut h, |s| artifact_action_ended(s, Err("Merge pull request failed: closed".to_owned())));
    assert!(has_text(&h, "Merge pull request failed: closed"));
    assert_eq!(h.state().refreshes.len(), refreshes + 1, "the page reads its data again");

    press_role(&mut h, "button", "Merge #12");
    assert_eq!(h.state().runs.len(), 2);
    update_panel(&mut h, |s| s.selected_id = Some("art2".to_owned()));
    update_panel(&mut h, |s| artifact_action_ended(s, Ok(Some("Merged".to_owned()))));
    assert!(!has_text(&h, "Merged"), "another page is open");
    assert!(!has_text(&h, "Merge pull request\u{2026}"));
}

/// `useArtifactRefresh` (artifacts-panel.tsx:451-478): no second refresh while one runs, a failure
/// says so on its own page, and the next one that works takes it back.
#[test]
fn a_running_refresh_holds_the_button_and_a_failed_one_says_why() {
    let mut h = mount_panel(PanelHost::new(vec![merge_page("art1")]));
    update_panel(&mut h, |s| s.ui.work.refresh_started("ws-1", "art1"));
    assert!(is_button_disabled(&h, "Refresh Open PRs"));
    let failed = |s: &mut PanelHost, page: &str| {
        artifact_refresh_ended(s, "ws-1", page, Err("The workspace folder is missing.".to_owned()));
    };
    update_panel(&mut h, |s| failed(s, "gone"));
    assert_eq!(h.state().ui.notice, None);
    update_panel(&mut h, |s| failed(s, "art1"));
    assert!(!is_button_disabled(&h, "Refresh Open PRs"));
    assert!(has_text(&h, "Couldn\u{2019}t refresh: The workspace folder is missing."));
    update_panel(&mut h, |s| artifact_refresh_ended(s, "ws-1", "art1", Ok(())));
    assert_eq!(h.state().ui.notice, None);
}

//! What a person changed on a page, and an older version of it that came back.

use aiden_feature_transcript::artifacts_panel::artifacts_panel_save_due;

use super::*;

/// `flush` on unmount and `STATE_SAVE_DELAY_MS`: a change is saved once it rests, and one that did not
/// goes to the workspace of its page when the person leaves for another workspace.
#[test]
fn a_changed_page_is_saved_in_its_own_workspace() {
    let mut host =
        PanelHost::new(vec![make_view("art1", "Open PRs", ViewOpts { approved: true, ..Default::default() })]);
    host.active = false;
    let mut h = mount_panel(host);
    update_panel(&mut h, |s| assert_eq!(artifacts_panel_save_due(s), None, "nothing changed"));
    press_role(&mut h, "button", "Mine");
    update_panel(&mut h, |s| {
        assert_eq!(artifacts_panel_save_due(s), Some(400));
        s.fake.now += 399.0;
        assert_eq!(artifacts_panel_save_due(s), Some(1));
        assert!(s.saved_states.is_empty());
        s.fake.now += 1.0;
        assert_eq!(artifacts_panel_save_due(s), None);
    });
    let saved = |h: &Harness<PanelHost>, tab: &str| {
        let (workspace, page, revision, state) = h.state().saved_states.last().expect("a saved state").clone();
        assert_eq!((workspace.as_str(), page.as_str(), revision), ("ws-1", "art1", 1));
        assert_eq!(state.get("tab"), Some(&json!(tab)));
        h.state().saved_states.len()
    };
    assert_eq!(saved(&h, "mine"), 1);

    let all = BTreeMap::from([("tab".to_owned(), json!("all"))]);
    update_panel(&mut h, |s| drop(s.transcript_ui_mut().visual_states.insert("art1".to_owned(), all)));
    update_panel(&mut h, |s| {
        s.workspace.as_mut().unwrap().id = "ws-2".to_owned();
        s.state = ArtifactsState { workspace_id: Some("ws-2".to_owned()), ..ArtifactsState::default() };
    });
    assert_eq!(saved(&h, "all"), 2);
}

/// `refreshAtRevision` (artifacts-panel.tsx:505-528): a page that does not refresh when opened reads its
/// sources again once an older version of it is back, and only when its tab is on screen.
#[test]
fn a_page_brought_back_to_an_older_version_reads_its_sources_again() {
    let page = |revision| {
        let mut view =
            make_view("art1", "Open PRs", ViewOpts { approved: true, revision: Some(revision), ..Default::default() });
        view.artifact.refresh.on_open = false;
        view
    };
    let mut host = PanelHost::new(vec![page(3)]);
    host.history_response = vec![WorkspaceArtifactRevisionSummary {
        revision: 1,
        saved_at: NOW_MS,
        title: "Open PRs".to_owned(),
        needs_approval: false,
    }];
    let mut h = mount_panel(host);
    press_role(&mut h, "button", "Actions for Open PRs");
    press_role(&mut h, "menuitem", "Earlier versions");
    press_role(&mut h, "button", "Restore");
    assert_eq!(h.state().restores.len(), 1);
    update_panel(&mut h, |s| s.active = false);
    update_panel(&mut h, |s| s.state.views = vec![page(4)]);
    assert!(h.state().refreshes.is_empty(), "nobody looks at it");
    update_panel(&mut h, |s| s.active = true);
    assert_eq!(h.state().refreshes, [("ws-1".to_owned(), "art1".to_owned())]);
    update_panel(&mut h, |s| s.state.views = vec![page(5)]);
    assert_eq!(h.state().refreshes.len(), 1, "a new version from elsewhere is not a restore");
}

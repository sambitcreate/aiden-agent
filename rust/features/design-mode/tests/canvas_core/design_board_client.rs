//! port-of: renderer/design/design-board-client.test.ts

use aiden_design_canvas::components::common::DesignBoardRuntime;
use aiden_design_core::design_app::DesignAppPhase;
use aiden_feature_design_mode::canvas_core::design_board_client::{
    DesignBoardClientCache, DesignBoardSnapshot, DesignBoardStatus, board_status_for, merge_board_snapshot_read,
};
use pretty_assertions::assert_eq;

fn board(app_root: &str, phase: DesignAppPhase, revision: u64) -> DesignBoardStatus {
    DesignBoardStatus {
        workspace_id: "ws-1".into(),
        app_root: app_root.into(),
        framework: None,
        framework_label: Some("Vite".into()),
        phase,
        since: 1,
        origin: Some("http://127.0.0.1:5174".into()),
        port: Some(5174),
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        runtime: DesignBoardRuntime::AppVite,
        revision,
    }
}

/// ts: mergeBoardSnapshotRead replaces whole when no broadcast arrived during read
#[test]
fn merge_board_snapshot_read_replaces_whole_when_no_broadcast_arrived_during_read() {
    let mut cache = DesignBoardClientCache::new();
    cache.reset();
    let known =
        DesignBoardSnapshot { workspace_id: "ws-1".into(), boards: vec![board(".", DesignAppPhase::Running, 2)] };
    let read = DesignBoardSnapshot { workspace_id: "ws-1".into(), boards: vec![] };
    assert_eq!(merge_board_snapshot_read(&read, Some(&known), false), read);
}

/// ts: mergeBoardSnapshotRead keeps newer revision per appRoot when a broadcast overtook the read
#[test]
fn merge_board_snapshot_read_keeps_newer_revision_per_app_root_when_a_broadcast_overtook_the_read() {
    let known = DesignBoardSnapshot {
        workspace_id: "ws-1".into(),
        boards: vec![board(".", DesignAppPhase::Running, 5), board("apps/web", DesignAppPhase::Starting, 2)],
    };
    let read = DesignBoardSnapshot {
        workspace_id: "ws-1".into(),
        boards: vec![board(".", DesignAppPhase::Starting, 3), board("apps/web", DesignAppPhase::Running, 4)],
    };
    let merged = merge_board_snapshot_read(&read, Some(&known), true);
    assert_eq!(board_status_for(Some(&merged), Some(".")).map(|b| b.phase), Some(DesignAppPhase::Running));
    assert_eq!(board_status_for(Some(&merged), Some("apps/web")).map(|b| b.phase), Some(DesignAppPhase::Running));
}

/// ts: boardStatusFor defaults appRoot to '.' and returns undefined for missing snapshots
#[test]
fn board_status_for_defaults_app_root_to_dot_and_returns_undefined_for_missing_snapshots() {
    let snap =
        DesignBoardSnapshot { workspace_id: "ws-1".into(), boards: vec![board(".", DesignAppPhase::Running, 1)] };
    assert_eq!(board_status_for(Some(&snap), None).and_then(|b| b.origin.as_deref()), Some("http://127.0.0.1:5174"));
    assert_eq!(board_status_for(Some(&snap), Some("other")), None);
    assert_eq!(board_status_for(None, Some(".")), None);
}

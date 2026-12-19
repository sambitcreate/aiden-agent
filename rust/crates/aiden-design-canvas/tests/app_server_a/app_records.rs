//! port-of: main/services/design-canvas/app-server/app-records.test.ts

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_design_canvas::app_server_a::app_records::{
    AttachRecordInput, DESIGN_APP_RECORD_CAPS, DesignAppAttachRecord, DesignAppInstallRecord, DesignAppRecords,
    DesignBoardRuntime, InstallRecordInput, InstallRecordState,
};
use aiden_design_core::design_app::PackageManagerName;
use serde_json::{Value, json};
use tempfile::TempDir;

fn records_file() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("design-apps.json");
    (dir, file)
}

fn attach_fixture() -> AttachRecordInput {
    AttachRecordInput {
        origin: "http://127.0.0.1:4321".to_owned(),
        config_url: "http://localhost:4321".to_owned(),
        workspace_real: "/Users/me/site".to_owned(),
    }
}

/// ts: approveShown stores the consent with installShown only when the shown fingerprint still matches
#[tokio::test]
async fn approve_shown_stores_the_consent_with_install_shown_only_when_matching() {
    let (_dir, file) = records_file();
    let f = file.clone();
    let records = DesignAppRecords::new(move || f.clone());
    assert_eq!(records.consent_of("ws", "apps/web").await, None);
    assert!(!records.approve_shown("ws", "apps/web", "dev", true, "F1", "F2").await.unwrap());
    assert_eq!(records.consent_of("ws", "apps/web").await, None);
    assert!(records.approve_shown("ws", "apps/web", "dev", true, "F1", "F1").await.unwrap());
    let consent = records.consent_of("ws", "apps/web").await.unwrap();
    assert_eq!(consent.fingerprint, "F1");
    assert_eq!(consent.script, "dev");
    assert!(consent.install_shown);
    assert!(consent.at > 0);
    let f2 = file.clone();
    assert_eq!(DesignAppRecords::new(move || f2.clone()).consent_of("ws", "apps/web").await.unwrap().fingerprint, "F1");
}

/// ts: an unreadable or invalid records file means no consent, no stamp and no port
#[tokio::test]
async fn an_unreadable_or_invalid_records_file_means_no_consent_no_stamp_and_no_port() {
    for content in ["{not json", r#"{"version":2,"workspaces":{}}"#, "folder"] {
        let (_dir, file) = records_file();
        let f = file.clone();
        let good = DesignAppRecords::new(move || f.clone());
        good.approve_shown("ws", ".", "dev", false, "F", "F").await.unwrap();
        good.set_port("ws", ".", 5173).await.unwrap();
        good.mark_install(
            "ws",
            ".",
            InstallRecordInput {
                state: InstallRecordState::Done,
                manager: PackageManagerName::Npm,
                lock_hash: "L".to_owned(),
            },
        )
        .await
        .unwrap();
        if content == "folder" {
            std::fs::remove_file(&file).unwrap();
            std::fs::create_dir(&file).unwrap();
        } else {
            std::fs::write(&file, content).unwrap();
        }
        let f2 = file.clone();
        let records = DesignAppRecords::new(move || f2.clone());
        assert_eq!(records.consent_of("ws", ".").await, None, "{content}");
        assert_eq!(records.install_of("ws", ".").await, None, "{content}");
        assert_eq!(records.port_of("ws", ".").await, None, "{content}");
    }
}

/// ts: install records go started, then done with the lock hash
#[tokio::test]
async fn install_records_go_started_then_done_with_the_lock_hash() {
    let (_dir, file) = records_file();
    let records = DesignAppRecords::new(move || file.clone());
    records
        .mark_install(
            "ws",
            ".",
            InstallRecordInput {
                state: InstallRecordState::Started,
                manager: PackageManagerName::Pnpm,
                lock_hash: "L1".to_owned(),
            },
        )
        .await
        .unwrap();
    let mut got = records.install_of("ws", ".").await.unwrap();
    got.at = 0;
    assert_eq!(
        got,
        DesignAppInstallRecord {
            state: InstallRecordState::Started,
            manager: PackageManagerName::Pnpm,
            lock_hash: "L1".to_owned(),
            at: 0,
        }
    );
    records
        .mark_install(
            "ws",
            ".",
            InstallRecordInput {
                state: InstallRecordState::Done,
                manager: PackageManagerName::Pnpm,
                lock_hash: "L1".to_owned(),
            },
        )
        .await
        .unwrap();
    assert_eq!(records.install_of("ws", ".").await.unwrap().state, InstallRecordState::Done);
    assert_eq!(records.install_of("ws", "apps/web").await, None);
}

/// ts: forgetWorkspace removes consents, stamps and ports for that workspace only
#[tokio::test]
async fn forget_workspace_removes_consents_stamps_and_ports_for_that_workspace_only() {
    let (_dir, file) = records_file();
    let records = DesignAppRecords::new(move || file.clone());
    for ws in ["a", "b"] {
        records.approve_shown(ws, ".", "dev", false, "F", "F").await.unwrap();
        records.set_port(ws, ".", 3000).await.unwrap();
        records
            .mark_install(
                ws,
                ".",
                InstallRecordInput {
                    state: InstallRecordState::Done,
                    manager: PackageManagerName::Npm,
                    lock_hash: "L".to_owned(),
                },
            )
            .await
            .unwrap();
    }
    records.forget_workspace("a").await.unwrap();
    assert_eq!(records.consent_of("a", ".").await, None);
    assert_eq!(records.port_of("a", ".").await, None);
    assert_eq!(records.install_of("a", ".").await, None);
    assert_eq!(records.consent_of("b", ".").await.unwrap().fingerprint, "F");
    assert_eq!(records.port_of("b", ".").await, Some(3000));
    assert_eq!(records.install_of("b", ".").await.unwrap().state, InstallRecordState::Done);
}

/// ts: concurrent writes all land
#[tokio::test]
async fn concurrent_writes_all_land() {
    let (_dir, file) = records_file();
    let f = file.clone();
    let records = DesignAppRecords::new(move || f.clone());
    let mut handles = Vec::new();
    for index in 0..50usize {
        let rec = records.clone();
        handles.push(tokio::spawn(async move {
            if index % 2 == 0 {
                rec.set_port(&format!("ws-{index}"), ".", 4000 + index as u16).await.unwrap();
            } else {
                rec.mark_install(
                    &format!("ws-{index}"),
                    ".",
                    InstallRecordInput {
                        state: InstallRecordState::Done,
                        manager: PackageManagerName::Npm,
                        lock_hash: format!("L{index}"),
                    },
                )
                .await
                .unwrap();
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let reread = DesignAppRecords::new(move || file.clone());
    for index in 0..50usize {
        if index % 2 == 0 {
            assert_eq!(reread.port_of(&format!("ws-{index}"), ".").await, Some(4000 + index as u16));
        } else {
            assert_eq!(reread.install_of(&format!("ws-{index}"), ".").await.unwrap().lock_hash, format!("L{index}"));
        }
    }
}

/// ts: the file is written with mode 0600
#[tokio::test]
async fn the_file_is_written_with_mode_0600() {
    let (_dir, file) = records_file();
    let f = file.clone();
    DesignAppRecords::new(move || f.clone()).set_port("ws", ".", 5173).await.unwrap();
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(parsed["version"], json!(1));
}

/// ts: caps evict the oldest workspace and app root
#[tokio::test]
async fn caps_evict_the_oldest_workspace_and_app_root() {
    let (_dir, file) = records_file();
    let clock = Arc::new(AtomicI64::new(0));
    let c = Arc::clone(&clock);
    let records = DesignAppRecords::with_now(move || file.clone(), move || c.fetch_add(1, Ordering::SeqCst) + 1);
    for index in 0..=DESIGN_APP_RECORD_CAPS.app_roots {
        records.set_port("ws-0", &format!("apps/a{index}"), 4000 + index as u16).await.unwrap();
    }
    assert_eq!(records.port_of("ws-0", "apps/a0").await, None);
    assert_eq!(
        records.port_of("ws-0", &format!("apps/a{}", DESIGN_APP_RECORD_CAPS.app_roots)).await,
        Some(4000 + DESIGN_APP_RECORD_CAPS.app_roots as u16)
    );
    for index in 1..=DESIGN_APP_RECORD_CAPS.workspaces {
        records.set_port(&format!("ws-{index}"), ".", 5000).await.unwrap();
    }
    assert_eq!(records.port_of("ws-0", &format!("apps/a{}", DESIGN_APP_RECORD_CAPS.app_roots)).await, None);
    assert_eq!(records.port_of(&format!("ws-{}", DESIGN_APP_RECORD_CAPS.workspaces), ".").await, Some(5000));
    assert_eq!(DESIGN_APP_RECORD_CAPS.workspaces, 256);
    assert_eq!(DESIGN_APP_RECORD_CAPS.app_roots, 16);
}

/// ts: approveAttach then attachOf round-trips the origin, config url and workspace realpath
#[tokio::test]
async fn approve_attach_then_attach_of_round_trips() {
    let (_dir, file) = records_file();
    let f = file.clone();
    let records = DesignAppRecords::new(move || f.clone());
    assert_eq!(records.attach_of("ws", "docs").await, None);
    records.approve_attach("ws", "docs", attach_fixture()).await.unwrap();
    let f2 = file.clone();
    let mut reread = DesignAppRecords::new(move || f2.clone()).attach_of("ws", "docs").await.unwrap();
    assert!(reread.at > 0);
    reread.at = 0;
    assert_eq!(
        reread,
        DesignAppAttachRecord {
            origin: "http://127.0.0.1:4321".to_owned(),
            config_url: "http://localhost:4321".to_owned(),
            workspace_real: "/Users/me/site".to_owned(),
            at: 0,
        }
    );
    assert_eq!(records.attach_of("ws", "web").await, None);
}

/// ts: a 2b-shaped file with no attaches keeps its consent, install and port
#[tokio::test]
async fn a_2b_shaped_file_with_no_attaches_keeps_its_consent_install_and_port() {
    let (_dir, file) = records_file();
    let content = json!({
        "version": 1,
        "workspaces": {
            "ws": {
                "at": 1,
                "consents": { ".": { "fingerprint": "F", "script": "dev", "installShown": false, "at": 1 } },
                "installs": { ".": { "state": "done", "manager": "npm", "lockHash": "L", "at": 1 } },
                "ports": { ".": { "port": 5173, "at": 1 } }
            }
        }
    });
    std::fs::write(&file, serde_json::to_string(&content).unwrap()).unwrap();
    let records = DesignAppRecords::new(move || file.clone());
    assert_eq!(records.consent_of("ws", ".").await.unwrap().fingerprint, "F");
    assert_eq!(records.install_of("ws", ".").await.unwrap().lock_hash, "L");
    assert_eq!(records.port_of("ws", ".").await, Some(5173));
    assert_eq!(records.attach_of("ws", ".").await, None);
}

/// ts: an invalid attaches value, or an entry missing workspaceReal, reads as none and keeps the rest
#[tokio::test]
async fn an_invalid_attaches_value_or_missing_workspace_real_reads_as_none_and_keeps_the_rest() {
    let bad_values = [
        json!("nope"),
        json!([{ "origin": "http://127.0.0.1:4321", "configUrl": "http://localhost:4321", "workspaceReal": "/Users/me/site" }]),
        json!({ "docs": { "origin": "http://127.0.0.1:4321", "configUrl": "x", "at": 1 } }),
    ];
    for attaches in bad_values {
        let (_dir, file) = records_file();
        let content = json!({
            "version": 1,
            "workspaces": {
                "ws": {
                    "at": 1,
                    "consents": {},
                    "installs": {},
                    "ports": { ".": { "port": 3000, "at": 1 } },
                    "attaches": attaches
                }
            }
        });
        std::fs::write(&file, serde_json::to_string(&content).unwrap()).unwrap();
        let records = DesignAppRecords::new(move || file.clone());
        assert_eq!(records.attach_of("ws", "docs").await, None);
        assert_eq!(records.port_of("ws", ".").await, Some(3000));
    }
}

/// ts: forgetWorkspace drops attach approvals
#[tokio::test]
async fn forget_workspace_drops_attach_approvals() {
    let (_dir, file) = records_file();
    let records = DesignAppRecords::new(move || file.clone());
    records.approve_attach("a", "docs", attach_fixture()).await.unwrap();
    records.approve_attach("b", "docs", attach_fixture()).await.unwrap();
    records.forget_workspace("a").await.unwrap();
    assert_eq!(records.attach_of("a", "docs").await, None);
    assert_eq!(records.attach_of("b", "docs").await.unwrap().origin, "http://127.0.0.1:4321");
}

/// ts: a 17th approved root drops the oldest attach and no consent
#[tokio::test]
async fn a_17th_approved_root_drops_the_oldest_attach_and_no_consent() {
    let (_dir, file) = records_file();
    let clock = Arc::new(AtomicI64::new(0));
    let c = Arc::clone(&clock);
    let records = DesignAppRecords::with_now(move || file.clone(), move || c.fetch_add(1, Ordering::SeqCst) + 1);
    records.approve_shown("ws", "apps/a0", "dev", false, "F", "F").await.unwrap();
    for index in 0..=DESIGN_APP_RECORD_CAPS.app_roots {
        records.approve_attach("ws", &format!("apps/a{index}"), attach_fixture()).await.unwrap();
    }
    assert_eq!(records.attach_of("ws", "apps/a0").await, None);
    assert!(records.attach_of("ws", &format!("apps/a{}", DESIGN_APP_RECORD_CAPS.app_roots)).await.is_some());
    assert_eq!(records.consent_of("ws", "apps/a0").await.unwrap().fingerprint, "F");
}

/// ts: 6a/6b (S411, S423): boardConsentOf/approveBoardShown/boardPortOf round-trip app-vite & bundled-vite, reject unknown runtimes, and clear on forgetWorkspace
#[tokio::test]
async fn board_consent_and_port_round_trip_and_reject_unknown_runtimes() {
    let (_dir, file) = records_file();
    let f = file.clone();
    let records = DesignAppRecords::new(move || f.clone());
    assert!(!records.approve_board_shown("ws", ".", DesignBoardRuntime::AppVite, false, "fp1", "fp2").await.unwrap());
    assert!(records.approve_board_shown("ws", ".", DesignBoardRuntime::AppVite, false, "fp1", "fp1").await.unwrap());
    let first = records.board_consent_of("ws", ".").await.unwrap();
    assert_eq!(first.fingerprint, "fp1");
    assert_eq!(first.runtime, DesignBoardRuntime::AppVite);

    assert!(
        records
            .approve_board_shown("ws", "apps/next", DesignBoardRuntime::BundledVite, true, "fp-next", "fp-next")
            .await
            .unwrap()
    );
    let next = records.board_consent_of("ws", "apps/next").await.unwrap();
    assert_eq!(next.fingerprint, "fp-next");
    assert_eq!(next.runtime, DesignBoardRuntime::BundledVite);
    assert!(next.install_shown);

    let mut raw: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    raw["workspaces"]["ws"]["boards"]["apps/bad"] =
        json!({ "fingerprint": "fp-bad", "runtime": "webpack", "installShown": false, "at": 1 });
    std::fs::write(&file, serde_json::to_string_pretty(&raw).unwrap()).unwrap();
    assert_eq!(records.board_consent_of("ws", "apps/bad").await, None);
    assert_eq!(records.board_consent_of("ws", "apps/next").await.unwrap().runtime, DesignBoardRuntime::BundledVite);

    records.set_board_port("ws", ".", 5174).await.unwrap();
    assert_eq!(records.board_port_of("ws", ".").await, Some(5174));
    records.forget_workspace("ws").await.unwrap();
    assert_eq!(records.board_consent_of("ws", ".").await, None);
    assert_eq!(records.board_consent_of("ws", "apps/next").await, None);
    assert_eq!(records.board_port_of("ws", ".").await, None);
}

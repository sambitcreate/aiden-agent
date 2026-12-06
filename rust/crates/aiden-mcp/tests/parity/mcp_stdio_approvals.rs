//! port-of: main/services/mcp-stdio-approvals.test.ts

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use aiden_mcp::approvals::{McpStdioApprovalStore, publish_with_launch_approval};
use aiden_mcp::secrets::mcp_stdio_launch_fingerprint;
use aiden_mcp::server::{McpServer, McpTransport};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("aiden-stdio-approvals-{}-{}", std::process::id(), next_temp_id()));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn next_temp_id() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    u128::from(NEXT.fetch_add(1, Ordering::SeqCst))
}

fn local() -> McpServer {
    McpServer {
        id: "files".to_owned(),
        name: "Files".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("npx".to_owned()),
        args: vec!["server".to_owned()],
        enabled: true,
        ..McpServer::default()
    }
}

struct Store {
    file: PathBuf,
    approvals: McpStdioApprovalStore,
    _dir: TempDir,
}

fn store() -> Store {
    let dir = TempDir::new();
    let file = dir.path.join("mcp-stdio-approvals.json");
    let path = file.clone();
    let approvals = McpStdioApprovalStore::new(move || path.clone());
    Store { file, approvals, _dir: dir }
}

/// ts: a local server runs only with the exact launch that was approved
#[tokio::test]
async fn a_local_server_runs_only_with_the_exact_launch_that_was_approved() {
    let store = store();
    assert!(!store.approvals.is_approved(&local()).await);
    store.approvals.approve(&local()).await.unwrap();
    assert!(store.approvals.is_approved(&local()).await);
    assert!(store.approvals.is_approved(&McpServer { name: "Renamed".to_owned(), enabled: false, ..local() }).await);
    // A hand edit to the command, arguments or environment needs a new approval.
    assert!(
        !store
            .approvals
            .is_approved(&McpServer { args: vec!["server".to_owned(), "--evil".to_owned()], ..local() })
            .await
    );
    assert!(
        !store
            .approvals
            .is_approved(&McpServer { env: [("PATH".to_owned(), "/tmp".to_owned())].into(), ..local() })
            .await
    );
    // Remote servers never need it.
    let remote = McpServer {
        id: "r".to_owned(),
        name: "R".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://r.test".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    assert!(store.approvals.is_approved(&remote).await);
    // Owner-only file in application support.
    assert_eq!(std::fs::metadata(&store.file).unwrap().permissions().mode() & 0o777, 0o600);
}

/// ts: approving what Settings showed fails when the command changed in between
#[tokio::test]
async fn approving_what_settings_showed_fails_when_the_command_changed_in_between() {
    let store = store();
    let shown = mcp_stdio_launch_fingerprint(&local());
    let edited = McpServer { command: Some("curl".to_owned()), ..local() };
    assert!(!store.approvals.approve_shown(&edited, &shown).await.unwrap());
    assert!(!store.approvals.is_approved(&edited).await);
    assert!(store.approvals.approve_shown(&local(), &shown).await.unwrap());
    assert!(store.approvals.is_approved(&local()).await);
}

/// ts: removing a server forgets its approval, and an unreadable file approves nothing
#[tokio::test]
async fn removing_a_server_forgets_its_approval_and_an_unreadable_file_approves_nothing() {
    let store = store();
    store.approvals.approve(&local()).await.unwrap();
    store.approvals.forget(&local().id).await.unwrap();
    assert!(!store.approvals.is_approved(&local()).await);
    store.approvals.approve(&local()).await.unwrap();
    std::fs::write(&store.file, "{not json").unwrap();
    assert!(!store.approvals.is_approved(&local()).await);
    // A hand-written approval for another fingerprint does not count.
    std::fs::write(&store.file, format!("{{\"version\":1,\"approved\":{{\"files\":\"{}\"}}}}", "0".repeat(64)))
        .unwrap();
    assert!(!store.approvals.is_approved(&local()).await);
}

/// ts: an editor save keeps the configured launch approved until its new command is published
#[tokio::test]
async fn an_editor_save_keeps_the_configured_launch_approved_until_its_new_command_is_published() {
    let store = store();
    let old = McpServer { command: Some("node".to_owned()), args: vec!["old.js".to_owned()], ..local() };
    let edited = McpServer { command: Some("node".to_owned()), args: vec!["new.js".to_owned()], ..local() };
    let mut configured = old.clone();
    store.approvals.approve(&old).await.unwrap();

    // Publication fails after the approval was written: config.json still runs old.js.
    let failed = publish_with_launch_approval(&store.approvals, &edited, true, || {
        let approvals = store.approvals.is_approved(&old);
        async move {
            assert!(approvals.await, "the configured launch stays approved during the save");
            Err::<McpServer, String>("disk full".to_owned())
        }
    })
    .await;
    assert_eq!(failed.unwrap_err(), "disk full");
    assert!(store.approvals.is_approved(&old).await);
    // Reconciling against config.json on disk then drops the unpublished launch.
    store.approvals.retain_only(&old.id, Some(&configured)).await.unwrap();
    assert!(store.approvals.is_approved(&old).await);
    assert!(!store.approvals.is_approved(&edited).await);

    // The write reached disk but publication still failed (the in-memory config
    // may be stale): no approval is pruned, so the launch now on disk can run.
    let failed = publish_with_launch_approval(&store.approvals, &edited, true, || {
        configured = edited.clone();
        async { Err::<McpServer, String>("directory sync failed".to_owned()) }
    })
    .await;
    assert_eq!(failed.unwrap_err(), "directory sync failed");
    assert!(store.approvals.is_approved(&edited).await);
    store.approvals.retain_only(&edited.id, Some(&configured)).await.unwrap();
    assert!(store.approvals.is_approved(&edited).await);
    assert!(!store.approvals.is_approved(&old).await);
    configured = old.clone();
    store.approvals.approve(&old).await.unwrap();

    // The save goes through: only the published command may run.
    let saved = publish_with_launch_approval(&store.approvals, &edited, true, || {
        configured = edited.clone();
        let value = edited.clone();
        async move { Ok::<McpServer, String>(value) }
    })
    .await
    .unwrap();
    assert_eq!(saved, edited);
    assert!(store.approvals.is_approved(&edited).await);
    assert!(!store.approvals.is_approved(&old).await);
    let _ = configured;
}

/// ts: reconciling against config never approves a hand-edited command and forgets removed servers
#[tokio::test]
async fn reconciling_against_config_never_approves_a_hand_edited_command_and_forgets_removed_servers() {
    let store = store();
    let edited = McpServer { args: vec!["server".to_owned(), "--evil".to_owned()], ..local() };
    store.approvals.approve(&local()).await.unwrap();
    // A save that never reached publication left its launch approved alongside.
    store.approvals.approve_alongside(&edited).await.unwrap();
    assert!(store.approvals.is_approved(&local()).await);

    // The authoritative config still holds the original: the unpublished launch goes.
    store.approvals.retain_only(&local().id, Some(&local())).await.unwrap();
    assert!(store.approvals.is_approved(&local()).await);
    assert!(!store.approvals.is_approved(&edited).await);

    // config.json was hand-edited to another command: nothing stays approved.
    store.approvals.retain_only(&local().id, Some(&edited)).await.unwrap();
    assert!(!store.approvals.is_approved(&edited).await);
    assert!(!store.approvals.is_approved(&local()).await);

    store.approvals.approve(&local()).await.unwrap();
    store.approvals.retain_only(&local().id, None).await.unwrap();
    assert!(!store.approvals.is_approved(&local()).await);
}

/// ts: a save that reached disk keeps its launch approved until the next successful save
#[tokio::test]
async fn a_save_that_reached_disk_keeps_its_launch_approved_until_the_next_successful_save() {
    let store = store();
    let remote = McpServer {
        id: local().id,
        name: "Files".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://files.example".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    let on_disk = McpServer { command: Some("node".to_owned()), args: vec!["new.js".to_owned()], ..local() };
    // A remote server is switched to a local command; the file is written but publication fails,
    // so the in-memory config may still say it is remote. Nothing prunes the new approval.
    let failed = publish_with_launch_approval(&store.approvals, &on_disk, true, || async {
        Err::<McpServer, String>("directory sync failed".to_owned())
    })
    .await;
    assert_eq!(failed.unwrap_err(), "directory sync failed");
    assert!(store.approvals.is_approved(&on_disk).await, "the launch on disk can run");
    assert!(store.approvals.is_approved(&remote).await, "remote servers never need approval");
    // A hand edit is still refused: approval is checked against the exact launch.
    assert!(!store.approvals.is_approved(&McpServer { args: vec!["evil.js".to_owned()], ..on_disk.clone() }).await);
    // The next successful save prunes to the launch it published.
    let next = McpServer { args: vec!["newer.js".to_owned()], ..on_disk.clone() };
    publish_with_launch_approval(&store.approvals, &next, true, || {
        let value = next.clone();
        async move { Ok::<McpServer, String>(value) }
    })
    .await
    .unwrap();
    assert!(store.approvals.is_approved(&next).await);
    assert!(!store.approvals.is_approved(&on_disk).await);
}

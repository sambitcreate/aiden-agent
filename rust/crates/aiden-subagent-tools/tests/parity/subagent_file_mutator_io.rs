//! port-of: main/services/subagents/subagent-file-mutator-io.test.ts

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::file_mutation::core::{
    PreparedSubagentFileMutation, SubagentFileInspection, SubagentFileMutationOperation, SubagentFileMutationPreparer,
    SubagentFilePostimage, SubagentWorkspaceRootIdentity, pin_subagent_workspace_root, sha256_hex,
};
use aiden_subagent_tools::file_mutation::helper::{MutatorCheckpoint, MutatorTestHooks};
use aiden_subagent_tools::file_mutation::io::{
    CreateSubagentFileMutatorClientOptions, MutatorClientStateKind, MutatorExit, MutatorSpawnRequest, MutatorSpawner,
    SpawnedMutatorProcess, SubagentFileMutatorClient, SubagentFileMutatorFailure, SubagentFileMutatorRuntimePaths,
    resolve_subagent_file_mutator_binary,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

fn scripted_spawner<F, Fut>(handler: F) -> (MutatorSpawner, Arc<AtomicBool>)
where
    F: Fn(tokio::io::DuplexStream, tokio::io::DuplexStream, CancellationToken) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = MutatorExit> + Send + 'static,
{
    let killed = Arc::new(AtomicBool::new(false));
    let killed_clone = Arc::clone(&killed);
    let handler = Arc::new(handler);
    let spawner: MutatorSpawner = Arc::new(move |_req: MutatorSpawnRequest| {
        let (mut client_stdin, server_stdin) = tokio::io::duplex(64 * 1024);
        let (server_stdout, client_stdout) = tokio::io::duplex(64 * 1024);
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (exit_tx, exit_rx) = watch::channel(None);
        let kill_tok = CancellationToken::new();
        let kill_tok_task = kill_tok.clone();
        let killed_flag = Arc::clone(&killed_clone);
        let handler = Arc::clone(&handler);
        let pump = tokio::spawn(async move {
            while let Some(bytes) = stdin_rx.recv().await {
                if client_stdin.write_all(&bytes).await.is_err() {
                    break;
                }
            }
            client_stdin.shutdown().await.ok();
        });
        let join = tokio::spawn(async move {
            let exit = handler(server_stdin, server_stdout, kill_tok_task).await;
            exit_tx.send(Some(exit)).ok();
        });
        let kill_fn: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            killed_flag.store(true, Ordering::SeqCst);
            kill_tok.cancel();
            pump.abort();
            join.abort();
        });
        Ok(SpawnedMutatorProcess { stdin_tx, stdout: Box::new(client_stdout), exit_rx, kill: kill_fn })
    });
    (spawner, killed)
}

fn pin_dir(dir: &tempfile::TempDir) -> SubagentWorkspaceRootIdentity {
    pin_subagent_workspace_root(dir.path().to_str().unwrap(), None).unwrap()
}

/// ts: resolves packaged and development helper locations
#[test]
fn resolves_packaged_and_development_helper_locations() {
    let packaged = resolve_subagent_file_mutator_binary(&SubagentFileMutatorRuntimePaths {
        default_app: false,
        resources_path: Some("/Applications/Aiden.app/Contents/Resources".to_owned()),
        cwd: "/Users/dev/aiden".to_owned(),
    });
    assert_eq!(packaged, PathBuf::from("/Applications/Aiden.app/Contents/Helpers/aiden-subagent-file-mutator"));

    let dev = resolve_subagent_file_mutator_binary(&SubagentFileMutatorRuntimePaths {
        default_app: true,
        resources_path: Some("/Applications/Aiden.app/Contents/Resources".to_owned()),
        cwd: "/Users/dev/aiden".to_owned(),
    });
    assert_eq!(dev, PathBuf::from("/Users/dev/aiden/build/native/aiden-subagent-file-mutator"));
}

/// ts: inspect, prepare, commit, finalize, and cancel stay on one pinned helper
#[tokio::test]
async fn inspect_prepare_commit_finalize_and_cancel_stay_on_one_pinned_helper() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("file.txt");
    let root = pin_dir(&dir);

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let preparer = SubagentFileMutationPreparer::new(None);
    // 1. Create file (expectedRevision="absent", recoveryName=None).
    let create_insp = client.inspect("io-create", "file.txt", None).await.unwrap();
    assert_eq!(create_insp.expected_revision, "absent");
    let create_effect = preparer.prepare_write(&create_insp, "before target after\n").unwrap();
    client.prepare(create_effect.clone(), None).await.unwrap();
    assert_eq!(client.current_state(), MutatorClientStateKind::Prepared);
    let created = client.commit(&create_effect.effect_id, None).await.unwrap();
    assert_eq!(created.effect_digest, create_effect.effect_digest);
    assert!(created.recovery_name.is_none());
    assert_eq!(fs::read_to_string(&target).unwrap(), "before target after\n");
    assert_eq!(client.current_state(), MutatorClientStateKind::Idle);

    // 2. Edit existing file -> recovery_name matches .aiden-subagent-file-io-edit-<uuid>.tmp -> finalize.
    let edit_insp = client.inspect("io-edit", "file.txt", None).await.unwrap();
    let edit_effect = preparer.prepare_edit(&edit_insp, "target", "replacement").unwrap();
    client.prepare(edit_effect.clone(), None).await.unwrap();
    let edited = client.commit(&edit_effect.effect_id, None).await.unwrap();
    let rec_name = edited.recovery_name.as_deref().expect("expected recovery_name on edit");
    assert!(rec_name.starts_with(".aiden-subagent-file-io-edit-") && rec_name.ends_with(".tmp"), "got {rec_name}");
    assert_eq!(client.current_state(), MutatorClientStateKind::Committed);
    client.finalize(&edit_effect.effect_id, None).await.unwrap();
    assert_eq!(client.current_state(), MutatorClientStateKind::Idle);
    assert_eq!(fs::read_to_string(&target).unwrap(), "before replacement after\n");

    // 3. Inspect + cancel returns to idle cleanly.
    let _insp2 = client.inspect("io-cancel", "cancelled.txt", None).await.unwrap();
    assert_eq!(client.current_state(), MutatorClientStateKind::Inspected);
    client.cancel("io-cancel", None).await.unwrap();
    assert_eq!(client.current_state(), MutatorClientStateKind::Idle);

    client.close(None).await.unwrap();
    assert_eq!(client.current_state(), MutatorClientStateKind::Closed);
}

/// ts: HTML reads traverse beneath the pinned workspace root without following symlinks
#[tokio::test]
async fn html_reads_traverse_beneath_the_pinned_workspace_root_without_following_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("pages")).unwrap();
    fs::write(dir.path().join("pages/index.html"), "<h1>Hello</h1>").unwrap();
    fs::write(outside.path().join("secret.html"), "<p>secret</p>").unwrap();
    symlink(outside.path().join("secret.html"), dir.path().join("pages/link.html")).unwrap();

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: pin_dir(&dir),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let html = client.read_html("html-1", "pages/index.html", None).await.unwrap();
    assert_eq!(html, "<h1>Hello</h1>");

    let err = client.read_html("html-2", "pages/link.html", None).await.unwrap_err();
    assert_eq!(err.failure, SubagentFileMutatorFailure::Conflict);
    client.close(None).await.unwrap();
}

/// ts: HTML reads retain opened ancestors during a mid-walk symlink swap
#[tokio::test]
async fn html_reads_retain_opened_ancestors_during_a_mid_walk_symlink_swap() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("a/b")).unwrap();
    fs::write(dir.path().join("a/b/page.html"), "<p>original</p>").unwrap();
    fs::create_dir_all(outside.path().join("b")).unwrap();
    fs::write(outside.path().join("b/page.html"), "<p>outside</p>").unwrap();

    let root_path = dir.path().to_path_buf();
    let outside_path = outside.path().to_path_buf();
    let swapped = Arc::new(AtomicBool::new(false));
    let swapped_clone = Arc::clone(&swapped);

    let hooks = MutatorTestHooks {
        on_checkpoint: Some(Arc::new(move |cp| {
            if cp == MutatorCheckpoint::DuringHtmlRead && !swapped_clone.swap(true, Ordering::SeqCst) {
                let moved = root_path.join("a-moved");
                fs::rename(root_path.join("a"), &moved).unwrap();
                symlink(&outside_path, root_path.join("a")).unwrap();
            }
        })),
        ..MutatorTestHooks::default()
    };

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: pin_dir(&dir),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: Some(hooks),
        spawner: None,
    })
    .unwrap();

    let html = client.read_html("html-3", "a/b/page.html", None).await.unwrap();
    assert_eq!(html, "<p>original</p>");
    assert!(swapped.load(Ordering::SeqCst));
    client.close(None).await.unwrap();
}

/// ts: stale prepare errors are fixed and do not expose path or content
#[tokio::test]
async fn stale_prepare_errors_are_fixed_and_do_not_expose_path_or_content() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("secret-name.txt");
    fs::write(&target, "initial-secret-token\n").unwrap();
    let root = pin_dir(&dir);

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let preparer = SubagentFileMutationPreparer::new(None);
    let insp = SubagentFileInspection {
        version: 1,
        effect_id: "stale-1".to_owned(),
        workspace_root: root,
        relative_path: "secret-name.txt".to_owned(),
        expected_revision: sha256_hex("stale-content\n"),
        current_content: Some("stale-content\n".to_owned()),
    };
    let effect = preparer.prepare_write(&insp, "super-secret-replacement\n").unwrap();
    let err = client.prepare(effect, None).await.unwrap_err();
    assert_eq!(err.failure, SubagentFileMutatorFailure::Conflict);
    assert!(!err.message.contains("secret-name.txt"));
    assert!(!err.message.contains("super-secret-replacement"));
    client.close(None).await.unwrap();
}

/// ts: an aborted unsent commit remains cancellable
#[tokio::test]
async fn an_aborted_unsent_commit_remains_cancellable() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file.txt"), "before\n").unwrap();
    let root = pin_dir(&dir);

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let preparer = SubagentFileMutationPreparer::new(None);
    let insp = client.inspect("abort-1", "file.txt", None).await.unwrap();
    let effect = preparer.prepare_write(&insp, "after\n").unwrap();
    client.prepare(effect, None).await.unwrap();

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = client.commit("abort-1", Some(&cancelled)).await.unwrap_err();
    assert_eq!(err.failure, SubagentFileMutatorFailure::Cancelled);
    assert_eq!(client.current_state(), MutatorClientStateKind::Prepared);
    assert_eq!(fs::read_to_string(dir.path().join("file.txt")).unwrap(), "before\n");

    client.cancel("abort-1", None).await.unwrap();
    assert_eq!(client.current_state(), MutatorClientStateKind::Idle);
    client.close(None).await.unwrap();
}

/// ts: an effectful timeout is indeterminate and kills the helper
#[tokio::test]
async fn an_effectful_timeout_is_indeterminate_and_kills_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_dir(&dir);

    let (spawner, killed) = scripted_spawner(|server_stdin, mut server_stdout, kill_tok| async move {
        server_stdout.write_all(b"ready\n").await.ok();
        let mut reader = BufReader::new(server_stdin);
        let mut line = String::new();
        loop {
            line.clear();
            let n = tokio::select! {
                res = reader.read_line(&mut line) => res.unwrap_or(0),
                () = kill_tok.cancelled() => return MutatorExit { exit_code: None, signal_code: Some("SIGKILL".to_owned()) },
            };
            if n == 0 {
                return MutatorExit { exit_code: Some(0), signal_code: None };
            }
            let trimmed = line.trim();
            if trimmed.starts_with("prepare ") {
                let parts: Vec<&str> = trimmed.split(' ').collect();
                let resp = format!("prepared {} {} 6\n", parts[1], sha256_hex("after\n"));
                server_stdout.write_all(resp.as_bytes()).await.ok();
            } else if trimmed.starts_with("commit ") {
                // Stall forever until killed.
                kill_tok.cancelled().await;
                return MutatorExit { exit_code: None, signal_code: Some("SIGKILL".to_owned()) };
            }
        }
    });

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: Some(1_000),
        effectful_request_timeout_ms: Some(40),
        hooks: None,
        spawner: Some(spawner),
    })
    .unwrap();

    let preparer = SubagentFileMutationPreparer::new(None);
    let effect = preparer
        .prepare_write(
            &SubagentFileInspection {
                version: 1,
                effect_id: "timeout-1".to_owned(),
                workspace_root: root,
                relative_path: "file.txt".to_owned(),
                expected_revision: "absent".to_owned(),
                current_content: None,
            },
            "after\n",
        )
        .unwrap();
    client.prepare(effect, None).await.unwrap();

    let err = client.commit("timeout-1", None).await.unwrap_err();
    assert_eq!(err.failure, SubagentFileMutatorFailure::Indeterminate);
    assert_eq!(client.current_state(), MutatorClientStateKind::Indeterminate);
    assert!(killed.load(Ordering::SeqCst));
}

/// ts: close kills and drains a helper when recovery reconciliation conflicts
#[tokio::test]
async fn close_kills_and_drains_a_helper_when_recovery_reconciliation_conflicts() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("file.txt");
    fs::write(&target, "original\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    let root = pin_dir(&dir);
    // The production helper (spawner: None); its exit is what TS reads from `child.signalCode`.
    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root,
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();
    let preparer = SubagentFileMutationPreparer::new(Some(Arc::new(|| "close-conflict".to_owned())));
    let inspection = client.inspect(&preparer.create_effect_id().unwrap(), "file.txt", None).await.unwrap();
    let effect = preparer.prepare_write(&inspection, "replacement\n").unwrap();
    client.prepare(effect.clone(), None).await.unwrap();
    let committed = client.commit(&effect.effect_id, None).await.unwrap();
    let recovery_name = committed.recovery_name.clone().expect("a recovery file");
    fs::set_permissions(dir.path().join(&recovery_name), fs::Permissions::from_mode(0o777)).unwrap();
    let error = client.close(None).await.unwrap_err();
    assert_eq!(error.failure, SubagentFileMutatorFailure::Conflict);
    assert_eq!(client.current_state(), MutatorClientStateKind::Closed);
    let exit = client.last_exit().expect("the helper exited");
    assert_eq!(exit.signal_code.as_deref(), Some("SIGKILL"));
    assert_eq!(fs::read_to_string(&target).unwrap(), "replacement\n");
}

/// ts: public transaction transitions serialize concurrent replay and cleanup
#[tokio::test]
async fn public_transaction_transitions_serialize_concurrent_replay_and_cleanup() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file.txt"), "original\n").unwrap();
    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: pin_dir(&dir),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();
    let preparer = SubagentFileMutationPreparer::new(Some(Arc::new(|| "serialized-effect".to_owned())));
    let inspection = client.inspect(&preparer.create_effect_id().unwrap(), "file.txt", None).await.unwrap();
    let effect = preparer.prepare_write(&inspection, "replacement\n").unwrap();
    client.prepare(effect.clone(), None).await.unwrap();
    let (first, second) = tokio::join!(client.commit(&effect.effect_id, None), client.commit(&effect.effect_id, None));
    let commits = [first.is_ok(), second.is_ok()];
    assert_eq!(commits.iter().filter(|fulfilled| **fulfilled).count(), 1);
    assert_eq!(commits.iter().filter(|fulfilled| !**fulfilled).count(), 1);
    assert_eq!(client.current_state(), MutatorClientStateKind::Committed);
    let (finalized, preserved) =
        tokio::join!(client.finalize(&effect.effect_id, None), client.preserve(&effect.effect_id, None));
    assert!(finalized.is_ok());
    assert!(preserved.is_err());
    assert_eq!(client.current_state(), MutatorClientStateKind::Idle);

    let cancel_inspection = client.inspect("serialized-cancel", "next.txt", None).await.unwrap();
    let (first, second) = tokio::join!(
        client.cancel(&cancel_inspection.effect_id, None),
        client.cancel(&cancel_inspection.effect_id, None)
    );
    let cancellations = [first.is_ok(), second.is_ok()];
    assert_eq!(cancellations.iter().filter(|fulfilled| **fulfilled).count(), 1);
    assert_eq!(cancellations.iter().filter(|fulfilled| !**fulfilled).count(), 1);
    let close_inspection = client.inspect("serialized-close", "created.txt", None).await.unwrap();
    let close_effect = SubagentFileMutationPreparer::new(None).prepare_write(&close_inspection, "created\n").unwrap();
    client.prepare(close_effect.clone(), None).await.unwrap();
    let (committed, closed) = tokio::join!(client.commit(&close_effect.effect_id, None), client.close(None));
    assert!(committed.is_ok(), "{committed:?}");
    assert!(closed.is_ok(), "{closed:?}");
    assert_eq!(client.current_state(), MutatorClientStateKind::Closed);
}

/// ts: prepare snapshots a hostile mutable effect before awaiting native confirmation
#[tokio::test]
async fn prepare_snapshots_a_hostile_mutable_effect_before_awaiting_native_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_dir(&dir);
    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let preparer = SubagentFileMutationPreparer::new(None);
    let mut effect = preparer
        .prepare_write(
            &SubagentFileInspection {
                version: 1,
                effect_id: "snap-1".to_owned(),
                workspace_root: root,
                relative_path: "a.txt".to_owned(),
                expected_revision: "absent".to_owned(),
                current_content: None,
            },
            "immutable\n",
        )
        .unwrap();

    // Clone/snapshot is validated & owned by the client; mutating local copy afterwards has no effect.
    client.prepare(effect.clone(), None).await.unwrap();
    effect.postimage.content = "mutated-after-prepare\n".to_owned();
    let commit = client.commit("snap-1", None).await.unwrap();
    assert_eq!(commit.postimage_bytes, "immutable\n".len());
    assert_eq!(fs::read_to_string(dir.path().join("a.txt")).unwrap(), "immutable\n");
    client.close(None).await.unwrap();
}

/// ts: prepare snapshots before a caller can synchronously replace a valid alias
#[tokio::test]
async fn prepare_snapshots_before_a_caller_can_synchronously_replace_a_valid_alias() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_dir(&dir);
    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let preparer = SubagentFileMutationPreparer::new(None);
    let effect = preparer
        .prepare_write(
            &SubagentFileInspection {
                version: 1,
                effect_id: "alias-1".to_owned(),
                workspace_root: root,
                relative_path: "alias.txt".to_owned(),
                expected_revision: "absent".to_owned(),
                current_content: None,
            },
            "original\n",
        )
        .unwrap();
    let snapshot = effect.clone();
    client.prepare(snapshot, None).await.unwrap();
    let commit = client.commit("alias-1", None).await.unwrap();
    assert_eq!(commit.effect_digest, effect.effect_digest);
    assert_eq!(fs::read_to_string(dir.path().join("alias.txt")).unwrap(), "original\n");
    client.close(None).await.unwrap();
}

/// ts: a pre-aborted first request does not poison startup or close
#[tokio::test]
async fn a_pre_aborted_first_request_does_not_poison_startup_or_close() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_dir(&dir);
    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root,
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let aborted = CancellationToken::new();
    aborted.cancel();
    let err = client.inspect("pre-1", "missing.txt", Some(&aborted)).await.unwrap_err();
    assert_eq!(err.failure, SubagentFileMutatorFailure::Cancelled);
    assert_eq!(client.current_state(), MutatorClientStateKind::Idle);

    let insp = client.inspect("pre-2", "missing.txt", None).await.unwrap();
    assert_eq!(insp.expected_revision, "absent");
    client.cancel("pre-2", None).await.unwrap();
    client.close(None).await.unwrap();
}

/// ts: prepare validation remains a rejected Promise after synchronous snapshotting
#[tokio::test]
async fn prepare_validation_remains_a_rejected_promise_after_synchronous_snapshotting() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_dir(&dir);
    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root.clone(),
        binary: None,
        request_timeout_ms: None,
        effectful_request_timeout_ms: None,
        hooks: None,
        spawner: None,
    })
    .unwrap();

    let bad_effect = PreparedSubagentFileMutation {
        version: 1,
        effect_id: "bad-1".to_owned(),
        effect_digest: "0".repeat(64), // wrong digest
        operation: SubagentFileMutationOperation::Write,
        workspace_root: root,
        relative_path: "a.txt".to_owned(),
        expected_revision: "absent".to_owned(),
        postimage: SubagentFilePostimage { content: "hello".to_owned(), sha256: sha256_hex("hello"), bytes: 5 },
    };
    let err = client.prepare(bad_effect, None).await.unwrap_err();
    assert_eq!(err.failure, SubagentFileMutatorFailure::InvalidInput);
    client.close(None).await.unwrap();
}

/// ts: chunked unsolicited response lines fail before the queue can grow
#[tokio::test]
async fn chunked_unsolicited_response_lines_fail_before_the_queue_can_grow() {
    let dir = tempfile::tempdir().unwrap();
    let root = pin_dir(&dir);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = Arc::clone(&seen);

    let (spawner, killed) = scripted_spawner(move |server_stdin, mut server_stdout, kill_tok| {
        let seen = Arc::clone(&seen_clone);
        async move {
            let mut reader = BufReader::new(server_stdin);
            let mut line = String::new();
            let _ = reader.read_line(&mut line).await;
            seen.lock().unwrap().push(line.trim().to_owned());
            // Send ready + unsolicited lines before any response is requested.
            server_stdout.write_all(b"ready\nqueued-one\n").await.ok();
            server_stdout.write_all(b"queued-two\n").await.ok();
            kill_tok.cancelled().await;
            MutatorExit { exit_code: None, signal_code: Some("SIGKILL".to_owned()) }
        }
    });

    let client = SubagentFileMutatorClient::new(CreateSubagentFileMutatorClientOptions {
        workspace_root: root,
        binary: None,
        request_timeout_ms: Some(500),
        effectful_request_timeout_ms: Some(500),
        hooks: None,
        spawner: Some(spawner),
    })
    .unwrap();

    let first = client.inspect("unsol-1", "a.txt", None).await.unwrap_err();
    assert_eq!(first.failure, SubagentFileMutatorFailure::IoFailed);
    assert!(killed.load(Ordering::SeqCst));
    client.close(None).await.unwrap();
}

//! port-of: main/services/form-fill/artifacts-core.test.ts

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use aiden_computer_use::form_fill::artifacts::{
    FormFillArtifactFetcher, FormFillArtifactState, FormFillArtifactStore, FormFillArtifactStoreDeps, FormFillSupport,
    is_form_fill_supported, verify_form_fill_package,
};
use aiden_computer_use::form_fill::helper_client::{FormFillHelperError, FormFillHelperErrorCode, FormFillScoreResult};
use aiden_computer_use::form_fill::manifest::{
    FORM_FILL_MODEL_PACKAGE_DIR, FormFillArtifactFile, form_fill_artifact_files, form_fill_artifact_url,
    is_allowed_artifact_path,
};
use aiden_computer_use::form_fill::runtime::{FormFillHelperClientLike, FormFillRuntime, FormFillRuntimeDeps};
use aiden_computer_use::generation_gate::{
    ComputerUseGenerationGate, ComputerUseSettlementEntry, cancel_computer_use_and_settle,
};

type NoHook = fn() -> std::future::Ready<Result<(), String>>;

fn no_hook() -> Option<NoHook> {
    None
}

fn make_temp() -> TempDir {
    tempfile::Builder::new().prefix("form-fill-artifacts-").tempdir().unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Test manifest: same shape as the pinned one, small content so tests can
/// write real files whose hashes match — exercising the production verifier
/// end to end.
fn test_files() -> Vec<FormFillArtifactFile> {
    [("pkg/model.mlmodel", "model-bytes"), ("pkg/Data/weights/weight.bin", "weights"), ("LICENSE", "license")]
        .into_iter()
        .map(|(path, content)| FormFillArtifactFile {
            path: path.to_owned(),
            sha256: sha256_hex(content.as_bytes()),
            bytes: content.len() as u64,
        })
        .collect()
}

fn content_for(file_path: &str) -> &'static str {
    match file_path {
        "pkg/model.mlmodel" => "model-bytes",
        "pkg/Data/weights/weight.bin" => "weights",
        _ => "license",
    }
}

fn write_test_tree(root: &Path) {
    for file in test_files() {
        let full = root.join(&file.path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content_for(&file.path)).unwrap();
    }
}

fn supported_yes() -> Option<Arc<dyn Fn() -> FormFillSupport + Send + Sync>> {
    Some(Arc::new(|| FormFillSupport { supported: true, reason: None }))
}

fn store_deps(root_dir: PathBuf) -> FormFillArtifactStoreDeps {
    FormFillArtifactStoreDeps {
        root_dir,
        on_status_changed: None,
        fetcher: None,
        files: None,
        supported: None,
        now_ms: None,
        rename: None,
    }
}

/// `fetchImpl` stand-in: serves each pinned test file from memory, `byte_by_byte` streaming
/// one byte per chunk.
struct MemoryFetcher {
    byte_by_byte: bool,
}

#[async_trait]
impl FormFillArtifactFetcher for MemoryFetcher {
    async fn fetch_chunks(
        &self,
        url: &str,
        _cancel: CancellationToken,
        on_chunk: &mut (dyn for<'a> FnMut(&'a [u8]) -> Result<(), String> + Send),
    ) -> Result<(), String> {
        let content = if url.ends_with("model.mlmodel") {
            "model-bytes"
        } else if url.ends_with("weight.bin") {
            "weights"
        } else {
            "license"
        };
        if self.byte_by_byte {
            for byte in content.as_bytes() {
                on_chunk(std::slice::from_ref(byte))?;
            }
            Ok(())
        } else {
            on_chunk(content.as_bytes())
        }
    }
}

fn matches(pattern: &str, text: &str) -> bool {
    Regex::new(pattern).unwrap().is_match(text)
}

/// ts: verifyFormFillPackage accepts a tree matching the manifest
#[tokio::test]
async fn verify_form_fill_package_accepts_a_tree_matching_the_manifest() {
    let root = make_temp();
    write_test_tree(root.path());
    assert_eq!(verify_form_fill_package(root.path(), &test_files()), None);
}

/// ts: verifyFormFillPackage rejects missing files
#[tokio::test]
async fn verify_form_fill_package_rejects_missing_files() {
    let root = make_temp();
    write_test_tree(root.path());
    fs::remove_file(root.path().join("LICENSE")).unwrap();
    assert!(matches("missing", &verify_form_fill_package(root.path(), &test_files()).unwrap_or_default()));
}

/// ts: verifyFormFillPackage rejects unexpected files
#[tokio::test]
async fn verify_form_fill_package_rejects_unexpected_files() {
    let root = make_temp();
    write_test_tree(root.path());
    fs::write(root.path().join("extra.bin"), "x").unwrap();
    assert_eq!(
        verify_form_fill_package(root.path(), &test_files()).as_deref(),
        Some("The model package contains an unexpected file.")
    );
}

/// ts: verifyFormFillPackage rejects symlinks
#[tokio::test]
async fn verify_form_fill_package_rejects_symlinks() {
    let root = make_temp();
    write_test_tree(root.path());
    std::os::unix::fs::symlink("LICENSE", root.path().join("link.md")).unwrap();
    assert_eq!(
        verify_form_fill_package(root.path(), &test_files()).as_deref(),
        Some("The model package must not contain links.")
    );
}

/// ts: verifyFormFillPackage rejects hash mismatches and wrong sizes
#[tokio::test]
async fn verify_form_fill_package_rejects_hash_mismatches_and_wrong_sizes() {
    let root = make_temp();
    write_test_tree(root.path());
    fs::write(root.path().join("LICENSE"), "tampered").unwrap();
    assert!(matches(
        "unexpected size|checksum",
        &verify_form_fill_package(root.path(), &test_files()).unwrap_or_default()
    ));
    // Same size, different bytes → checksum failure specifically.
    fs::write(root.path().join("LICENSE"), "licenze").unwrap();
    assert!(matches("checksum", &verify_form_fill_package(root.path(), &test_files()).unwrap_or_default()));
}

/// ts: verifyFormFillPackage fails closed on an unreadable root
#[tokio::test]
async fn verify_form_fill_package_fails_closed_on_an_unreadable_root() {
    let parent = tempfile::tempdir().unwrap();
    let missing = parent.path().join("form-fill-missing");
    assert_eq!(
        verify_form_fill_package(&missing, &test_files()).as_deref(),
        Some("The model directory is unreadable.")
    );
}

/// ts: manifest requires the complete pinned file set with stable paths
#[test]
fn manifest_requires_the_complete_pinned_file_set_with_stable_paths() {
    let pinned = form_fill_artifact_files();
    assert_eq!(pinned.len(), 6);
    for file in &pinned {
        assert!(is_allowed_artifact_path(&file.path, &pinned), "{}", file.path);
        assert!(matches("^[0-9a-f]{64}$", &file.sha256));
        assert!(file.bytes > 0);
    }
    assert!(pinned.iter().any(|f| f.path == format!("{FORM_FILL_MODEL_PACKAGE_DIR}/Manifest.json")));
    assert!(!is_allowed_artifact_path("../escape", &pinned));
    assert!(!is_allowed_artifact_path("foo/../../bar", &pinned));
    assert!(!is_allowed_artifact_path("", &pinned));
    assert!(!is_allowed_artifact_path("cua_s1_forms_fp16_options32.mlpackage/evil.sh", &pinned));
    assert_eq!(
        form_fill_artifact_url("LICENSE"),
        "https://huggingface.co/FluidInference/cua-s1-forms-coreml/resolve/ca2113d260559ee5d2d6463900e39916936aca65/LICENSE"
    );
}

/// ts: isFormFillSupported gates on Apple silicon macOS 14.4+
#[test]
fn is_form_fill_supported_gates_on_apple_silicon_macos_14_4_plus() {
    assert!(is_form_fill_supported("darwin", "arm64", "14.4.0").supported);
    assert!(is_form_fill_supported("darwin", "arm64", "15.0.0").supported);
    assert!(!is_form_fill_supported("darwin", "x64", "15.0.0").supported);
    assert!(!is_form_fill_supported("darwin", "arm64", "14.3.0").supported);
    assert!(!is_form_fill_supported("linux", "x64", "6.8.0").supported);
    assert!(!is_form_fill_supported("win32", "x64", "10.0.0").supported);
}

/// ts: status is not-downloaded when the root has no verified package, no network
#[tokio::test]
async fn status_is_not_downloaded_when_the_root_has_no_verified_package_no_network() {
    let root = make_temp();
    let store = FormFillArtifactStore::new(store_deps(root.path().to_path_buf()));
    // The real platform gate decides; on an unsupported host it reports unsupported, which
    // is the correct behavior and still proves refresh() never touched the network.
    let status = store.refresh().await;
    assert!([FormFillArtifactState::NotDownloaded, FormFillArtifactState::Unsupported].contains(&status.state));
}

/// ts: downloads flush every byte and removal waits for cancellation without republishing
#[tokio::test]
async fn downloads_flush_every_byte_and_removal_waits_for_cancellation_without_republishing() {
    let root = make_temp();
    let model_root = root.path().join("model");
    let remove_at_preparing = Arc::new(AtomicBool::new(false));
    let removal: Arc<Mutex<Option<tokio::task::JoinHandle<Result<(), String>>>>> = Arc::new(Mutex::new(None));
    let store_cell: Arc<OnceLock<Arc<FormFillArtifactStore>>> = Arc::new(OnceLock::new());
    let (flag, slot, cell) = (Arc::clone(&remove_at_preparing), Arc::clone(&removal), Arc::clone(&store_cell));
    let store = Arc::new(FormFillArtifactStore::new(FormFillArtifactStoreDeps {
        files: Some(test_files()),
        supported: supported_yes(),
        fetcher: Some(Arc::new(MemoryFetcher { byte_by_byte: true })),
        on_status_changed: Some(Arc::new(move |status| {
            if flag.load(Ordering::SeqCst) && status.state == FormFillArtifactState::Preparing {
                let store = cell.get().unwrap();
                *slot.lock().unwrap() = Some(tokio::spawn(store.remove(no_hook())));
            }
        })),
        ..store_deps(model_root.clone())
    }));
    store_cell.set(Arc::clone(&store)).ok().unwrap();

    store.download().await.unwrap();
    assert_eq!(store.status().state, FormFillArtifactState::Ready);
    assert_eq!(verify_form_fill_package(&model_root, &test_files()), None);
    fs::create_dir_all(store.compiled_dir()).unwrap();
    fs::write(store.compiled_dir().join("generated.bin"), "compiled").unwrap();
    assert_eq!(verify_form_fill_package(&model_root, &test_files()), None);
    remove_at_preparing.store(true, Ordering::SeqCst);
    store.download().await.unwrap();
    let pending_removal = removal.lock().unwrap().take().expect("removal started at preparing");
    pending_removal.await.unwrap().unwrap();
    assert_eq!(store.status().state, FormFillArtifactState::NotDownloaded);
    assert_eq!(
        verify_form_fill_package(&model_root, &test_files()).as_deref(),
        Some("The model directory is unreadable.")
    );
}

/// ts: unparseable macOS version fails closed and the native package keeps its extension
#[test]
fn unparseable_macos_version_fails_closed_and_the_native_package_keeps_its_extension() {
    assert!(!is_form_fill_supported("darwin", "arm64", "unknown").supported);
    let ext = Path::new(FORM_FILL_MODEL_PACKAGE_DIR).extension().and_then(|e| e.to_str()).unwrap_or("");
    assert_eq!(format!(".{ext}"), ".mlpackage");
}

/// Fake helper for the preparation test: compiles wait on `gate`, ignoring cancellation like
/// the TypeScript fake.
struct GatedHelper {
    compiled_path: String,
    compiles: AtomicUsize,
    loads: AtomicUsize,
    started: Notify,
    gate: Notify,
}

#[async_trait]
impl FormFillHelperClientLike for GatedHelper {
    fn is_poisoned(&self) -> bool {
        false
    }

    async fn compile_model(
        &self,
        _model_path: &str,
        _destination_directory: &str,
        _cancel: Option<CancellationToken>,
    ) -> Result<String, FormFillHelperError> {
        self.compiles.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        self.gate.notified().await;
        Ok(self.compiled_path.clone())
    }

    async fn load_model(
        &self,
        _model_path: &str,
        _cancel: Option<CancellationToken>,
    ) -> Result<(), FormFillHelperError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn score(
        &self,
        _context: &str,
        _options: &[String],
        _cancel: Option<CancellationToken>,
    ) -> Result<FormFillScoreResult, FormFillHelperError> {
        Err(FormFillHelperError::new(FormFillHelperErrorCode::InternalFailure, "not part of this fake"))
    }

    async fn shutdown(&self) {}

    fn dispose(&self) {}
}

fn runtime_with(root: &Path, client: Arc<dyn FormFillHelperClientLike>) -> Arc<FormFillRuntime> {
    Arc::new(FormFillRuntime::new(
        Arc::new(FormFillArtifactStore::new(store_deps(root.join("source")))),
        FormFillRuntimeDeps {
            client_factory: Arc::new(move || Arc::clone(&client)),
            supported: Arc::new(|| FormFillSupport { supported: true, reason: None }),
            verify_package: Arc::new(|_| None),
        },
    ))
}

/// ts: concurrent runtime preparation compiles once and shutdown fences late compilation
#[tokio::test]
async fn concurrent_runtime_preparation_compiles_once_and_shutdown_fences_late_compilation() {
    let root = make_temp();
    let client = Arc::new(GatedHelper {
        compiled_path: root.path().join("compiled.mlmodelc").to_string_lossy().into_owned(),
        compiles: AtomicUsize::new(0),
        loads: AtomicUsize::new(0),
        started: Notify::new(),
        gate: Notify::new(),
    });
    let runtime = runtime_with(root.path(), Arc::clone(&client) as Arc<dyn FormFillHelperClientLike>);

    let caller = CancellationToken::new();
    let (r1, c1) = (Arc::clone(&runtime), caller.clone());
    let first = tokio::spawn(async move { r1.ensure_ready(Some(c1)).await });
    let r2 = Arc::clone(&runtime);
    let second = tokio::spawn(async move { r2.ensure_ready(None).await });
    client.started.notified().await;
    caller.cancel();
    assert!(first.await.unwrap().is_err());
    client.gate.notify_one();
    second.await.unwrap().unwrap();
    assert_eq!(client.compiles.load(Ordering::SeqCst), 1);
    assert_eq!(client.loads.load(Ordering::SeqCst), 1);
    runtime.shutdown().await;

    let r3 = Arc::clone(&runtime);
    let late = tokio::spawn(async move { r3.ensure_ready(None).await });
    client.started.notified().await;
    let stopped = runtime.shutdown();
    client.gate.notify_one();
    stopped.await;
    assert!(late.await.unwrap().is_err());
    assert_eq!(client.loads.load(Ordering::SeqCst), 1, "late compilation must not load after shutdown");
    runtime.shutdown().await;
}

/// Fake helper for the quit test: a first-use compile that would run for minutes until the
/// helper is killed.
struct QuitHelper {
    started: Notify,
    killed: Notify,
    disposed: AtomicUsize,
}

#[async_trait]
impl FormFillHelperClientLike for QuitHelper {
    fn is_poisoned(&self) -> bool {
        false
    }

    async fn compile_model(
        &self,
        _model_path: &str,
        _destination_directory: &str,
        _cancel: Option<CancellationToken>,
    ) -> Result<String, FormFillHelperError> {
        self.started.notify_one();
        // Killing the helper fails whatever it was working on.
        self.killed.notified().await;
        Err(FormFillHelperError::new(FormFillHelperErrorCode::Transport, "closed"))
    }

    async fn load_model(
        &self,
        _model_path: &str,
        _cancel: Option<CancellationToken>,
    ) -> Result<(), FormFillHelperError> {
        Ok(())
    }

    async fn score(
        &self,
        _context: &str,
        _options: &[String],
        _cancel: Option<CancellationToken>,
    ) -> Result<FormFillScoreResult, FormFillHelperError> {
        Err(FormFillHelperError::new(FormFillHelperErrorCode::InternalFailure, "not part of this fake"))
    }

    async fn shutdown(&self) {
        panic!("quit must not wait on a graceful helper shutdown");
    }

    fn dispose(&self) {
        self.disposed.fetch_add(1, Ordering::SeqCst);
        self.killed.notify_one();
    }
}

/// ts: disposing the runtime at quit stops the helper without waiting for a running compile
#[tokio::test]
async fn disposing_the_runtime_at_quit_stops_the_helper_without_waiting_for_a_running_compile() {
    let root = make_temp();
    let client = Arc::new(QuitHelper { started: Notify::new(), killed: Notify::new(), disposed: AtomicUsize::new(0) });
    let runtime = runtime_with(root.path(), Arc::clone(&client) as Arc<dyn FormFillHelperClientLike>);
    let r1 = Arc::clone(&runtime);
    let ready = tokio::spawn(async move { r1.ensure_ready(None).await });
    client.started.notified().await;
    runtime.dispose();
    assert!(ready.await.unwrap().is_err());
    assert_eq!(client.disposed.load(Ordering::SeqCst), 1);
    assert!(runtime.ensure_ready(None).await.is_err(), "the runtime stays closed after quit");
}

/// ts: removal immediately hides readiness and a prior refresh cannot resurrect it
#[tokio::test]
async fn removal_immediately_hides_readiness_and_a_prior_refresh_cannot_resurrect_it() {
    let root = make_temp();
    write_test_tree(root.path());
    let store = FormFillArtifactStore::new(FormFillArtifactStoreDeps {
        files: Some(test_files()),
        supported: supported_yes(),
        ..store_deps(root.path().to_path_buf())
    });
    store.refresh().await;
    assert_eq!(store.status().state, FormFillArtifactState::Ready);
    let refresh = store.refresh();
    let removal = store.remove(no_hook());
    assert_eq!(store.status().state, FormFillArtifactState::NotDownloaded);
    let (_, removed) = tokio::join!(refresh, removal);
    removed.unwrap();
    assert_eq!(store.status().state, FormFillArtifactState::NotDownloaded);
}

/// ts: a completed publish cannot advertise readiness after removal starts
#[tokio::test]
async fn a_completed_publish_cannot_advertise_readiness_after_removal_starts() {
    let parent = make_temp();
    let published = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let removing = Arc::new(AtomicBool::new(false));
    let states: Arc<Mutex<Vec<FormFillArtifactState>>> = Arc::new(Mutex::new(Vec::new()));
    let (published_c, gate_c, removing_c, states_c) =
        (Arc::clone(&published), Arc::clone(&gate), Arc::clone(&removing), Arc::clone(&states));
    let store = Arc::new(FormFillArtifactStore::new(FormFillArtifactStoreDeps {
        files: Some(test_files()),
        supported: supported_yes(),
        fetcher: Some(Arc::new(MemoryFetcher { byte_by_byte: false })),
        rename: Some(Arc::new(move |from, to| {
            let (published, gate) = (Arc::clone(&published_c), Arc::clone(&gate_c));
            Box::pin(async move {
                tokio::fs::rename(&from, &to).await?;
                if from.to_string_lossy().contains(".staging-") {
                    published.notify_one();
                    gate.notified().await;
                }
                Ok(())
            })
        })),
        on_status_changed: Some(Arc::new(move |status| {
            if removing_c.load(Ordering::SeqCst) {
                states_c.lock().unwrap().push(status.state);
            }
        })),
        ..store_deps(parent.path().join("model"))
    }));
    let downloader = Arc::clone(&store);
    let download = tokio::spawn(async move { downloader.download().await });
    published.notified().await;
    removing.store(true, Ordering::SeqCst);
    let removal = store.remove(no_hook());
    assert_eq!(store.status().state, FormFillArtifactState::NotDownloaded);
    gate.notify_one();
    let (downloaded, removed) = tokio::join!(download, removal);
    downloaded.unwrap().unwrap();
    removed.unwrap();
    assert!(!states.lock().unwrap().contains(&FormFillArtifactState::Ready));
    assert_eq!(store.status().state, FormFillArtifactState::NotDownloaded);
}

/// ts: removal preserves model files when the execution drain fails
#[tokio::test]
async fn removal_preserves_model_files_when_the_execution_drain_fails() {
    let root = make_temp();
    write_test_tree(root.path());
    let store = FormFillArtifactStore::new(FormFillArtifactStoreDeps {
        files: Some(test_files()),
        supported: supported_yes(),
        ..store_deps(root.path().to_path_buf())
    });
    let err = store.remove(Some(|| async { Err("execution still running".to_owned()) })).await.unwrap_err();
    assert!(matches("execution still running", &err), "{err}");
    assert_eq!(verify_form_fill_package(root.path(), &test_files()), None);
}

/// ts: real cancel-and-settle timeout leaves verified model files on disk
#[tokio::test]
async fn real_cancel_and_settle_timeout_leaves_verified_model_files_on_disk() {
    let root = make_temp();
    write_test_tree(root.path());
    let store = FormFillArtifactStore::new(FormFillArtifactStoreDeps {
        files: Some(test_files()),
        supported: supported_yes(),
        ..store_deps(root.path().to_path_buf())
    });
    // `active`: one stream that activated Computer Use and whose driver never settles.
    let active: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::from(["cu".to_owned()])));
    let err = store
        .remove(Some(move || async move {
            let initializations: Vec<(String, ComputerUseSettlementEntry)> = Vec::new();
            let (listed, present, cancelled) = (Arc::clone(&active), Arc::clone(&active), Arc::clone(&active));
            cancel_computer_use_and_settle::<_, fn() -> Vec<(String, ComputerUseSettlementEntry)>, _, _>(
                &ComputerUseGenerationGate::new(),
                move || {
                    let mut entries = initializations;
                    for id in listed.lock().unwrap().iter() {
                        entries.push((
                            id.clone(),
                            ComputerUseSettlementEntry {
                                computer_use_activated: true,
                                close_and_settle: Some(Box::new(|| {
                                    Box::pin(std::future::pending::<Result<(), String>>())
                                })),
                                completion: None,
                            },
                        ));
                    }
                    entries
                },
                move |id| present.lock().unwrap().contains(id),
                move |_| cancelled.lock().unwrap().clear(),
                Duration::from_millis(10),
            )
            .await
        }))
        .await
        .unwrap_err();
    assert!(matches("model was not removed", &err), "{err}");
    assert_eq!(verify_form_fill_package(root.path(), &test_files()), None);
}

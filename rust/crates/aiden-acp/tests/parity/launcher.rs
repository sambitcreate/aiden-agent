//! port-of: main/services/acp/launcher.test.ts

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use aiden_acp::errors::AcpHarnessError;
use aiden_acp::harness::{
    AcpHarnessDefinition, AcpHostPermission, AcpLaunchContext, AcpLaunchPurpose, AcpLaunchSpec, AcpModelProjection,
    AcpPlatformAsset, AcpPlatformKey, AcpRelease,
};
use aiden_acp::installer::{
    AcpDownloadResponse, AcpInstallerDependencies, AcpRuntimeInstaller, AcpRuntimeLease, build_stored_zip,
};
use aiden_acp::launcher::{
    AcpLaunchObservers, AcpLauncherOptions, AcpProcessLauncher, AcpRuntimeLauncher, hook_directory,
};
use aiden_acp::pid_ledger::AcpPidLedger;
use aiden_acp::protocol::{InitializeResponse, SessionConfigOption};
use aiden_pi_ai::Model;
use async_trait::async_trait;
use futures_util::stream;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct SleepDefinition {
    release: AcpRelease,
    prepare_gate: Option<Arc<Notify>>,
}

#[async_trait]
impl AcpHarnessDefinition for SleepDefinition {
    fn id(&self) -> &str {
        "fake"
    }
    fn label(&self) -> &str {
        "Fake"
    }
    fn publisher(&self) -> &str {
        "Fake"
    }
    fn api(&self) -> &str {
        "fake-acp"
    }
    fn agent_name(&self) -> &str {
        "fake-acp"
    }
    fn release(&self) -> &AcpRelease {
        &self.release
    }
    fn file_system(&self) -> bool {
        false
    }
    fn validate_initialize(&self, _initialize: &InitializeResponse, _expected_version: &str) -> Option<String> {
        None
    }
    async fn prepare_launch(&self, context: &AcpLaunchContext) -> Result<AcpLaunchSpec, AcpHarnessError> {
        if let Some(g) = &self.prepare_gate {
            g.notified().await;
        }
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), "/usr/bin:/bin".into());
        env.insert("RUN_TMP".into(), context.tmp_dir.clone());
        env.insert("HOOK".into(), context.browser_hook.clone().unwrap_or_default());
        Ok(AcpLaunchSpec { command: "/bin/sh".into(), args: vec!["-c".into(), "sleep 30".into()], env })
    }
    fn native_mode_for(&self, _permission: AcpHostPermission) -> Option<String> {
        None
    }
    fn fallback_models(&self) -> Vec<Model> {
        Vec::new()
    }
    fn project_models(&self, _options: &[SessionConfigOption]) -> AcpModelProjection {
        AcpModelProjection { models: Vec::new(), model_config_id: None }
    }
    fn native_model_id(&self, model: &Model, _reasoning: Option<&str>) -> String {
        model.id.clone()
    }
}

struct StubDeps(Vec<u8>);

#[async_trait]
impl AcpInstallerDependencies for StubDeps {
    async fn fetch(&self, _url: &str, _cancel: CancellationToken) -> Result<AcpDownloadResponse, String> {
        let data = self.0.clone();
        Ok(AcpDownloadResponse { status: 200, body: Some(Box::pin(stream::once(async move { Ok(data) }))) })
    }
    async fn free_bytes(&self, _directory: &Path) -> Result<u64, String> {
        Ok(10 * 1024 * 1024 * 1024)
    }
    async fn validate(&self, _: &Path, _: &AcpPlatformAsset, _: CancellationToken) -> Result<(), String> {
        Ok(())
    }
}

/// The launcher over a real, installed runtime: `launch()` acquires its lease from the installer
/// (TS: an installer stub whose `acquire()` counts `release()` calls; here the installer's live
/// lease count is the counter).
async fn make_launcher(
    state_dir: &Path,
    ledger: Arc<AcpPidLedger>,
    prepare_gate: Option<Arc<Notify>>,
) -> (AcpRuntimeLauncher, Arc<AcpRuntimeInstaller>) {
    let bin = b"#!/bin/sh\n";
    let zip = build_stored_zip(&[("srv", bin)]);
    let mut h = Sha256::new();
    h.update(&zip);
    let sha: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let mut platforms = BTreeMap::new();
    platforms.insert(
        AcpPlatformKey::DarwinArm64,
        AcpPlatformAsset {
            url: "https://example.com/r.zip".into(),
            sha256: sha,
            archive_bytes: zip.len() as u64,
            members: vec![aiden_acp::harness::AcpReleaseMember { name: "srv".into(), bytes: bin.len() as u64 }],
            executable: "srv".into(),
            args: Vec::new(),
        },
    );
    let release = AcpRelease { version: "1".into(), platforms };
    let installer = Arc::new(AcpRuntimeInstaller::new(
        release.clone(),
        Some(AcpPlatformKey::DarwinArm64),
        state_dir.join("rt"),
        Arc::new(StubDeps(zip)),
    ));
    installer.install().await.unwrap();
    let launcher = AcpRuntimeLauncher::new(AcpLauncherOptions {
        definition: Arc::new(SleepDefinition { release, prepare_gate }),
        installer: Arc::clone(&installer),
        state_dir: state_dir.to_path_buf(),
        tmp_root: state_dir.join("tmp"),
        ledger,
        browser_url_marker: Some("__MARK__".into()),
    });
    (launcher, installer)
}

/// ts: each process gets its own temp directory, a ledger entry and a lease, all released on dispose
#[cfg(unix)]
#[tokio::test]
async fn each_process_gets_its_own_temp_directory_a_ledger_entry_and_a_lease_all_released_on_dispose() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Arc::new(AcpPidLedger::new(dir.path().join("processes.json"), None, None));
    let (launcher, installer) = make_launcher(dir.path(), Arc::clone(&ledger), None).await;
    // Another holder keeps one lease, so a second release by dispose would show as a lost lease.
    let held = installer.acquire().unwrap();
    let launched = launcher
        .launch(AcpLaunchPurpose::Chat, &dir.path().to_string_lossy(), AcpLaunchObservers::default())
        .await
        .unwrap();
    assert_eq!(installer.lease_count(), 2, "the launch holds a lease from the installer");
    let run_dirs: Vec<String> = std::fs::read_dir(dir.path().join("tmp"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(run_dirs.len(), 1);
    assert!(run_dirs[0].starts_with("run-"));
    assert_eq!(ledger.snapshot().iter().map(|e| e.pid).collect::<Vec<_>>(), vec![launched.process().pid().unwrap()]);

    launched.dispose().await;
    launched.dispose().await;
    assert_eq!(installer.lease_count(), 1, "the lease is released exactly once");
    assert_eq!(std::fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    assert!(ledger.snapshot().is_empty());
    held.release();
}

/// ts: the browser hook prints the URL instead of opening anything
#[cfg(unix)]
#[tokio::test]
async fn the_browser_hook_prints_the_url_instead_of_opening_anything() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Arc::new(AcpPidLedger::new(dir.path().join("processes.json"), None, None));
    let (launcher, _installer) = make_launcher(dir.path(), ledger, None).await;
    let launched = launcher
        .launch(AcpLaunchPurpose::Auth, &dir.path().to_string_lossy(), AcpLaunchObservers::default())
        .await
        .unwrap();
    let hook = dir.path().join("hooks").join("capture-browser-url.sh");
    assert!(hook.exists());
    let contents = std::fs::read_to_string(&hook).unwrap();
    assert!(contents.contains(r#"printf '%s%s\n' '__MARK__' "$1" >&2"#), "{contents}");
    launched.dispose().await;
}

/// ts: sweep removes temp directories a crashed run left behind
#[tokio::test]
async fn sweep_removes_temp_directories_a_crashed_run_left_behind() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Arc::new(AcpPidLedger::new(dir.path().join("processes.json"), None, None));
    std::fs::create_dir_all(dir.path().join("tmp").join("run-abandoned")).unwrap();
    std::fs::create_dir_all(dir.path().join("tmp").join("keep-me")).unwrap();
    let (launcher, _installer) = make_launcher(dir.path(), ledger, None).await;
    launcher.sweep().await;
    let remaining: Vec<String> = std::fs::read_dir(dir.path().join("tmp"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(remaining, vec!["keep-me"]);
}

/// ts: the hook lives on a path BROWSER parsing cannot split
#[test]
fn the_hook_lives_on_a_path_browser_parsing_cannot_split() {
    assert_eq!(hook_directory("/state/aiden", Some("/tmp")), "/state/aiden/hooks");
    assert!(
        hook_directory("/Users/me/Library/Application Support/Aiden Agent/acp", Some("/tmp"))
            .starts_with("/tmp/aiden-acp-hooks-")
    );
    assert!(hook_directory("/odd:path", Some("/tmp")).starts_with("/tmp/"));
}

/// ts: quit stops every agent the launcher started, including sign-in agents no session owns
#[cfg(unix)]
#[tokio::test]
async fn quit_stops_every_agent_the_launcher_started_including_sign_in_agents_no_session_owns() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = Arc::new(AcpPidLedger::new(dir.path().join("processes.json"), None, None));
    let gate = Arc::new(Notify::new());
    let (launcher, installer) = make_launcher(dir.path(), Arc::clone(&ledger), Some(Arc::clone(&gate))).await;
    let launcher = Arc::new(launcher);
    let dir_s = dir.path().to_string_lossy().into_owned();
    // prepare_launch waits on the gate; a stored permit lets one launch through.
    gate.notify_one();
    let sign_in = launcher.launch(AcpLaunchPurpose::Auth, &dir_s, AcpLaunchObservers::default()).await.unwrap();
    gate.notify_one();
    let validation = launcher
        .launch_with(
            AcpLaunchPurpose::Validate,
            &dir_s,
            AcpLaunchObservers::default(),
            Some(AcpRuntimeLease::new(
                dir.path().to_path_buf(),
                AcpPlatformAsset {
                    url: String::new(),
                    sha256: String::new(),
                    archive_bytes: 0,
                    members: Vec::new(),
                    executable: String::new(),
                    args: Vec::new(),
                },
                "1".into(),
                || {},
            )),
        )
        .await
        .unwrap();
    assert_eq!(installer.lease_count(), 1, "only the sign-in launch took an installer lease");

    // A chat launch that is still starting (held in prepare_launch) when quit begins.
    let launcher_c = Arc::clone(&launcher);
    let cwd_s = dir_s.clone();
    let starting =
        tokio::spawn(
            async move { launcher_c.launch(AcpLaunchPurpose::Chat, &cwd_s, AcpLaunchObservers::default()).await },
        );
    while installer.lease_count() < 2 {
        tokio::task::yield_now().await;
    }
    let gate_c = Arc::clone(&gate);
    let release_starting = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        gate_c.notify_waiters();
    });
    launcher.shutdown().await;
    release_starting.await.unwrap();

    assert!(!sign_in.process().alive());
    assert!(!validation.process().alive());
    let late_starting = starting.await.unwrap();
    assert!(late_starting.is_err(), "a launch that finished starting after quit is refused");
    let late = launcher.launch(AcpLaunchPurpose::Chat, &dir_s, AcpLaunchObservers::default()).await;
    assert!(late.err().unwrap().message.contains("shutting down"));
    assert!(ledger.snapshot().is_empty());
    assert_eq!(std::fs::read_dir(dir.path().join("tmp")).unwrap().count(), 0);
    assert_eq!(installer.lease_count(), 0, "the chat leases are returned; the validation lease was an override");
}

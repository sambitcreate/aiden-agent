//! Regression test for `REV-C3-W4-3-01` / `REV-C2-W4-3-01`: proves that when the background
//! `arm_sweep` task evicts the sole idle ACP binding, it does NOT self-abort mid-`drop_binding()`
//! and allows yielding `bridge.close().await` + `launched.dispose().await` calls to finish cleanly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use, clippy::type_complexity)]

#[allow(dead_code)]
#[path = "parity/support.rs"]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_acp::errors::AcpHarnessError;
use aiden_acp::harness::AcpLaunchPurpose;
use aiden_acp::host::AcpHostRegistry;
use aiden_acp::launcher::{AcpLaunchObservers, AcpLaunchedProcess, AcpProcessLauncher};
use aiden_acp::process::AcpProcess;
use aiden_acp::runtime::{AcpHarnessRuntime, AcpRuntimeOptions};
use aiden_acp::session_store::AcpSessionStore;
use aiden_core::SweepPhase;
use aiden_pi_ai::SimpleStreamOptions;
use async_trait::async_trait;

use support::{
    FakeAgentShared, FakeDefinition, FakeLauncher, RecordingHost, fake_flash, make_transcript, user_message,
};

struct YieldingProcess {
    inner: Arc<dyn AcpLaunchedProcess>,
    disposed: Arc<AtomicUsize>,
}

#[async_trait]
impl AcpLaunchedProcess for YieldingProcess {
    fn process(&self) -> &Arc<AcpProcess> {
        self.inner.process()
    }

    async fn dispose(&self) {
        // Yield multiple times across Tokio scheduler ticks so any accidental self-abort of the
        // background sweep task would cancel this future before `disposed` increments.
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        self.inner.dispose().await;
        self.disposed.fetch_add(1, Ordering::SeqCst);
    }
}

struct YieldingLauncher {
    inner: Arc<FakeLauncher>,
    disposed: Arc<AtomicUsize>,
}

#[async_trait]
impl AcpProcessLauncher for YieldingLauncher {
    async fn launch(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
    ) -> Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError> {
        let inner = self.inner.launch(purpose, cwd, observers).await?;
        Ok(Arc::new(YieldingProcess { inner, disposed: Arc::clone(&self.disposed) }))
    }
}

#[tokio::test]
async fn background_arm_sweep_completes_async_dispose_when_evicting_sole_idle_binding() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = std::fs::canonicalize(tmp.path()).expect("canonical dir");
    let shared = FakeAgentShared::new();
    let disposed = Arc::new(AtomicUsize::new(0));
    let launcher: Arc<dyn AcpProcessLauncher> =
        Arc::new(YieldingLauncher { inner: Arc::new(FakeLauncher::new(shared)), disposed: Arc::clone(&disposed) });
    let hosts = AcpHostRegistry::new();
    let store = Arc::new(AcpSessionStore::new(dir.join("acp-sessions.json"), None));
    let runtime = AcpHarnessRuntime::new(
        Arc::new(FakeDefinition::default()),
        launcher,
        hosts.clone(),
        store,
        AcpRuntimeOptions { idle_timeout_ms: 40, ..AcpRuntimeOptions::default() },
    );

    let host = RecordingHost::new("chat-sole", &dir.to_string_lossy());
    let _reg = hosts.register(host.clone());
    assert_eq!(runtime.sweep_phase(), SweepPhase::Idle);

    // Run one turn to completion; `schedule_idle` arms the real background `arm_sweep` task.
    let stream = runtime.stream(
        &fake_flash(),
        make_transcript(vec![user_message("hello")], None, vec![]),
        SimpleStreamOptions { session_id: Some("chat-sole".to_owned()), ..Default::default() },
        None,
    );
    let _msg =
        tokio::task::spawn_blocking(move || stream.result().expect("stream finished")).await.expect("stream join");
    assert_eq!(runtime.live_count(), 1);
    assert_ne!(runtime.sweep_phase(), SweepPhase::Idle);

    // Wait for the background sweep task to reap the sole binding and finish yielding `dispose()`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while disposed.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(disposed.load(Ordering::SeqCst), 1, "arm_sweep must not self-abort before dispose().await finishes");
    assert_eq!(runtime.live_count(), 0);
    assert_eq!(runtime.sweep_phase(), SweepPhase::Idle);
    runtime.close().await;
}

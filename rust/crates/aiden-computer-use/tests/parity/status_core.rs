//! port-of: main/services/computer-use/status-core.test.ts

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_computer_use::contract::{CuaDriverError, CuaDriverToolInfo, computer_use_platform_supported};
use aiden_computer_use::driver::{CuaDriverCallOptions, CuaDriverHostLike, CuaDriverSessionLike};
use aiden_computer_use::fake_driver::{FakeCuaDriver, fake_health_report_result, fake_permissions_result};
use aiden_computer_use::platform::ComputerUseState;
use aiden_computer_use::status::{
    ComputerUseStatusDependencies, ComputerUseStatusService, RequestPermissionsOptions, StatusQueryOptions,
};
use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct FnDeps<E, H> {
    is_enabled: E,
    create_host: H,
}

#[async_trait]
impl<E, EFut, H, HFut> ComputerUseStatusDependencies for FnDeps<E, H>
where
    E: Fn() -> EFut + Send + Sync,
    EFut: std::future::Future<Output = Result<bool, CuaDriverError>> + Send,
    H: Fn(CancellationToken) -> HFut + Send + Sync,
    HFut: std::future::Future<Output = Result<Arc<dyn CuaDriverHostLike>, CuaDriverError>> + Send,
{
    async fn is_enabled(&self) -> Result<bool, CuaDriverError> {
        (self.is_enabled)().await
    }

    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        (self.create_host)(cancel).await
    }

    fn now_ms(&self) -> u64 {
        1_000
    }
}

struct HangingHost {
    shutdown_notify: Option<Arc<Notify>>,
    shutdowns: Arc<AtomicUsize>,
}

#[async_trait]
impl CuaDriverHostLike for HangingHost {
    async fn create_session(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        cancel.cancelled().await;
        Err(CuaDriverError::new("cancelled", "cancelled"))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
        if let Some(n) = &self.shutdown_notify {
            n.notified().await;
        }
        Ok(())
    }
}

struct BlockingPromptSession {
    prompts: Arc<AtomicUsize>,
    prompted: Arc<Notify>,
}

#[async_trait]
impl CuaDriverSessionLike for BlockingPromptSession {
    fn ready(&self) -> bool {
        true
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        BTreeMap::new()
    }

    async fn call_tool(
        &self,
        name: &str,
        args: Object,
        options: CuaDriverCallOptions,
    ) -> Result<Value, CuaDriverError> {
        if name == "health_report" {
            return Ok(fake_health_report_result(None));
        }
        if args.get("prompt") == Some(&Value::Bool(true)) {
            self.prompts.fetch_add(1, Ordering::SeqCst);
            self.prompted.notify_waiters();
        }
        if let Some(c) = options.cancel {
            c.cancelled().await;
        }
        Err(CuaDriverError::new("cancelled", "cancelled"))
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

struct BlockingPromptHost {
    prompts: Arc<AtomicUsize>,
    prompted: Arc<Notify>,
}

#[async_trait]
impl CuaDriverHostLike for BlockingPromptHost {
    async fn create_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        Ok(Arc::new(BlockingPromptSession { prompts: Arc::clone(&self.prompts), prompted: Arc::clone(&self.prompted) }))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        Ok(())
    }
}

/// ts: keeps the disabled beta inert without constructing a privileged host
#[tokio::test]
async fn keeps_disabled_beta_inert_without_constructing_host() {
    let hosts = Arc::new(AtomicUsize::new(0));
    let hosts_c = Arc::clone(&hosts);
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(false) },
        create_host: move |_| {
            let hosts = Arc::clone(&hosts_c);
            async move {
                hosts.fetch_add(1, Ordering::SeqCst);
                Err(CuaDriverError::new("unexpected", "must not run"))
            }
        },
    }));

    let status = service.status(StatusQueryOptions::default()).await.unwrap();
    assert_eq!(status.state, ComputerUseState::Disabled);
    assert!(!status.ready);
    assert_eq!(hosts.load(Ordering::SeqCst), 0);
}

/// ts: gates the helper at the exact macOS 14.4 boundary
#[test]
fn gates_helper_at_exact_macos_14_4_boundary() {
    assert!(!computer_use_platform_supported("darwin", "14.3.9"));
    assert!(computer_use_platform_supported("darwin", "14.4"));
    assert!(computer_use_platform_supported("darwin", "15.0"));
    assert!(!computer_use_platform_supported("linux", "14.4"));
    assert!(!computer_use_platform_supported("darwin", "unknown"));
}

/// ts: accepts only the pinned healthy driver with both macOS permissions
#[tokio::test]
async fn accepts_only_pinned_healthy_driver_with_both_macos_permissions() {
    let hosts = Arc::new(AtomicUsize::new(0));
    let fake = Arc::new(FakeCuaDriver::with_handler(|name, _| {
        if name == "health_report" {
            Ok(fake_health_report_result(None))
        } else {
            Ok(fake_permissions_result(true, true, None))
        }
    }));
    let service = Arc::new(ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: {
            let hosts = Arc::clone(&hosts);
            let fake = Arc::clone(&fake);
            move |_| {
                let hosts = Arc::clone(&hosts);
                let fake = Arc::clone(&fake);
                async move {
                    hosts.fetch_add(1, Ordering::SeqCst);
                    Ok(fake.host())
                }
            }
        },
    })));

    let (first, concurrent) =
        tokio::join!(service.status(StatusQueryOptions::default()), service.status(StatusQueryOptions::default()));
    let first = first.unwrap();
    let concurrent = concurrent.unwrap();
    let cached = service.status(StatusQueryOptions::default()).await.unwrap();
    assert_eq!(first.state, ComputerUseState::Ready);
    assert!(first.ready);
    assert_eq!(first.driver_version.as_deref(), Some("0.36.0"));
    assert_eq!(cached, first);
    assert_eq!(concurrent, first);
    assert_eq!(hosts.load(Ordering::SeqCst), 1);
    assert_eq!(fake.shutdowns(), 1);
    let calls: Vec<(String, Value)> =
        fake.calls().into_iter().map(|call| (call.name, Value::Object(call.args))).collect();
    assert_eq!(
        calls,
        vec![
            (
                "health_report".to_owned(),
                json!({ "include": ["binary_version", "platform_supported", "session_active"] })
            ),
            ("check_permissions".to_owned(), json!({ "prompt": false })),
        ]
    );
}

/// ts: invalidating an in-flight probe prevents stale readiness from crossing the global gate
#[tokio::test]
async fn invalidating_in_flight_probe_prevents_stale_readiness() {
    let enabled = Arc::new(AtomicBool::new(true));
    let hosts = Arc::new(AtomicUsize::new(0));
    let fake = Arc::new(FakeCuaDriver::default_macos_desktop());
    let service = Arc::new(ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: {
            let enabled = Arc::clone(&enabled);
            move || {
                let v = enabled.load(Ordering::SeqCst);
                async move { Ok(v) }
            }
        },
        create_host: {
            let hosts = Arc::clone(&hosts);
            let fake = Arc::clone(&fake);
            move |_| {
                let n = hosts.fetch_add(1, Ordering::SeqCst) + 1;
                let fake = Arc::clone(&fake);
                async move {
                    if n == 1 {
                        let h: Arc<dyn CuaDriverHostLike> =
                            Arc::new(HangingHost { shutdown_notify: None, shutdowns: Arc::new(AtomicUsize::new(0)) });
                        Ok(h)
                    } else {
                        Ok(fake.host())
                    }
                }
            }
        },
    })));

    let stale = tokio::spawn({
        let s = Arc::clone(&service);
        async move { s.status(StatusQueryOptions::default()).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    enabled.store(false, Ordering::SeqCst);
    service.invalidate();
    assert_eq!(service.status(StatusQueryOptions::default()).await.unwrap().state, ComputerUseState::Disabled);
    assert_eq!(stale.await.unwrap().state, ComputerUseState::Disabled);

    enabled.store(true, Ordering::SeqCst);
    service.invalidate();
    assert_eq!(service.status(StatusQueryOptions::default()).await.unwrap().state, ComputerUseState::Ready);
    assert_eq!(hosts.load(Ordering::SeqCst), 2);
}

/// ts: reports exact missing permissions and prompts only on an explicit request
#[tokio::test]
async fn reports_exact_missing_permissions_and_prompts_only_on_explicit_request() {
    let ax = Arc::new(AtomicBool::new(false));
    let fake = Arc::new(FakeCuaDriver::with_handler({
        let ax = Arc::clone(&ax);
        move |name, args| {
            if name == "health_report" {
                return Ok(fake_health_report_result(None));
            }
            if args.get("prompt") == Some(&Value::Bool(true)) {
                ax.store(true, Ordering::SeqCst);
            }
            Ok(fake_permissions_result(ax.load(Ordering::SeqCst), false, None))
        }
    }));
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: {
            let fake = Arc::clone(&fake);
            move |_| {
                let fake = Arc::clone(&fake);
                async move { Ok(fake.host()) }
            }
        },
    }));

    let initial = service.status(StatusQueryOptions::default()).await.unwrap();
    assert_eq!(initial.state, ComputerUseState::PermissionRequired);
    assert!(initial.can_request_permissions);
    assert_eq!(initial.permissions.accessibility, Some(false));
    assert!(initial.detail.contains("Accessibility and Screen Recording permissions are required"));

    let requested = service.request_permissions(RequestPermissionsOptions::default()).await.unwrap();
    assert_eq!(requested.state, ComputerUseState::PermissionRequired);
    assert_eq!(requested.permissions.accessibility, Some(true));
    assert_eq!(requested.permissions.screen_recording, Some(false));
    let prompts: Vec<bool> = fake
        .calls()
        .into_iter()
        .filter(|c| c.name == "check_permissions")
        .filter_map(|c| c.args.get("prompt").and_then(Value::as_bool))
        .collect();
    assert_eq!(prompts, vec![false, true, false]);
}

/// ts: a not-checked ScreenCaptureKit probe defers to the TCC preflight
#[tokio::test]
async fn not_checked_screencapturekit_probe_defers_to_tcc_preflight() {
    for (sr, expected) in [(true, ComputerUseState::Ready), (false, ComputerUseState::PermissionRequired)] {
        let fake = Arc::new(FakeCuaDriver::with_handler(move |name, _| {
            if name == "health_report" {
                Ok(fake_health_report_result(None))
            } else {
                Ok(fake_permissions_result(true, sr, None))
            }
        }));
        let service = ComputerUseStatusService::new(Arc::new(FnDeps {
            is_enabled: || async { Ok(true) },
            create_host: move |_| {
                let fake = Arc::clone(&fake);
                async move { Ok(fake.host()) }
            },
        }));
        let status = service.status(StatusQueryOptions::default()).await.unwrap();
        assert_eq!(status.state, expected);
        assert_eq!(status.permissions.screen_recording, Some(sr));
    }
}

/// ts: a malformed ScreenCaptureKit probe result fails closed
#[tokio::test]
async fn malformed_screencapturekit_probe_result_fails_closed() {
    let fake = Arc::new(FakeCuaDriver::with_handler(|name, _| {
        if name == "health_report" {
            Ok(fake_health_report_result(None))
        } else {
            let mut ovr = Object::new();
            ovr.insert("screen_recording_capturable", Value::from("ready"));
            Ok(fake_permissions_result(true, true, Some(&ovr)))
        }
    }));
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: move |_| {
            let fake = Arc::clone(&fake);
            async move { Ok(fake.host()) }
        },
    }));
    assert_eq!(service.status(StatusQueryOptions::default()).await.unwrap().state, ComputerUseState::Incompatible);
}

/// ts: a live ScreenCaptureKit probe that failed vetoes a stale preflight grant
#[tokio::test]
async fn live_screencapturekit_probe_that_failed_vetoes_stale_preflight() {
    let fake = Arc::new(FakeCuaDriver::with_handler(|name, _| {
        if name == "health_report" {
            Ok(fake_health_report_result(None))
        } else {
            let mut ovr = Object::new();
            ovr.insert("screen_recording_capturable", Value::Bool(false));
            Ok(fake_permissions_result(true, true, Some(&ovr)))
        }
    }));
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: move |_| {
            let fake = Arc::clone(&fake);
            async move { Ok(fake.host()) }
        },
    }));
    let status = service.status(StatusQueryOptions::default()).await.unwrap();
    assert_eq!(status.state, ComputerUseState::PermissionRequired);
    assert!(!status.ready);
    assert_eq!(status.permissions.screen_recording, Some(false));
}

/// ts: rejects a permission report that is not attributed to the pinned embedded host
#[tokio::test]
async fn rejects_permission_report_not_attributed_to_pinned_embedded_host() {
    let fake = Arc::new(FakeCuaDriver::with_handler(|name, _| {
        if name == "health_report" {
            Ok(fake_health_report_result(None))
        } else {
            let mut ovr = Object::new();
            ovr.insert(
                "source",
                json!({
                    "attribution": "caller",
                    "embedded": false,
                    "host_bundle_id": "com.example.other",
                    "disclaim_env": false
                }),
            );
            Ok(fake_permissions_result(true, true, Some(&ovr)))
        }
    }));
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: move |_| {
            let fake = Arc::clone(&fake);
            async move { Ok(fake.host()) }
        },
    }));
    assert_eq!(service.status(StatusQueryOptions::default()).await.unwrap().state, ComputerUseState::Incompatible);
}

/// ts: a delayed enabled snapshot cannot launch or cache a probe after gate invalidation
#[tokio::test]
async fn delayed_enabled_snapshot_cannot_launch_or_cache_after_invalidation() {
    let gate = Arc::new(Notify::new());
    let hosts = Arc::new(AtomicUsize::new(0));
    let fake = Arc::new(FakeCuaDriver::default_macos_desktop());
    let service = Arc::new(ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: {
            let gate = Arc::clone(&gate);
            move || {
                let gate = Arc::clone(&gate);
                async move {
                    gate.notified().await;
                    Ok(true)
                }
            }
        },
        create_host: {
            let hosts = Arc::clone(&hosts);
            let fake = Arc::clone(&fake);
            move |_| {
                let hosts = Arc::clone(&hosts);
                let fake = Arc::clone(&fake);
                async move {
                    hosts.fetch_add(1, Ordering::SeqCst);
                    Ok(fake.host())
                }
            }
        },
    })));

    let stale = tokio::spawn({
        let s = Arc::clone(&service);
        async move { s.status(StatusQueryOptions::default()).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    service.set_runtime_enabled(false);
    gate.notify_one();
    assert_eq!(stale.await.unwrap().state, ComputerUseState::Disabled);
    assert_eq!(hosts.load(Ordering::SeqCst), 0);
}

/// ts: permission prompting cannot resume after disable while a stale probe drains
#[tokio::test]
async fn permission_prompting_cannot_resume_after_disable_while_stale_probe_drains() {
    let hosts = Arc::new(AtomicUsize::new(0));
    let perm_calls = Arc::new(AtomicUsize::new(0));
    let release_shutdown = Arc::new(Notify::new());
    let fake = Arc::new(FakeCuaDriver::with_handler({
        let perm_calls = Arc::clone(&perm_calls);
        move |name, _| {
            if name == "health_report" {
                Ok(fake_health_report_result(None))
            } else {
                perm_calls.fetch_add(1, Ordering::SeqCst);
                Ok(fake_permissions_result(true, true, None))
            }
        }
    }));
    let service = Arc::new(ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: {
            let hosts = Arc::clone(&hosts);
            let release_shutdown = Arc::clone(&release_shutdown);
            let fake = Arc::clone(&fake);
            move |_| {
                let n = hosts.fetch_add(1, Ordering::SeqCst) + 1;
                let release_shutdown = Arc::clone(&release_shutdown);
                let fake = Arc::clone(&fake);
                async move {
                    if n == 1 {
                        let h: Arc<dyn CuaDriverHostLike> = Arc::new(HangingHost {
                            shutdown_notify: Some(release_shutdown),
                            shutdowns: Arc::new(AtomicUsize::new(0)),
                        });
                        Ok(h)
                    } else {
                        Ok(fake.host())
                    }
                }
            }
        },
    })));

    let stale = tokio::spawn({
        let s = Arc::clone(&service);
        async move { s.status(StatusQueryOptions::default()).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let request = tokio::spawn({
        let s = Arc::clone(&service);
        async move { s.request_permissions(RequestPermissionsOptions::default()).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    service.set_runtime_enabled(false);
    release_shutdown.notify_waiters();

    assert_eq!(request.await.unwrap().state, ComputerUseState::Disabled);
    assert_eq!(stale.await.unwrap().state, ComputerUseState::Disabled);
    assert_eq!(hosts.load(Ordering::SeqCst), 1);
    assert_eq!(perm_calls.load(Ordering::SeqCst), 0);
}

/// ts: caller cancellation rejects permission prompting without relaunching a helper
#[tokio::test]
async fn caller_cancellation_rejects_permission_prompting_without_relaunching() {
    let hosts = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(AtomicUsize::new(0));
    let prompted = Arc::new(Notify::new());
    let service = Arc::new(ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: {
            let hosts = Arc::clone(&hosts);
            let prompts = Arc::clone(&prompts);
            let prompted = Arc::clone(&prompted);
            move |_| {
                hosts.fetch_add(1, Ordering::SeqCst);
                let prompts = Arc::clone(&prompts);
                let prompted = Arc::clone(&prompted);
                async move {
                    let h: Arc<dyn CuaDriverHostLike> = Arc::new(BlockingPromptHost { prompts, prompted });
                    Ok(h)
                }
            }
        },
    })));

    let token = CancellationToken::new();
    let req = tokio::spawn({
        let s = Arc::clone(&service);
        let t = token.clone();
        async move { s.request_permissions(RequestPermissionsOptions { cancel: Some(t) }).await }
    });
    if prompts.load(Ordering::SeqCst) == 0 {
        prompted.notified().await;
    }
    token.cancel();
    let err = req.await.unwrap().unwrap_err();
    assert!(err.message.contains("document replaced") || err.message.contains("cancelled"), "{err:?}");
    tokio::task::yield_now().await;
    assert_eq!(hosts.load(Ordering::SeqCst), 1);
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
}

/// ts: shutdown aborts and awaits a probe-owned helper without permitting relaunch
#[tokio::test]
async fn shutdown_aborts_and_awaits_probe_owned_helper_without_relaunch() {
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let hosts = Arc::new(AtomicUsize::new(0));
    let service = Arc::new(ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: {
            let hosts = Arc::clone(&hosts);
            let shutdowns = Arc::clone(&shutdowns);
            move |_| {
                hosts.fetch_add(1, Ordering::SeqCst);
                let shutdowns = Arc::clone(&shutdowns);
                async move {
                    let h: Arc<dyn CuaDriverHostLike> = Arc::new(HangingHost { shutdown_notify: None, shutdowns });
                    Ok(h)
                }
            }
        },
    })));

    let probing = tokio::spawn({
        let s = Arc::clone(&service);
        async move { s.status(StatusQueryOptions::default()).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    service.shutdown().await;
    let _ = probing.await.unwrap();
    assert_eq!(hosts.load(Ordering::SeqCst), 1);
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
    assert_eq!(service.status(StatusQueryOptions::default()).await.unwrap().state, ComputerUseState::Error);
    assert_eq!(hosts.load(Ordering::SeqCst), 1);
}

/// ts: fails closed when health or permission payloads drift
#[tokio::test]
async fn fails_closed_when_health_or_permission_payloads_drift() {
    let fake = Arc::new(FakeCuaDriver::with_handler(|name, _| {
        if name == "health_report" {
            let mut ovr = Object::new();
            ovr.insert("driver_version", Value::from("0.8.3"));
            Ok(fake_health_report_result(Some(&ovr)))
        } else {
            Ok(fake_permissions_result(true, true, None))
        }
    }));
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: move |_| {
            let fake = Arc::clone(&fake);
            async move { Ok(fake.host()) }
        },
    }));

    let status = service.status(StatusQueryOptions::default()).await.unwrap();
    assert_eq!(status.state, ComputerUseState::Incompatible);
    assert!(!status.ready);
    assert!(!status.retryable);
}

/// ts: does not expose helper diagnostics through public readiness errors
#[tokio::test]
async fn does_not_expose_helper_diagnostics_through_public_readiness_errors() {
    let secret = "PRIVATE-BROKER-DIAGNOSTIC";
    let service = ComputerUseStatusService::new(Arc::new(FnDeps {
        is_enabled: || async { Ok(true) },
        create_host: move |_| async move {
            Err(CuaDriverError::new("host_identity_invalid", format!("signature failure: {secret}")))
        },
    }));

    let status = service.status(StatusQueryOptions::default()).await.unwrap();
    assert_eq!(status.state, ComputerUseState::ProductionBuildRequired);
    assert!(!status.detail.contains(secret));
}

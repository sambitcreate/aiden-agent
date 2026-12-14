//! port-of: main/services/computer-use/settings-core.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_analytics::report::set_analytics_reporter;
use aiden_computer_use::settings::{ComputerUseSettingsCoordinator, ComputerUseSettingsDependencies, IsCurrent};
use async_trait::async_trait;
use tokio::sync::Notify;

struct MockDeps {
    read_fn: Box<dyn Fn() -> Result<bool, String> + Send + Sync>,
    persist_fn: Box<
        dyn Fn(bool) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> + Send + Sync,
    >,
    runtime_fn: Box<dyn Fn(bool) + Send + Sync>,
    cancel_fn: Box<dyn Fn() + Send + Sync>,
}

#[async_trait]
impl ComputerUseSettingsDependencies for MockDeps {
    async fn read_persisted(&self) -> Result<bool, String> {
        (self.read_fn)()
    }

    async fn persist(&self, enabled: bool, _is_current: IsCurrent) -> Result<(), String> {
        (self.persist_fn)(enabled).await
    }

    fn set_runtime_enabled(&self, enabled: bool) {
        (self.runtime_fn)(enabled);
    }

    fn cancel_computer_use_generations(&self) {
        (self.cancel_fn)();
    }
}

fn always_current() -> IsCurrent {
    Arc::new(|| true)
}

/// The analytics reporter is process-wide, so this file's tests run one at a time like the TS
/// file does; a parallel enable would otherwise land in the analytics test's capture.
static SETTINGS_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// ts: disable closes and cancels the live gate before persistence settles
#[tokio::test]
async fn disable_closes_and_cancels_the_live_gate_before_persistence_settles() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let gate = Arc::new(Notify::new());
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: Box::new(|| Ok(true)),
        persist_fn: {
            let events = Arc::clone(&events);
            let gate = Arc::clone(&gate);
            Box::new(move |_| {
                let events = Arc::clone(&events);
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    events.lock().unwrap().push("persist".to_owned());
                    gate.notified().await;
                    Ok(())
                })
            })
        },
        runtime_fn: {
            let events = Arc::clone(&events);
            Box::new(move |enabled| events.lock().unwrap().push(format!("runtime:{enabled}")))
        },
        cancel_fn: {
            let events = Arc::clone(&events);
            Box::new(move || events.lock().unwrap().push("cancel".to_owned()))
        },
    }));

    let change = coordinator.set_enabled(false, always_current());
    assert_eq!(*events.lock().unwrap(), vec!["runtime:false", "cancel"]);
    let handle = tokio::spawn(change);
    tokio::task::yield_now().await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert_eq!(*events.lock().unwrap(), vec!["runtime:false", "cancel", "persist"]);
    gate.notify_one();
    handle.await.unwrap().unwrap();
}

/// ts: a rejected disable write remains fail-closed in memory
#[tokio::test]
async fn rejected_disable_write_remains_fail_closed_in_memory() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: Box::new(|| Ok(true)),
        persist_fn: Box::new(|_| Box::pin(async { Err("disk full".to_owned()) })),
        runtime_fn: {
            let events = Arc::clone(&events);
            Box::new(move |enabled| events.lock().unwrap().push(format!("runtime:{enabled}")))
        },
        cancel_fn: {
            let events = Arc::clone(&events);
            Box::new(move || events.lock().unwrap().push("cancel".to_owned()))
        },
    }));

    let err = coordinator.set_enabled(false, always_current()).await.unwrap_err();
    assert!(err.contains("disk full"));
    assert_eq!(*events.lock().unwrap(), vec!["runtime:false", "cancel"]);
}

/// ts: enable does not open the live gate until persistence succeeds
#[tokio::test]
async fn enable_does_not_open_live_gate_until_persistence_succeeds() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let gate = Arc::new(Notify::new());
    let runtime: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: Box::new(|| Ok(false)),
        persist_fn: {
            let gate = Arc::clone(&gate);
            Box::new(move |_| {
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    gate.notified().await;
                    Ok(())
                })
            })
        },
        runtime_fn: {
            let runtime = Arc::clone(&runtime);
            Box::new(move |enabled| runtime.lock().unwrap().push(enabled))
        },
        cancel_fn: Box::new(|| {}),
    }));

    let handle = tokio::spawn(coordinator.set_enabled(true, always_current()));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert!(runtime.lock().unwrap().is_empty());
    gate.notify_one();
    handle.await.unwrap().unwrap();
    assert_eq!(*runtime.lock().unwrap(), vec![true]);
}

/// ts: a document replaced during enable is rolled back and never opens the gate
#[tokio::test]
async fn document_replaced_during_enable_is_rolled_back_and_never_opens_gate() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let gate = Arc::new(Notify::new());
    let persisted: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let runtime: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let current = Arc::new(AtomicBool::new(true));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: Box::new(|| Ok(false)),
        persist_fn: {
            let persisted = Arc::clone(&persisted);
            let gate = Arc::clone(&gate);
            Box::new(move |enabled| {
                let persisted = Arc::clone(&persisted);
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    persisted.lock().unwrap().push(enabled);
                    if enabled {
                        gate.notified().await;
                    }
                    Ok(())
                })
            })
        },
        runtime_fn: {
            let runtime = Arc::clone(&runtime);
            Box::new(move |enabled| runtime.lock().unwrap().push(enabled))
        },
        cancel_fn: Box::new(|| {}),
    }));

    let cur_check: IsCurrent = {
        let current = Arc::clone(&current);
        Arc::new(move || current.load(Ordering::SeqCst))
    };
    let handle = tokio::spawn(coordinator.set_enabled(true, cur_check));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    current.store(false, Ordering::SeqCst);
    gate.notify_one();
    let err = handle.await.unwrap().unwrap_err();
    assert!(err.contains("no longer active"));
    assert_eq!(*persisted.lock().unwrap(), vec![true, false]);
    assert_eq!(*runtime.lock().unwrap(), vec![false]);
}

/// ts: shutdown drains a pending disable persistence transaction
#[tokio::test]
async fn shutdown_drains_pending_disable_persistence_transaction() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let gate = Arc::new(Notify::new());
    let drained = Arc::new(AtomicBool::new(false));
    let durable = Arc::new(AtomicBool::new(true));
    let coordinator = Arc::new(ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move || Ok(durable.load(Ordering::SeqCst)))
        },
        persist_fn: {
            let durable = Arc::clone(&durable);
            let gate = Arc::clone(&gate);
            Box::new(move |enabled| {
                let durable = Arc::clone(&durable);
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    gate.notified().await;
                    durable.store(enabled, Ordering::SeqCst);
                    Ok(())
                })
            })
        },
        runtime_fn: Box::new(|_| {}),
        cancel_fn: Box::new(|| {}),
    })));

    let disabling = tokio::spawn(coordinator.set_enabled(false, always_current()));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let shutdown = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        let drained = Arc::clone(&drained);
        async move {
            coordinator.shutdown().await.unwrap();
            drained.store(true, Ordering::SeqCst);
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert!(!drained.load(Ordering::SeqCst));
    gate.notify_one();
    disabling.await.unwrap().unwrap();
    shutdown.await.unwrap();
    assert!(drained.load(Ordering::SeqCst));
}

/// ts: shutdown seals the coordinator before draining and rejects later enables
#[tokio::test]
async fn shutdown_seals_coordinator_before_draining_and_rejects_later_enables() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let persisted: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let runtime: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: Box::new(|| Ok(false)),
        persist_fn: {
            let persisted = Arc::clone(&persisted);
            Box::new(move |enabled| {
                persisted.lock().unwrap().push(enabled);
                Box::pin(async { Ok(()) })
            })
        },
        runtime_fn: {
            let runtime = Arc::clone(&runtime);
            Box::new(move |enabled| runtime.lock().unwrap().push(enabled))
        },
        cancel_fn: Box::new(|| {}),
    }));

    coordinator.shutdown().await.unwrap();
    let err = coordinator.set_enabled(true, always_current()).await.unwrap_err();
    assert!(err.contains("shutting down"));
    assert!(persisted.lock().unwrap().is_empty());
    assert!(runtime.lock().unwrap().is_empty());
}

/// ts: an admitted disable remains durable after its renderer document exits
#[tokio::test]
async fn admitted_disable_remains_durable_after_renderer_document_exits() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let blocker = Arc::new(Notify::new());
    let persisted: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let durable = Arc::new(AtomicBool::new(true));
    let current = Arc::new(AtomicBool::new(true));
    let coordinator = Arc::new(ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move || Ok(durable.load(Ordering::SeqCst)))
        },
        persist_fn: {
            let persisted = Arc::clone(&persisted);
            let durable = Arc::clone(&durable);
            let blocker = Arc::clone(&blocker);
            Box::new(move |enabled| {
                let persisted = Arc::clone(&persisted);
                let durable = Arc::clone(&durable);
                let blocker = Arc::clone(&blocker);
                Box::pin(async move {
                    blocker.notified().await;
                    persisted.lock().unwrap().push(enabled);
                    durable.store(enabled, Ordering::SeqCst);
                    Ok(())
                })
            })
        },
        runtime_fn: Box::new(|_| {}),
        cancel_fn: Box::new(|| {}),
    })));

    let cur_check: IsCurrent = {
        let current = Arc::clone(&current);
        Arc::new(move || current.load(Ordering::SeqCst))
    };
    let disable = tokio::spawn(coordinator.set_enabled(false, cur_check));
    current.store(false, Ordering::SeqCst);
    let shutdown = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        async move { coordinator.shutdown().await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    blocker.notify_one();
    disable.await.unwrap().unwrap();
    shutdown.await.unwrap().unwrap();
    assert_eq!(*persisted.lock().unwrap(), vec![false]);
}

/// ts: shutdown fails closed when an admitted disable cannot become durable
#[tokio::test]
async fn shutdown_fails_closed_when_admitted_disable_cannot_become_durable() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let durable = Arc::new(AtomicBool::new(true));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move || Ok(durable.load(Ordering::SeqCst)))
        },
        persist_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move |enabled| {
                let durable = Arc::clone(&durable);
                Box::pin(async move {
                    if !enabled {
                        return Err("disk full".to_owned());
                    }
                    durable.store(enabled, Ordering::SeqCst);
                    Ok(())
                })
            })
        },
        runtime_fn: Box::new(|_| {}),
        cancel_fn: Box::new(|| {}),
    }));

    assert!(coordinator.set_enabled(false, always_current()).await.unwrap_err().contains("disk full"));
    assert!(coordinator.shutdown().await.unwrap_err().contains("disk full"));
    assert!(durable.load(Ordering::SeqCst));
}

/// ts: a cancelled quit can reopen the sealed settings coordinator
#[tokio::test]
async fn cancelled_quit_can_reopen_sealed_settings_coordinator() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let durable = Arc::new(AtomicBool::new(false));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move || Ok(durable.load(Ordering::SeqCst)))
        },
        persist_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move |enabled| {
                durable.store(enabled, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            })
        },
        runtime_fn: Box::new(|_| {}),
        cancel_fn: Box::new(|| {}),
    }));

    coordinator.shutdown().await.unwrap();
    coordinator.resume_after_cancelled_shutdown();
    coordinator.set_enabled(true, always_current()).await.unwrap();
    assert!(durable.load(Ordering::SeqCst));
}

/// ts: a stale enable cannot reopen runtime or cancel durability after a failed disable
#[tokio::test]
async fn stale_enable_cannot_reopen_runtime_or_cancel_durability_after_failed_disable() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let enable_write = Arc::new(Notify::new());
    let runtime: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let durable = Arc::new(AtomicBool::new(true));
    let current = Arc::new(AtomicBool::new(true));
    let reject_disable = Arc::new(AtomicBool::new(true));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: {
            let durable = Arc::clone(&durable);
            Box::new(move || Ok(durable.load(Ordering::SeqCst)))
        },
        persist_fn: {
            let durable = Arc::clone(&durable);
            let reject_disable = Arc::clone(&reject_disable);
            let enable_write = Arc::clone(&enable_write);
            Box::new(move |enabled| {
                let durable = Arc::clone(&durable);
                let reject_disable = Arc::clone(&reject_disable);
                let enable_write = Arc::clone(&enable_write);
                Box::pin(async move {
                    if !enabled && reject_disable.swap(false, Ordering::SeqCst) {
                        return Err("disk full".to_owned());
                    }
                    if enabled {
                        enable_write.notified().await;
                    }
                    durable.store(enabled, Ordering::SeqCst);
                    Ok(())
                })
            })
        },
        runtime_fn: {
            let runtime = Arc::clone(&runtime);
            Box::new(move |enabled| runtime.lock().unwrap().push(enabled))
        },
        cancel_fn: Box::new(|| {}),
    }));

    assert!(coordinator.set_enabled(false, always_current()).await.unwrap_err().contains("disk full"));
    let cur_check: IsCurrent = {
        let current = Arc::clone(&current);
        Arc::new(move || current.load(Ordering::SeqCst))
    };
    let enable = tokio::spawn(coordinator.set_enabled(true, cur_check));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    current.store(false, Ordering::SeqCst);
    enable_write.notify_one();
    assert!(enable.await.unwrap().unwrap_err().contains("no longer active"));
    assert!(!durable.load(Ordering::SeqCst));
    assert_eq!(*runtime.lock().unwrap(), vec![false, false]);
    coordinator.shutdown().await.unwrap();
    assert!(!durable.load(Ordering::SeqCst));
}

/// ts: turning Computer Use on counts once, not when it was already on and not when the write fails
#[tokio::test]
async fn turning_computer_use_on_counts_once() {
    let _serial = SETTINGS_SERIAL.lock().await;
    let sent: Arc<Mutex<Vec<(String, aiden_json::Object)>>> = Arc::new(Mutex::new(Vec::new()));
    let sent_clone = Arc::clone(&sent);
    set_analytics_reporter(
        Some(Arc::new(move |event, props| {
            sent_clone.lock().unwrap().push((event.to_owned(), props.cloned().unwrap_or_default()));
        })),
        None,
    );

    let persisted = Arc::new(AtomicBool::new(false));
    let fail_write = Arc::new(AtomicBool::new(true));
    let coordinator = ComputerUseSettingsCoordinator::new(Arc::new(MockDeps {
        read_fn: {
            let persisted = Arc::clone(&persisted);
            Box::new(move || Ok(persisted.load(Ordering::SeqCst)))
        },
        persist_fn: {
            let persisted = Arc::clone(&persisted);
            let fail_write = Arc::clone(&fail_write);
            Box::new(move |enabled| {
                let persisted = Arc::clone(&persisted);
                let fail_write = Arc::clone(&fail_write);
                Box::pin(async move {
                    if fail_write.load(Ordering::SeqCst) {
                        return Err("disk full".to_owned());
                    }
                    persisted.store(enabled, Ordering::SeqCst);
                    Ok(())
                })
            })
        },
        runtime_fn: Box::new(|_| {}),
        cancel_fn: Box::new(|| {}),
    }));

    assert!(coordinator.set_enabled(true, always_current()).await.unwrap_err().contains("disk full"));
    assert!(sent.lock().unwrap().is_empty());

    fail_write.store(false, Ordering::SeqCst);
    coordinator.set_enabled(true, always_current()).await.unwrap();
    coordinator.set_enabled(true, always_current()).await.unwrap();

    set_analytics_reporter(None, None);
    let recorded = sent.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, "computer_use_enabled");
    assert!(recorded[0].1.is_empty());
}

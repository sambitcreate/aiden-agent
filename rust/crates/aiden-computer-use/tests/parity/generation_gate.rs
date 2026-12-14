//! port-of: main/services/computer-use/generation-gate.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_computer_use::accessibility::{
    ComputerUseRefreshEvent, ComputerUseRefreshState, computer_use_readiness_ready, reduce_computer_use_refresh_state,
};
use aiden_computer_use::generation_gate::{
    ComputerUseActivationEntry, ComputerUseGenerationGate, ComputerUseSettlementEntry, activate_computer_use_stream,
    activated_computer_use_stream_ids, cancel_computer_use_maps_and_settle,
};
use tokio::sync::Notify;

/// ts: closing the global gate invalidates old activation snapshots
#[test]
fn closing_global_gate_invalidates_old_activation_snapshots() {
    let gate = ComputerUseGenerationGate::new();
    let before = gate.snapshot();
    assert!(gate.is_current(before));
    gate.close();
    assert!(!gate.is_current(before));
    assert!(gate.is_current(gate.snapshot()));
}

/// ts: global close selects only streams that used Computer Use, not every stream offered it
#[test]
fn global_close_selects_only_streams_that_used_computer_use() {
    let gate = ComputerUseGenerationGate::new();
    let snapshot = gate.snapshot();
    let ordinary: ComputerUseActivationEntry<()> = ComputerUseActivationEntry::default();
    let offered = ComputerUseActivationEntry { computer_use: Some(()), computer_use_activated: false };
    let mut used = ComputerUseActivationEntry { computer_use: Some(()), computer_use_activated: false };
    assert!(activate_computer_use_stream(&gate, snapshot, Some(&mut used)));
    let ids = activated_computer_use_stream_ids([("ordinary", &ordinary), ("offered", &offered), ("used", &used)]);
    assert_eq!(ids, vec!["used"]);
}

/// ts: a stream cannot start using Computer Use after a disable closed the gate
#[test]
fn stream_cannot_start_using_computer_use_after_disable_closed_gate() {
    let gate = ComputerUseGenerationGate::new();
    let snapshot = gate.snapshot();
    gate.close();
    let mut entry: ComputerUseActivationEntry<()> = ComputerUseActivationEntry::default();
    assert!(!activate_computer_use_stream(&gate, snapshot, Some(&mut entry)));
    assert!(!entry.computer_use_activated);
    assert!(!activate_computer_use_stream::<()>(&gate, gate.snapshot(), None));
}

/// ts: the disable path cancels a stream that called computer_use and spares one that never did
#[tokio::test]
async fn disable_path_cancels_activated_stream_and_spares_unactivated() {
    let gate = ComputerUseGenerationGate::new();
    let closed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let make_entry = |id: &str, activated: bool| {
        let closed = Arc::clone(&closed);
        let id = id.to_owned();
        ComputerUseSettlementEntry {
            computer_use_activated: activated,
            close_and_settle: Some(Box::new(move || {
                Box::pin(async move {
                    closed.lock().unwrap().push(id);
                    Ok(())
                })
            })),
            completion: Some(Box::pin(async { Ok(()) })),
        }
    };
    let mut active = BTreeMap::new();
    active.insert("chatting".to_owned(), make_entry("chatting", false));
    active.insert("computing".to_owned(), make_entry("computing", true));
    let mut initializations = BTreeMap::new();
    initializations.insert("starting".to_owned(), make_entry("starting", false));

    let cancelled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    cancel_computer_use_maps_and_settle(
        &gate,
        &mut initializations,
        &mut active,
        |id| cancelled.lock().unwrap().push(id.to_owned()),
        |_| false,
        Duration::from_millis(1000),
    )
    .await
    .unwrap();

    assert_eq!(*cancelled.lock().unwrap(), vec!["computing"]);
    assert_eq!(*closed.lock().unwrap(), vec!["computing"]);
    assert!(active.contains_key("chatting"));
    let mut spared: ComputerUseActivationEntry<()> = ComputerUseActivationEntry::default();
    assert!(!activate_computer_use_stream(&gate, 0, Some(&mut spared)));
}

/// ts: a fresh direct or background-query status clears a stale manual-retry error
#[test]
fn fresh_status_clears_stale_manual_retry_error() {
    let failed = reduce_computer_use_refresh_state(
        &ComputerUseRefreshState { refreshing: true, error: None },
        ComputerUseRefreshEvent::Failed { error: "helper failed".to_owned() },
    );
    assert_eq!(failed, ComputerUseRefreshState { refreshing: false, error: Some("helper failed".to_owned()) });
    assert_eq!(
        reduce_computer_use_refresh_state(&failed, ComputerUseRefreshEvent::Succeeded),
        ComputerUseRefreshState { refreshing: false, error: None }
    );
}

/// ts: a failed status query overrides stale cached readiness
#[test]
fn failed_status_query_overrides_stale_cached_readiness() {
    assert!(computer_use_readiness_ready(true, false));
    assert!(!computer_use_readiness_ready(true, true));
}

/// ts: cancel-and-settle waits for driver closure, generation completion and owner-map removal
#[tokio::test]
async fn cancel_and_settle_waits_for_driver_closure_completion_and_map_removal() {
    let driver = Arc::new(Notify::new());
    let generation = Arc::new(Notify::new());
    let gate = Arc::new(ComputerUseGenerationGate::new());
    let snapshot = gate.snapshot();
    let cancellations: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let settled = Arc::new(AtomicBool::new(false));

    let driver_c = Arc::clone(&driver);
    let gen_c = Arc::clone(&generation);
    let mut active = BTreeMap::new();
    active.insert(
        "cu".to_owned(),
        ComputerUseSettlementEntry {
            computer_use_activated: true,
            close_and_settle: Some(Box::new(move || {
                Box::pin(async move {
                    driver_c.notified().await;
                    Ok(())
                })
            })),
            completion: Some(Box::pin(async move {
                gen_c.notified().await;
                Ok(())
            })),
        },
    );
    let mut init = BTreeMap::new();
    let present = Arc::new(AtomicBool::new(true));

    let task = tokio::spawn({
        let gate = Arc::clone(&gate);
        let cancellations = Arc::clone(&cancellations);
        let settled = Arc::clone(&settled);
        let present = Arc::clone(&present);
        async move {
            cancel_computer_use_maps_and_settle(
                &gate,
                &mut init,
                &mut active,
                |id| cancellations.lock().unwrap().push(id.to_owned()),
                |_| present.load(Ordering::SeqCst),
                Duration::from_millis(1000),
            )
            .await
            .unwrap();
            settled.store(true, Ordering::SeqCst);
        }
    });

    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!gate.is_current(snapshot));
    assert_eq!(*cancellations.lock().unwrap(), vec!["cu"]);
    present.store(false, Ordering::SeqCst);
    generation.notify_one();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!settled.load(Ordering::SeqCst));
    driver.notify_one();
    task.await.unwrap();
    assert!(settled.load(Ordering::SeqCst));
}

/// ts: cancel-and-settle rejects timeout and teardown errors rather than authorizing deletion
#[tokio::test]
async fn cancel_and_settle_rejects_timeout_and_teardown_errors() {
    for fail_mode in [true, false] {
        let mut active = BTreeMap::new();
        active.insert(
            "cu".to_owned(),
            ComputerUseSettlementEntry {
                computer_use_activated: true,
                close_and_settle: Some(Box::new(move || {
                    if fail_mode {
                        Box::pin(async { Err("driver failed".to_owned()) })
                    } else {
                        Box::pin(async {
                            std::future::pending::<()>().await;
                            Ok(())
                        })
                    }
                })),
                completion: None,
            },
        );
        let mut init = BTreeMap::new();
        let err = cancel_computer_use_maps_and_settle(
            &ComputerUseGenerationGate::new(),
            &mut init,
            &mut active,
            |_| {},
            |_| false,
            Duration::from_millis(20),
        )
        .await
        .unwrap_err();
        assert!(err.contains("model was not removed"), "unexpected err: {err}");
    }
}

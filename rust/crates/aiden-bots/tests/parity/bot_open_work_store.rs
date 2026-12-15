//! port-of: main/services/bot-open-work/store.test.ts

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use aiden_bots::issues::store::bot_session_directory;
use aiden_bots::open_work::store::{
    BOT_OPEN_WORK_FILE, BOT_OPEN_WORK_STORE_LIMITS, BotOpenWorkOrigin, BotOpenWorkStore, BotOpenWorkStoreOptions,
    PeerReservationInput, PublicationGuard,
};
use aiden_bots::open_work::types::*;
use tempfile::tempdir;

fn uuid(n: u32) -> String {
    format!("10000000-0000-4000-8000-{n:012}")
}

fn unwrap_ok(res: BotOpenWorkResult) -> (String, String, bool, BotOpenWorkSnapshot) {
    match res {
        BotOpenWorkResult::Ok { mutation_id, item_id, replayed, snapshot, .. } => {
            (mutation_id, item_id.unwrap_or_default(), replayed, snapshot)
        }
        BotOpenWorkResult::Err { code, error, .. } => panic!("unexpected error {code:?}: {error}"),
    }
}

fn add_item(
    store: &BotOpenWorkStore,
    bot_id: &str,
    mut_id: String,
    title: &str,
) -> (String, String, BotOpenWorkSnapshot) {
    let rev = store.snapshot(bot_id).unwrap().revision;
    let (mid, item_id, _, snap) = unwrap_ok(
        store
            .mutate(
                bot_id,
                BotOpenWorkMutation::Add {
                    mutation_id: mut_id,
                    expected_revision: rev,
                    title: title.into(),
                    note: None,
                },
                "person",
                None,
            )
            .unwrap(),
    );
    (mid, item_id, snap)
}

/// ts: saved items and durable Undo survive reopen; a later edit fences the earlier Undo
#[test]
fn saved_items_and_durable_undo_survive_reopen_a_later_edit_fences_the_earlier_undo() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r1 = root.clone();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || r1.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    let (created_mid, _, created_snap) = add_item(&store, "bot:one", uuid(1), "Write the proposal");
    let item = created_snap.items[0].clone();

    let r2 = root.clone();
    let reopened = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || r2.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    assert_eq!(reopened.snapshot("bot:one").unwrap().undo[0].mutation_id, created_mid);

    let (edited_mid, _, _, edited_snap) = unwrap_ok(
        reopened
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Edit {
                    mutation_id: uuid(2),
                    id: item.id.clone(),
                    expected_revision: item.revision.clone(),
                    patch: BotOpenWorkEditPatch {
                        state: Some(BotOpenWorkState::Waiting),
                        waiting_reason: Some("Owner feedback".into()),
                        ..Default::default()
                    },
                },
                "person",
                None,
            )
            .unwrap(),
    );

    let conflict = reopened
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Undo {
                mutation_id: uuid(3),
                undo_of: created_mid,
                expected_revision: item.revision.clone(),
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(conflict.error_code(), Some(BotOpenWorkErrorCode::UndoConflict));

    let (_, _, _, undone_snap) = unwrap_ok(
        reopened
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Undo {
                    mutation_id: uuid(4),
                    undo_of: edited_mid,
                    expected_revision: edited_snap.items[0].revision.clone(),
                },
                "person",
                None,
            )
            .unwrap(),
    );
    assert_eq!(undone_snap.items[0].state, BotOpenWorkState::Open);
    assert_eq!(undone_snap.items[0].waiting_reason, None);
    assert_ne!(undone_snap.items[0].revision, item.revision);
    let file = bot_session_directory(&root, "bot:one").unwrap().join(BOT_OPEN_WORK_FILE);
    assert_eq!(fs::metadata(file).unwrap().mode() & 0o777, 0o600);
}

/// ts: Undo Add dismisses without losing its identity or stopping its execution
#[test]
fn undo_add_dismisses_without_losing_its_identity_or_stopping_its_execution() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    let (mid, item_id, snap) = add_item(&store, "bot:one", uuid(1), "Write the proposal");
    let (_, _, _, undone) = unwrap_ok(
        store
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Undo {
                    mutation_id: uuid(2),
                    undo_of: mid,
                    expected_revision: snap.items[0].revision.clone(),
                },
                "person",
                None,
            )
            .unwrap(),
    );
    assert_eq!(undone.items[0].id, item_id);
    assert_eq!(undone.items[0].state, BotOpenWorkState::Dismissed);
    assert_eq!(undone.items[0].last_stop, None);
}

/// ts: replayed identities do not repeat writes and a different payload cannot reuse one
#[test]
fn replayed_identities_do_not_repeat_writes_and_a_different_payload_cannot_reuse_one() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    let rev = store.snapshot("bot:one").unwrap().revision;
    let input = BotOpenWorkMutation::Add {
        mutation_id: uuid(1),
        expected_revision: rev.clone(),
        title: "Explicit task".into(),
        note: None,
    };
    let (_, id1, _, _) = unwrap_ok(store.mutate("bot:one", input.clone(), "person", None).unwrap());
    let (_, id2, replayed, snap2) = unwrap_ok(store.mutate("bot:one", input, "person", None).unwrap());
    assert!(replayed);
    assert_eq!(id2, id1);
    assert_eq!(snap2.items.len(), 1);

    let conflict = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Add {
                mutation_id: uuid(1),
                expected_revision: rev,
                title: "Another task".into(),
                note: None,
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(conflict.error_code(), Some(BotOpenWorkErrorCode::MutationConflict));

    let origin = BotOpenWorkOrigin {
        request_id: "person-1".into(),
        source: BotOpenWorkSource::Person { submission_id: Some("1".into()), entry_id: Some("2".into()) },
    };
    let rev_a = store.snapshot("bot:one").unwrap().revision;
    let (_, a_id, _, _) = unwrap_ok(
        store
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Add {
                    mutation_id: uuid(2),
                    expected_revision: rev_a,
                    title: "  Same responsibility  ".into(),
                    note: None,
                },
                "bot",
                Some(origin.clone()),
            )
            .unwrap(),
    );
    let rev_b = store.snapshot("bot:one").unwrap().revision;
    let (_, b_id, _, b_snap) = unwrap_ok(
        store
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Add {
                    mutation_id: uuid(3),
                    expected_revision: rev_b,
                    title: "same responsibility".into(),
                    note: None,
                },
                "bot",
                Some(origin),
            )
            .unwrap(),
    );
    assert_eq!(a_id, b_id);
    assert_eq!(b_snap.items.len(), 2);
}

/// ts: two editors cannot overwrite each other and another Bot cannot edit this record
#[test]
fn two_editors_cannot_overwrite_each_other_and_another_bot_cannot_edit_this_record() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    }));
    let (_, _, snap) = add_item(&store, "bot:one", uuid(1), "Write the proposal");
    let item = snap.items[0].clone();

    let s1 = store.clone();
    let s2 = store.clone();
    let id1 = item.id.clone();
    let rev1 = item.revision.clone();
    let id2 = item.id.clone();
    let rev2 = item.revision.clone();
    let t1 = thread::spawn(move || {
        s1.mutate(
            "bot:one",
            BotOpenWorkMutation::Edit {
                mutation_id: uuid(2),
                id: id1,
                expected_revision: rev1,
                patch: BotOpenWorkEditPatch { note: Some("first editor".into()), ..Default::default() },
            },
            "person",
            None,
        )
        .unwrap()
    });
    let t2 = thread::spawn(move || {
        s2.mutate(
            "bot:one",
            BotOpenWorkMutation::Edit {
                mutation_id: uuid(3),
                id: id2,
                expected_revision: rev2,
                patch: BotOpenWorkEditPatch { note: Some("second editor".into()), ..Default::default() },
            },
            "person",
            None,
        )
        .unwrap()
    });
    let results = [t1.join().unwrap(), t2.join().unwrap()];
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(results.iter().find(|r| !r.is_ok()).unwrap().error_code(), Some(BotOpenWorkErrorCode::Stale));

    let cross = store
        .mutate(
            "bot:other",
            BotOpenWorkMutation::Edit {
                mutation_id: uuid(4),
                id: item.id,
                expected_revision: item.revision,
                patch: BotOpenWorkEditPatch { note: Some("cross".into()), ..Default::default() },
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(cross.error_code(), Some(BotOpenWorkErrorCode::NotFound));
}

/// ts: active capacity refuses new work rather than dropping unfinished records
#[test]
fn active_capacity_refuses_new_work_rather_than_dropping_unfinished_records() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    for n in 0..BOT_OPEN_WORK_STORE_LIMITS.active {
        add_item(&store, "bot:one", uuid(n as u32 + 1), &format!("Task {n}"));
    }
    let rev = store.snapshot("bot:one").unwrap().revision;
    let full = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Add {
                mutation_id: uuid(999),
                expected_revision: rev,
                title: "One too many".into(),
                note: None,
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(full.error_code(), Some(BotOpenWorkErrorCode::ActiveFull));
    assert_eq!(store.snapshot("bot:one").unwrap().items.len(), 64);
}

/// ts: a deletion at publication fences the writer and later calls cannot resurrect the directory
#[test]
fn a_deletion_at_publication_fences_the_writer_and_later_calls_cannot_resurrect_the_directory() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let exists = Arc::new(AtomicBool::new(true));
    let reached = Arc::new((Mutex::new(false), Condvar::new()));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));

    let r1 = root.clone();
    let ex1 = exists.clone();
    let reached_c = reached.clone();
    let gate_c = gate.clone();
    let store = Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || r1.clone()),
        bot_exists: Box::new(move |_| Ok(ex1.load(Ordering::SeqCst))),
        now: None,
        id: None,
        before_publish: Some(Box::new(move |_| {
            {
                let mut f = reached_c.0.lock().unwrap();
                *f = true;
                reached_c.1.notify_all();
            }
            let mut g = gate_c.0.lock().unwrap();
            while !*g {
                g = gate_c.1.wait(g).unwrap();
            }
            Ok(())
        })),
    }));

    let s1 = store.clone();
    let rev = store.snapshot("bot:one").unwrap().revision;
    let writer = thread::spawn(move || {
        s1.mutate(
            "bot:one",
            BotOpenWorkMutation::Add {
                mutation_id: uuid(1),
                expected_revision: rev,
                title: "Blocked".into(),
                note: None,
            },
            "person",
            None,
        )
    });

    {
        let mut f = reached.0.lock().unwrap();
        while !*f {
            f = reached.1.wait(f).unwrap();
        }
    }
    exists.store(false, Ordering::SeqCst);
    {
        let mut g = gate.0.lock().unwrap();
        *g = true;
        gate.1.notify_all();
    }
    match writer.join().unwrap().unwrap() {
        BotOpenWorkResult::Err { code, error, .. } => {
            assert_eq!((code, error.as_str()), (BotOpenWorkErrorCode::Deleted, "This Bot is no longer available."));
        }
        written => panic!("a deleted Bot was written: {written:?}"),
    }
    store.forget_bot("bot:one").unwrap();
    assert!(store.snapshot("bot:one").unwrap_err().contains("no longer available"));
    assert!(!bot_session_directory(&root, "bot:one").unwrap().join(BOT_OPEN_WORK_FILE).exists());
}

/// ts: malformed storage is not replaced with an empty list
#[test]
fn malformed_storage_is_not_replaced_with_an_empty_list() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r1 = root.clone();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || r1.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    add_item(&store, "bot:one", uuid(1), "Write the proposal");
    let file = bot_session_directory(&root, "bot:one").unwrap().join(BOT_OPEN_WORK_FILE);
    fs::write(&file, "{broken").unwrap();
    assert!(store.snapshot("bot:one").is_err());
    assert!(
        store
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Add {
                    mutation_id: uuid(2),
                    expected_revision: "ow_0".into(),
                    title: "New".into(),
                    note: None,
                },
                "person",
                None,
            )
            .is_err()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "{broken");
}

/// ts: SIGKILL ${stage} publication and retry admits one logical item
#[test]
fn sigkill_before_and_after_publication_and_retry_admits_one_logical_item() {
    for stage in ["before", "after"] {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let initial = BotOpenWorkStore::initial_revision("bot:work");
        let mid = "10000000-0000-4000-8000-000000000001".to_owned();

        let r1 = root.clone();
        let crash_before = stage == "before";
        let crashed_store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
            profile_dir: Box::new(move || r1.clone()),
            bot_exists: Box::new(|_| Ok(true)),
            now: None,
            id: None,
            before_publish: if crash_before {
                Some(Box::new(|_| Err("simulated crash before rename".into())))
            } else {
                None
            },
        });
        let _ = crashed_store.mutate(
            "bot:work",
            BotOpenWorkMutation::Add {
                mutation_id: mid.clone(),
                expected_revision: initial.clone(),
                title: "Keep this task across a crash".into(),
                note: None,
            },
            "person",
            None,
        );

        let r2 = root.clone();
        let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
            profile_dir: Box::new(move || r2.clone()),
            bot_exists: Box::new(|_| Ok(true)),
            now: None,
            id: None,
            before_publish: None,
        });
        let snap = store.snapshot("bot:work").unwrap();
        assert_eq!(snap.items.len(), if stage == "before" { 0 } else { 1 });

        let (_, _, replayed, retry_snap) = unwrap_ok(
            store
                .mutate(
                    "bot:work",
                    BotOpenWorkMutation::Add {
                        mutation_id: mid,
                        expected_revision: initial,
                        title: "Keep this task across a crash".into(),
                        note: None,
                    },
                    "person",
                    None,
                )
                .unwrap(),
        );
        assert_eq!(retry_snap.items.len(), 1);
        assert_eq!(replayed, stage == "after");
    }
}

/// ts: terminal history protects current Undo and refuses overflow instead of losing a reversible item
#[test]
fn terminal_history_protects_current_undo_and_refuses_overflow_instead_of_losing_a_reversible_item() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    for n in 0..128u32 {
        let (_, item_id, snap) = add_item(&store, "bot:one", uuid(n * 2 + 1), &format!("Finished task {n}"));
        let item = snap.items.iter().find(|i| i.id == item_id).unwrap();
        unwrap_ok(
            store
                .mutate(
                    "bot:one",
                    BotOpenWorkMutation::Edit {
                        mutation_id: uuid(n * 2 + 2),
                        id: item.id.clone(),
                        expected_revision: item.revision.clone(),
                        patch: BotOpenWorkEditPatch { state: Some(BotOpenWorkState::Done), ..Default::default() },
                    },
                    "person",
                    None,
                )
                .unwrap(),
        );
    }
    let (_, active_id, snap) = add_item(&store, "bot:one", uuid(900), "Keep this unfinished");
    let item = snap.items.iter().find(|i| i.id == active_id).unwrap();
    let blocked = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Edit {
                mutation_id: uuid(901),
                id: item.id.clone(),
                expected_revision: item.revision.clone(),
                patch: BotOpenWorkEditPatch { state: Some(BotOpenWorkState::Done), ..Default::default() },
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(blocked.error_code(), Some(BotOpenWorkErrorCode::HistoryFull));

    let refused_stop = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::StopAndDismiss {
                mutation_id: uuid(902),
                id: item.id.clone(),
                expected_revision: item.revision.clone(),
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(refused_stop.error_code(), Some(BotOpenWorkErrorCode::HistoryFull));

    let current = store.snapshot("bot:one").unwrap();
    let kept = current.items.iter().find(|i| i.id == active_id).unwrap();
    assert_eq!(kept.last_stop, None);
    assert_eq!(kept.state, BotOpenWorkState::Open);
    assert_eq!(current.items.iter().filter(|i| i.state == BotOpenWorkState::Done).count(), 128);
}

/// ts: the 24-hour retry window is bounded and does not evict a live mutation identity
#[test]
fn the_24_hour_retry_window_is_bounded_and_does_not_evict_a_live_mutation_identity() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clock = Arc::new(AtomicI64::new(1_000));
    let c1 = clock.clone();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: Some(Box::new(move || c1.load(Ordering::SeqCst))),
        id: None,
        before_publish: None,
    });
    let (created_mid, _, snap) = add_item(&store, "bot:one", uuid(1), "Write the proposal");
    let mut current = snap.items[0].clone();
    for n in 1..512u32 {
        let (_, _, _, edited) = unwrap_ok(
            store
                .mutate(
                    "bot:one",
                    BotOpenWorkMutation::Edit {
                        mutation_id: uuid(n + 1),
                        id: current.id.clone(),
                        expected_revision: current.revision.clone(),
                        patch: BotOpenWorkEditPatch { note: Some(format!("Revision {n}")), ..Default::default() },
                    },
                    "person",
                    None,
                )
                .unwrap(),
        );
        current = edited.items[0].clone();
    }
    let full = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Edit {
                mutation_id: uuid(600),
                id: current.id.clone(),
                expected_revision: current.revision.clone(),
                patch: BotOpenWorkEditPatch { note: Some("overflow".into()), ..Default::default() },
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(full.error_code(), Some(BotOpenWorkErrorCode::ReceiptsFull));
    assert_eq!(store.snapshot("bot:one").unwrap().items[0].note, "Revision 511");

    clock.fetch_add(86_400_001, Ordering::SeqCst);
    let expired = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Undo {
                mutation_id: uuid(601),
                undo_of: created_mid,
                expected_revision: current.revision.clone(),
            },
            "person",
            None,
        )
        .unwrap();
    assert_eq!(expired.error_code(), Some(BotOpenWorkErrorCode::UndoExpired));

    let (_, _, _, saved) = unwrap_ok(
        store
            .mutate(
                "bot:one",
                BotOpenWorkMutation::Edit {
                    mutation_id: uuid(602),
                    id: current.id,
                    expected_revision: current.revision,
                    patch: BotOpenWorkEditPatch { note: Some("after expiry".into()), ..Default::default() },
                },
                "person",
                None,
            )
            .unwrap(),
    );
    assert_eq!(saved.items[0].note, "after expiry");
}

/// ts: peer slots reserve active capacity before admission, survive reopen and never overwrite a person's later edit
#[test]
fn peer_slots_reserve_active_capacity_before_admission_survive_reopen_and_never_overwrite_a_persons_later_edit() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let r1 = root.clone();
    let store1 = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || r1.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    let input = PeerReservationInput {
        exchange_id: "peer_exchange".into(),
        role: "incoming".into(),
        peer_bot_id: "bot:two".into(),
        title: "Delegated responsibility".into(),
        expires_at: 2_000_000_000_000,
        submission_id: None,
        entry_id: None,
    };
    store1.reserve_peer("bot:one", input.clone(), None).unwrap();
    assert!(store1.snapshot("bot:one").unwrap().items.is_empty());

    let r2 = root.clone();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || r2.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    store.reserve_peer("bot:one", input.clone(), None).unwrap();
    assert_eq!(store.peer_reservations("bot:one").unwrap().len(), 1);
    for n in 0..63u32 {
        add_item(&store, "bot:one", uuid(n + 1), &format!("Other {n}"));
    }
    let mut overflow = input.clone();
    overflow.exchange_id = "peer_overflow".into();
    assert!(store.reserve_peer("bot:one", overflow, None).unwrap_err().contains("64 active"));
    assert_eq!(store.peer_reservations("bot:one").unwrap().len(), 1);

    store.activate_peer("bot:one", &input.exchange_id, Some(("17".into(), "18".into())), None).unwrap();
    let item = store
        .snapshot("bot:one")
        .unwrap()
        .items
        .into_iter()
        .find(|i| matches!(i.source, BotOpenWorkSource::Peer { .. }))
        .unwrap();
    assert_eq!(item.state, BotOpenWorkState::Waiting);

    store.complete_peer("bot:one", &input.exchange_id, "failed", 1_700_000_000_100, None).unwrap();
    let rev = store.snapshot("bot:one").unwrap().revision;
    store.complete_peer("bot:one", &input.exchange_id, "failed", 1_700_000_000_100, None).unwrap();
    assert_eq!(store.snapshot("bot:one").unwrap().revision, rev);

    let item = store.snapshot("bot:one").unwrap().items.into_iter().find(|i| i.id == item.id).unwrap();
    let res = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Edit {
                mutation_id: uuid(500),
                id: item.id.clone(),
                expected_revision: item.revision,
                patch: BotOpenWorkEditPatch {
                    state: Some(BotOpenWorkState::Open),
                    title: Some("Owner's revised responsibility".into()),
                    ..Default::default()
                },
            },
            "person",
            None,
        )
        .unwrap();
    assert!(res.is_ok());

    store.complete_peer("bot:one", &input.exchange_id, "completed", 1_700_000_000_200, None).unwrap();
    let final_item = store.snapshot("bot:one").unwrap().items.into_iter().find(|i| i.id == item.id).unwrap();
    assert_eq!(final_item.state, BotOpenWorkState::Open);
    assert_eq!(final_item.title, "Owner's revised responsibility");
    assert_eq!(final_item.completion, None);
}

struct IncarnationGuard(Arc<Mutex<String>>);
impl PublicationGuard for IncarnationGuard {
    fn assert_current(&self) -> Result<(), String> {
        if *self.0.lock().unwrap() != "original" {
            return Err("Previous Bot identity".to_owned());
        }
        Ok(())
    }
}

/// ts: peer reservation, activation and completion recheck the original identity at atomic publication
#[test]
fn peer_reservation_activation_and_completion_recheck_the_original_identity_at_atomic_publication() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let incarnation = Arc::new(Mutex::new("original".to_owned()));
    let retire = Arc::new(AtomicBool::new(false));
    let inc_c = incarnation.clone();
    let ret_c = retire.clone();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: Some(Box::new(move |_| {
            if ret_c.load(Ordering::SeqCst) {
                *inc_c.lock().unwrap() = "replacement".to_owned();
            }
            Ok(())
        })),
    });
    let guard = IncarnationGuard(incarnation.clone());
    let input = PeerReservationInput {
        exchange_id: "private-exchange".into(),
        role: "incoming".into(),
        peer_bot_id: "peer-bot".into(),
        title: "Old private task".into(),
        expires_at: 2_000_000_000_000,
        submission_id: None,
        entry_id: None,
    };

    retire.store(true, Ordering::SeqCst);
    assert!(store.reserve_peer("bot:one", input.clone(), Some(&guard)).unwrap_err().contains("Previous Bot identity"));
    assert!(store.peer_reservations("bot:one").unwrap().is_empty());

    retire.store(false, Ordering::SeqCst);
    *incarnation.lock().unwrap() = "original".to_owned();
    store.reserve_peer("bot:one", input.clone(), Some(&guard)).unwrap();

    retire.store(true, Ordering::SeqCst);
    assert!(
        store
            .activate_peer("bot:one", &input.exchange_id, None, Some(&guard))
            .unwrap_err()
            .contains("Previous Bot identity")
    );
    assert!(store.snapshot("bot:one").unwrap().items.is_empty());

    retire.store(false, Ordering::SeqCst);
    *incarnation.lock().unwrap() = "original".to_owned();
    store.activate_peer("bot:one", &input.exchange_id, None, Some(&guard)).unwrap();

    retire.store(true, Ordering::SeqCst);
    assert!(
        store
            .complete_peer("bot:one", &input.exchange_id, "completed", 1_700_000_000_100, Some(&guard))
            .unwrap_err()
            .contains("Previous Bot identity")
    );
    assert_eq!(store.snapshot("bot:one").unwrap().items[0].state, BotOpenWorkState::Waiting);

    retire.store(false, Ordering::SeqCst);
    *incarnation.lock().unwrap() = "original".to_owned();
    store.complete_peer("bot:one", &input.exchange_id, "completed", 1_700_000_000_100, Some(&guard)).unwrap();
    assert_eq!(store.snapshot("bot:one").unwrap().items[0].state, BotOpenWorkState::Done);
}

/// Rust-only: the file sits where the TS app keeps it, the default clock is the real one, and a
/// record the parser refuses stops the store instead of being repaired.
#[test]
fn the_file_is_the_apps_own_and_a_record_it_cannot_vouch_for_is_refused() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    });
    let (_, _, snapshot) = add_item(&store, "bot:one", uuid(1), "Write the proposal");
    assert!(snapshot.items[0].created_at > 1_760_000_000_000);
    let file = dir.path().join("bots/bot~3aone/open-work.json");
    let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    for (pointer, value) in [
        ("/receipts/0/signature", serde_json::json!("nope")),
        ("/receipts/0/private", serde_json::json!("/path")),
        ("/items/0/title", serde_json::json!("x".repeat(161))),
        ("/items/0/execution", serde_json::json!({ "state": "running", "canStop": true })),
        ("/items/0/source", serde_json::json!({ "kind": "person", "submissionId": "10" })),
        ("/items/0/lastStop", serde_json::json!({ "mutationId": uuid(9), "state": "requested", "requestedAt": 1 })),
        ("/botId", serde_json::json!("bot:two")),
    ] {
        let mut changed = saved.clone();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        changed.pointer_mut(parent).unwrap()[key] = value;
        fs::write(&file, changed.to_string()).unwrap();
        assert!(store.snapshot("bot:one").is_err(), "{pointer}");
        assert_eq!(fs::read_to_string(&file).unwrap(), changed.to_string());
    }
    fs::write(&file, saved.to_string()).unwrap();
    assert_eq!(store.snapshot("bot:one").unwrap().items.len(), 1);
}

//! port-of: main/services/bot-open-work/service.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_bots::open_work::service::{BotOpenWorkService, BotOpenWorkServiceOptions};
use aiden_bots::open_work::stop::{
    BotLinkedInput, BotLinkedWorkExecutionPort, BotLinkedWorkInspection, BotLinkedWorkStopOutcome,
};
use aiden_bots::open_work::store::{BotOpenWorkOrigin, BotOpenWorkStore, BotOpenWorkStoreOptions};
use aiden_bots::open_work::types::*;
use tempfile::tempdir;

fn uuid(n: u32) -> String {
    format!("10000000-0000-4000-8000-{n:012}")
}

struct FlakyStopExecution {
    executing: Arc<AtomicBool>,
    effects: Arc<AtomicUsize>,
    fail_pub: Arc<AtomicBool>,
}

impl BotLinkedWorkExecutionPort for FlakyStopExecution {
    fn inspect(&self, _: &str, _: BotLinkedInput<'_>) -> Result<BotLinkedWorkInspection, String> {
        if self.executing.load(Ordering::SeqCst) {
            Ok(BotLinkedWorkInspection::Running { task_id: "3".into(), input_submission_ids: vec!["1".into()] })
        } else {
            Ok(BotLinkedWorkInspection::Terminal { result_entry_id: None, stopped: true })
        }
    }
    fn stop(&self, _: &str, _: BotLinkedInput<'_>, _: Option<&str>) -> Result<BotLinkedWorkStopOutcome, String> {
        if !self.executing.load(Ordering::SeqCst) {
            return Ok(BotLinkedWorkStopOutcome::AlreadyFinished);
        }
        self.effects.fetch_add(1, Ordering::SeqCst);
        self.executing.store(false, Ordering::SeqCst);
        self.fail_pub.store(true, Ordering::SeqCst);
        Ok(BotLinkedWorkStopOutcome::Stopped)
    }
}

/// ts: a lost Stop acknowledgement survives reopen and retry does not repeat the external effect
#[test]
fn a_lost_stop_acknowledgement_survives_reopen_and_retry_does_not_repeat_the_external_effect() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let fail_pub = Arc::new(AtomicBool::new(false));
    let executing = Arc::new(AtomicBool::new(true));
    let effects = Arc::new(AtomicUsize::new(0));

    let make_store = |r: std::path::PathBuf, fp: Arc<AtomicBool>| {
        Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
            profile_dir: Box::new(move || r.clone()),
            bot_exists: Box::new(|_| Ok(true)),
            now: None,
            id: None,
            before_publish: Some(Box::new(move |_| {
                if fp.swap(false, Ordering::SeqCst) {
                    return Err("disk interruption".to_owned());
                }
                Ok(())
            })),
        }))
    };

    let store = make_store(root.clone(), fail_pub.clone());
    let rev = store.snapshot("bot:one").unwrap().revision;
    let added = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Add {
                mutation_id: uuid(1),
                expected_revision: rev,
                title: "Explicit current task".into(),
                note: None,
            },
            "bot",
            Some(BotOpenWorkOrigin {
                request_id: "person".into(),
                source: BotOpenWorkSource::Person { submission_id: Some("1".into()), entry_id: Some("2".into()) },
            }),
        )
        .unwrap();
    let item = match added {
        BotOpenWorkResult::Ok { snapshot, .. } => snapshot.items[0].clone(),
        other => panic!("expected ok, got {other:?}"),
    };

    let service = BotOpenWorkService::new(BotOpenWorkServiceOptions {
        store,
        peer: None,
        execution: Box::new(FlakyStopExecution {
            executing: executing.clone(),
            effects: effects.clone(),
            fail_pub: fail_pub.clone(),
        }),
        publish: None,
    });
    let command = BotOpenWorkMutation::StopAndDismiss {
        mutation_id: uuid(2),
        id: item.id.clone(),
        expected_revision: item.revision.clone(),
    };
    let uncertain = service.mutate_by_person("bot:one", command.clone());
    match uncertain {
        BotOpenWorkResult::Ok { stop, snapshot, .. } => {
            assert_eq!(stop.unwrap().state, "requested");
            assert_eq!(snapshot.items[0].state, BotOpenWorkState::Open);
        }
        other => panic!("expected ok, got {other:?}"),
    }

    let reopened = BotOpenWorkService::new(BotOpenWorkServiceOptions {
        store: make_store(root, fail_pub.clone()),
        peer: None,
        execution: Box::new(FlakyStopExecution { executing: executing.clone(), effects: effects.clone(), fail_pub }),
        publish: None,
    });
    match reopened.mutate_by_person("bot:one", command.clone()) {
        BotOpenWorkResult::Ok { stop, snapshot, .. } => {
            assert_eq!(stop.unwrap().state, "already_finished");
            assert_eq!(snapshot.items[0].state, BotOpenWorkState::Dismissed);
            assert_eq!(snapshot.items[0].completion, None);
            assert_eq!(effects.load(Ordering::SeqCst), 1);
        }
        other => panic!("expected ok, got {other:?}"),
    }
    match reopened.mutate_by_person("bot:one", command) {
        BotOpenWorkResult::Ok { stop, .. } => {
            assert_eq!(stop.unwrap().state, "already_finished");
            assert_eq!(effects.load(Ordering::SeqCst), 1);
        }
        other => panic!("expected ok, got {other:?}"),
    }
}

struct MixedExecution;
impl BotLinkedWorkExecutionPort for MixedExecution {
    fn inspect(&self, _: &str, _: BotLinkedInput<'_>) -> Result<BotLinkedWorkInspection, String> {
        Ok(BotLinkedWorkInspection::Running { task_id: "3".into(), input_submission_ids: vec!["1".into(), "4".into()] })
    }
    fn stop(&self, _: &str, _: BotLinkedInput<'_>, _: Option<&str>) -> Result<BotLinkedWorkStopOutcome, String> {
        Ok(BotLinkedWorkStopOutcome::MixedInputs)
    }
}

/// ts: Stop refuses mixed sources and does not dismiss or claim completion
#[test]
fn stop_refuses_mixed_sources_and_does_not_dismiss_or_claim_completion() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let store = Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    }));
    let rev = store.snapshot("bot:one").unwrap().revision;
    let added = store
        .mutate(
            "bot:one",
            BotOpenWorkMutation::Add {
                mutation_id: uuid(10),
                expected_revision: rev,
                title: "Task".into(),
                note: None,
            },
            "bot",
            Some(BotOpenWorkOrigin {
                request_id: "person".into(),
                source: BotOpenWorkSource::Person { submission_id: Some("1".into()), entry_id: Some("2".into()) },
            }),
        )
        .unwrap();
    let item = match added {
        BotOpenWorkResult::Ok { snapshot, .. } => snapshot.items[0].clone(),
        other => panic!("expected ok, got {other:?}"),
    };
    let service = BotOpenWorkService::new(BotOpenWorkServiceOptions {
        store,
        peer: None,
        execution: Box::new(MixedExecution),
        publish: None,
    });
    assert!(!service.snapshot("bot:one").unwrap().items[0].execution.can_stop);
    match service.mutate_by_person(
        "bot:one",
        BotOpenWorkMutation::StopAndDismiss { mutation_id: uuid(11), id: item.id, expected_revision: item.revision },
    ) {
        BotOpenWorkResult::Ok { stop, snapshot, .. } => {
            assert_eq!(stop.unwrap().state, "blocked");
            assert_eq!(snapshot.items[0].state, BotOpenWorkState::Open);
            assert_eq!(snapshot.items[0].completion, None);
            assert!(snapshot.undo.is_empty());
        }
        other => panic!("expected ok, got {other:?}"),
    }
}

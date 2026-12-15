//! port-of: main/services/bot-lifecycle-journal-core.test.ts

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::lifecycle_journal::{
    BOT_LIFECYCLE_JOURNAL_FILENAME, BotLifecycleBeginInput, BotLifecycleJournalCore, BotLifecycleJournalDocument,
    BotLifecycleJournalError, BotLifecycleJournalStorage, BotLifecycleKind, BotLifecycleLookup, BotLifecycleOperation,
    BotLifecycleOutcome, BotLifecycleStage, BotLifecycleSubject, FileBotLifecycleJournalOptions,
    create_bot_lifecycle_journal, parse_bot_lifecycle_journal_document, reconcile_pending_bot_lifecycles,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const OPERATION_A: &str = "10000000-0000-4000-8000-000000000001";
const OPERATION_B: &str = "20000000-0000-4000-8000-000000000002";
const OPERATION_C: &str = "30000000-0000-4000-8000-000000000003";
const OPERATION_D: &str = "40000000-0000-4000-8000-000000000004";
const OPERATION_E: &str = "50000000-0000-4000-8000-000000000005";
const WORKSPACE_A: &str = "60000000-0000-4000-8000-000000000006";
const OPERATION_F: &str = "70000000-0000-4000-8000-000000000007";
const OPERATION_G: &str = "80000000-0000-4000-8000-000000000008";
const OPERATION_H: &str = "90000000-0000-4000-8000-000000000009";

fn sample_operations() -> Vec<BotLifecycleBeginInput> {
    vec![
        BotLifecycleBeginInput {
            operation_id: OPERATION_A.into(),
            kind: BotLifecycleKind::CreateBot,
            bot_id: "bot-1".into(),
            subject: BotLifecycleSubject::CreateBot { workspace_id: WORKSPACE_A.into(), workspace_created_at: 10 },
        },
        BotLifecycleBeginInput {
            operation_id: OPERATION_B.into(),
            kind: BotLifecycleKind::CreateChat,
            bot_id: "bot-1".into(),
            subject: BotLifecycleSubject::CreateChat { chat_id: "chat-new".into(), workspace_id: WORKSPACE_A.into() },
        },
        BotLifecycleBeginInput {
            operation_id: OPERATION_C.into(),
            kind: BotLifecycleKind::CopyChat,
            bot_id: "bot-1".into(),
            subject: BotLifecycleSubject::CopyChat {
                source_chat_id: "chat-source".into(),
                target_chat_id: "chat-copy".into(),
            },
        },
        BotLifecycleBeginInput {
            operation_id: OPERATION_D.into(),
            kind: BotLifecycleKind::DeleteChat,
            bot_id: "bot-1".into(),
            subject: BotLifecycleSubject::DeleteChat { chat_id: "chat-delete".into() },
        },
        BotLifecycleBeginInput {
            operation_id: OPERATION_E.into(),
            kind: BotLifecycleKind::DeleteBot,
            bot_id: "bot-1".into(),
            subject: BotLifecycleSubject::Empty {},
        },
        BotLifecycleBeginInput {
            operation_id: OPERATION_H.into(),
            kind: BotLifecycleKind::UpdateModel,
            bot_id: "bot-1".into(),
            subject: BotLifecycleSubject::UpdateModel {
                chat_id: "chat-model".into(),
                expected_revision: "botrev:before-model".into(),
            },
        },
    ]
}

struct MemoryStorage(Mutex<Option<Value>>);

impl MemoryStorage {
    fn new(initial: Option<Value>) -> Self {
        Self(Mutex::new(initial))
    }
}

impl BotLifecycleJournalStorage for MemoryStorage {
    fn read(&self) -> Result<Option<Value>, BotLifecycleJournalError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn write(&self, document: &BotLifecycleJournalDocument) -> Result<(), BotLifecycleJournalError> {
        *self.0.lock().unwrap() = Some(serde_json::to_value(document).unwrap());
        Ok(())
    }
}

fn mode_bits(path: &std::path::Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o777
}

/// ts: typed lifecycle checkpoints survive restart and completed replay is idempotent
#[test]
fn typed_lifecycle_checkpoints_survive_restart_and_completed_replay_is_idempotent() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let clock = Arc::new(AtomicI64::new(100));
    let r1 = root.clone();
    let c1 = clock.clone();
    let journal = create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
        root: Box::new(move || r1.clone()),
        now: Some(Box::new(move || c1.fetch_add(1, Ordering::SeqCst))),
        on_durability_warning: None,
        sync_directory: None,
    });

    for input in sample_operations() {
        let admitted = journal.begin(input.clone()).unwrap();
        assert!(matches!(admitted, BotLifecycleLookup::Pending(ref op) if op.stage == BotLifecycleStage::Prepared));
        let stages = input.kind.stages();
        for w in stages.windows(2) {
            let cp = journal.checkpoint(&input.operation_id, w[0], w[1]).unwrap();
            assert_eq!(cp.stage, w[1]);
            assert_eq!(journal.checkpoint(&input.operation_id, w[0], w[1]).unwrap().stage, w[1]);
        }
        let last = *stages.last().unwrap();
        journal.complete(&input.operation_id, last).unwrap();
        journal.complete(&input.operation_id, last).unwrap();
        let completed = journal.lookup(&input.operation_id).unwrap().unwrap();
        assert!(matches!(
            completed,
            BotLifecycleLookup::Completed(ref c) if c.outcome == BotLifecycleOutcome::Committed
        ));
        assert!(matches!(journal.begin(input).unwrap(), BotLifecycleLookup::Completed(_)));
    }
    assert!(journal.list_pending().unwrap().is_empty());

    let rolled_back = BotLifecycleBeginInput {
        operation_id: OPERATION_G.into(),
        kind: BotLifecycleKind::CreateChat,
        bot_id: "bot-1".into(),
        subject: BotLifecycleSubject::CreateChat {
            chat_id: "chat-rolled-back".into(),
            workspace_id: WORKSPACE_A.into(),
        },
    };
    journal.begin(rolled_back.clone()).unwrap();
    journal.checkpoint(OPERATION_G, BotLifecycleStage::Prepared, BotLifecycleStage::PolicyCommitted).unwrap();
    journal.rollback(OPERATION_G, BotLifecycleStage::PolicyCommitted).unwrap();
    journal.rollback(OPERATION_G, BotLifecycleStage::PolicyCommitted).unwrap();
    assert!(matches!(
        journal.rollback(OPERATION_G, BotLifecycleStage::Prepared),
        Err(BotLifecycleJournalError::Conflict(_))
    ));
    assert!(matches!(
        journal.complete(OPERATION_G, BotLifecycleStage::ChatCommitted),
        Err(BotLifecycleJournalError::Conflict(_))
    ));
    assert!(matches!(journal.begin(rolled_back.clone()).unwrap(), BotLifecycleLookup::Completed(_)));
    let err = journal
        .begin(BotLifecycleBeginInput {
            subject: BotLifecycleSubject::CreateChat {
                chat_id: "another-chat".into(),
                workspace_id: WORKSPACE_A.into(),
            },
            ..rolled_back
        })
        .unwrap_err();
    assert!(err.to_string().contains("reused"));
    assert!(matches!(
        journal.rollback(OPERATION_A, BotLifecycleStage::IdentityCommitted),
        Err(BotLifecycleJournalError::Conflict(_))
    ));

    let r2 = root.clone();
    let restarted = create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
        root: Box::new(move || r2.clone()),
        now: None,
        on_durability_warning: None,
        sync_directory: None,
    });
    assert!(matches!(restarted.lookup(OPERATION_A).unwrap(), Some(BotLifecycleLookup::Completed(_))));
    let rec = restarted.lookup(OPERATION_G).unwrap().unwrap();
    assert!(matches!(
        rec,
        BotLifecycleLookup::Completed(ref c)
            if c.outcome == BotLifecycleOutcome::RolledBack && c.terminal_stage == BotLifecycleStage::PolicyCommitted
    ));
    restarted.rollback(OPERATION_G, BotLifecycleStage::PolicyCommitted).unwrap();
    assert_eq!(mode_bits(&root), 0o700);
    assert_eq!(mode_bits(&root.join(BOT_LIFECYCLE_JOURNAL_FILENAME)), 0o600);
    let raw = fs::read_to_string(root.join(BOT_LIFECYCLE_JOURNAL_FILENAME)).unwrap();
    assert!(!raw.contains(&dir.path().to_string_lossy().to_string()));
}

/// ts: checkpoint transitions cannot skip, reverse, or complete early
#[test]
fn checkpoint_transitions_cannot_skip_reverse_or_complete_early() {
    let journal = BotLifecycleJournalCore::new(Box::new(MemoryStorage::new(None)), Some(Box::new(|| 1)));
    let ops = sample_operations();
    journal.begin(ops[0].clone()).unwrap();
    assert!(
        journal
            .checkpoint(OPERATION_A, BotLifecycleStage::Prepared, BotLifecycleStage::PolicyCommitted)
            .unwrap_err()
            .to_string()
            .contains("skip or reverse")
    );
    assert!(matches!(
        journal.complete(OPERATION_A, BotLifecycleStage::Prepared),
        Err(BotLifecycleJournalError::Conflict(_))
    ));
    journal.checkpoint(OPERATION_A, BotLifecycleStage::Prepared, BotLifecycleStage::WorkspaceProvisioned).unwrap();
    assert!(
        journal
            .checkpoint(OPERATION_A, BotLifecycleStage::Prepared, BotLifecycleStage::IdentityCommitted)
            .unwrap_err()
            .to_string()
            .contains("skip or reverse")
    );
    assert!(matches!(
        journal.checkpoint(OPERATION_A, BotLifecycleStage::PolicyCommitted, BotLifecycleStage::IdentityCommitted),
        Err(BotLifecycleJournalError::Conflict(_))
    ));
    let mut reused = ops[0].clone();
    reused.bot_id = "another-bot".into();
    assert!(journal.begin(reused).unwrap_err().to_string().contains("reused"));

    journal.begin(ops[2].clone()).unwrap();
    assert!(
        journal
            .checkpoint(OPERATION_C, BotLifecycleStage::Prepared, BotLifecycleStage::ChatCommitted)
            .unwrap_err()
            .to_string()
            .contains("skip or reverse")
    );
    assert_eq!(
        journal.checkpoint(OPERATION_C, BotLifecycleStage::Prepared, BotLifecycleStage::PolicyCommitted).unwrap().stage,
        BotLifecycleStage::PolicyCommitted
    );

    journal.begin(ops[4].clone()).unwrap();
    assert!(
        journal
            .checkpoint(OPERATION_E, BotLifecycleStage::Prepared, BotLifecycleStage::ChatDeleted)
            .unwrap_err()
            .to_string()
            .contains("skip or reverse")
    );
    assert!(
        journal
            .begin(BotLifecycleBeginInput {
                operation_id: OPERATION_F.into(),
                kind: BotLifecycleKind::ArchiveBot,
                bot_id: "bot-1".into(),
                subject: BotLifecycleSubject::RevisionOnly { expected_revision: "botrev:before-archive".into() },
            })
            .unwrap_err()
            .to_string()
            .contains("no longer be archived")
    );

    journal.begin(ops[1].clone()).unwrap();
    assert!(
        journal
            .checkpoint(OPERATION_B, BotLifecycleStage::Prepared, BotLifecycleStage::ChatCommitted)
            .unwrap_err()
            .to_string()
            .contains("skip or reverse")
    );
    journal.checkpoint(OPERATION_B, BotLifecycleStage::Prepared, BotLifecycleStage::PolicyCommitted).unwrap();
    assert!(matches!(
        journal.rollback(OPERATION_B, BotLifecycleStage::Prepared),
        Err(BotLifecycleJournalError::Conflict(_))
    ));
    journal.checkpoint(OPERATION_B, BotLifecycleStage::PolicyCommitted, BotLifecycleStage::ChatCommitted).unwrap();
    assert!(
        journal
            .rollback(OPERATION_B, BotLifecycleStage::ChatCommitted)
            .unwrap_err()
            .to_string()
            .contains("visible Bot lifecycle commit")
    );
}

/// ts: reconciliation runs in admission order, preserves failures, and exposes every lifecycle kind
#[test]
fn reconciliation_runs_in_admission_order_preserves_failures_and_exposes_every_lifecycle_kind() {
    let clock = Arc::new(AtomicI64::new(1));
    let c1 = clock.clone();
    let journal = BotLifecycleJournalCore::new(
        Box::new(MemoryStorage::new(None)),
        Some(Box::new(move || c1.fetch_add(1, Ordering::SeqCst))),
    );
    let ops = sample_operations();
    for op in &ops {
        journal.begin(op.clone()).unwrap();
    }
    let handled = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut handlers: HashMap<BotLifecycleKind, Box<dyn Fn(&BotLifecycleOperation) -> Result<(), String>>> =
        HashMap::new();
    for kind in [
        BotLifecycleKind::CreateBot,
        BotLifecycleKind::CreateChat,
        BotLifecycleKind::DeleteChat,
        BotLifecycleKind::DeleteBot,
        BotLifecycleKind::UpdateModel,
    ] {
        let h = handled.clone();
        handlers.insert(
            kind,
            Box::new(move |op| {
                h.lock().unwrap().push(op.kind.as_str().to_owned());
                Ok(())
            }),
        );
    }
    handlers.insert(BotLifecycleKind::CopyChat, Box::new(|_| Err("copy repair failed".to_owned())));

    let mut failed = Vec::new();
    reconcile_pending_bot_lifecycles(&journal, &handlers, |op, err| {
        failed.push(format!("{}:{err}", op.kind.as_str()));
    })
    .unwrap();

    assert_eq!(
        *handled.lock().unwrap(),
        vec!["create_bot", "create_chat", "delete_chat", "delete_bot", "update_model"]
    );
    assert_eq!(failed, vec!["copy_chat:copy repair failed"]);
    assert_eq!(journal.list_pending().unwrap().len(), ops.len());
}

/// ts: corrupt, future, duplicate, oversized, and path-like journal input fails closed
#[test]
fn corrupt_future_duplicate_oversized_and_path_like_journal_input_fails_closed() {
    let invalid_docs = vec![
        json!({ "version": 99, "pending": [], "completed": [] }),
        json!({ "version": 2, "pending": "wrong", "completed": [] }),
        json!({
            "version": 2,
            "pending": [
                {
                    "operationId": OPERATION_A, "kind": "archive_bot", "botId": "bot-1",
                    "subject": { "expectedRevision": "botrev:before-archive" },
                    "stage": "prepared", "startedAt": 1, "updatedAt": 1
                },
                {
                    "operationId": OPERATION_A, "kind": "restore_bot", "botId": "bot-1",
                    "subject": { "expectedRevision": "botrev:before-restore" },
                    "stage": "prepared", "startedAt": 1, "updatedAt": 1
                }
            ],
            "completed": []
        }),
        json!({ "version": 2, "pending": vec![json!({}); 513], "completed": [] }),
        json!({
            "version": 2,
            "pending": [],
            "completed": [{
                "operationId": OPERATION_G, "kind": "create_chat", "botId": "bot-1",
                "subject": { "chatId": "chat-invalid" },
                "outcome": "rolled_back", "terminalStage": "chat_committed", "completedAt": 1
            }]
        }),
    ];
    for doc in invalid_docs {
        let j = BotLifecycleJournalCore::new(Box::new(MemoryStorage::new(Some(doc))), None);
        assert!(matches!(j.list_pending(), Err(BotLifecycleJournalError::State(_))));
    }

    let j = BotLifecycleJournalCore::new(Box::new(MemoryStorage::new(None)), None);
    let mut bad_bot = sample_operations()[3].clone();
    bad_bot.bot_id = "../outside".into();
    assert!(matches!(j.begin(bad_bot), Err(BotLifecycleJournalError::State(_))));
    let mut bad_op = sample_operations()[3].clone();
    bad_op.operation_id = "client-id".into();
    assert!(matches!(j.begin(bad_op), Err(BotLifecycleJournalError::State(_))));
}

/// ts: model-update lifecycle has exact subject parsing and keeps version 2 documents compatible
#[test]
fn model_update_lifecycle_has_exact_subject_parsing_and_keeps_version_2_documents_compatible() {
    let legacy = parse_bot_lifecycle_journal_document(&json!({
        "version": 2,
        "pending": [{
            "operationId": OPERATION_B,
            "kind": "create_chat",
            "botId": "bot-1",
            "subject": { "chatId": "chat-new", "workspaceId": WORKSPACE_A },
            "stage": "prepared",
            "startedAt": 1,
            "updatedAt": 1
        }],
        "completed": []
    }))
    .unwrap();
    assert_eq!(legacy.version, 2);
    assert_eq!(legacy.pending[0].kind, BotLifecycleKind::CreateChat);

    let journal = BotLifecycleJournalCore::new(Box::new(MemoryStorage::new(None)), Some(Box::new(|| 1)));
    let model_update = sample_operations().into_iter().find(|o| o.kind == BotLifecycleKind::UpdateModel).unwrap();
    assert!(matches!(journal.begin(model_update).unwrap(), BotLifecycleLookup::Pending(_)));
    assert_eq!(
        journal.checkpoint(OPERATION_H, BotLifecycleStage::Prepared, BotLifecycleStage::PolicyCommitted).unwrap().stage,
        BotLifecycleStage::PolicyCommitted
    );
    assert_eq!(
        journal
            .checkpoint(OPERATION_H, BotLifecycleStage::PolicyCommitted, BotLifecycleStage::ChatCommitted)
            .unwrap()
            .stage,
        BotLifecycleStage::ChatCommitted
    );
    journal.complete(OPERATION_H, BotLifecycleStage::ChatCommitted).unwrap();
    let completed = journal.lookup(OPERATION_H).unwrap().unwrap();
    assert!(matches!(
        completed,
        BotLifecycleLookup::Completed(ref c)
            if c.subject == BotLifecycleSubject::UpdateModel {
                chat_id: "chat-model".into(),
                expected_revision: "botrev:before-model".into(),
            }
    ));

    for bad_subject in [
        json!({ "chatId": "chat-model" }),
        json!({ "expectedRevision": "botrev:before-model" }),
        json!({ "chatId": "chat-model", "expectedRevision": "botrev:before-model", "extra": true }),
        json!({ "chatId": "../chat-model", "expectedRevision": "botrev:before-model" }),
        json!({ "chatId": "chat-model", "expectedRevision": "revision with spaces" }),
    ] {
        let doc = json!({
            "version": 2,
            "pending": [{
                "operationId": OPERATION_H,
                "kind": "update_model",
                "botId": "bot-1",
                "subject": bad_subject,
                "stage": "prepared",
                "startedAt": 1,
                "updatedAt": 1
            }],
            "completed": []
        });
        assert!(matches!(parse_bot_lifecycle_journal_document(&doc), Err(BotLifecycleJournalError::State(_))));
    }
}

/// ts: production journal rejects corrupt JSON and symlink substitution
#[test]
fn production_journal_rejects_corrupt_json_and_symlink_substitution() {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let r1 = root.clone();
    let journal = create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
        root: Box::new(move || r1.clone()),
        now: None,
        on_durability_warning: None,
        sync_directory: None,
    });
    journal.begin(sample_operations()[3].clone()).unwrap();
    let target = root.join(BOT_LIFECYCLE_JOURNAL_FILENAME);
    fs::write(&target, "{broken").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(journal.list_pending().is_err());

    fs::remove_file(&target).unwrap();
    let outside_file = outside.path().join("journal.json");
    fs::write(&outside_file, r#"{"version":1,"pending":[],"completed":[]}"#).unwrap();
    fs::set_permissions(&outside_file, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&outside_file, &target).unwrap();
    let err = journal.list_pending().unwrap_err();
    assert!(err.to_string().contains("private regular file"));
    assert!(fs::read_to_string(&outside_file).unwrap().contains("\"version\":1"));
}

/// ts: committed journal writes survive unsupported directory fsync and repair modes
#[test]
fn committed_journal_writes_survive_unsupported_directory_fsync_and_repair_modes() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("bot-private");
    let warnings = Arc::new(Mutex::new(Vec::<String>::new()));
    let w1 = warnings.clone();
    let r1 = root.clone();
    let journal = create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
        root: Box::new(move || r1.clone()),
        now: None,
        on_durability_warning: Some(Box::new(move |msg| w1.lock().unwrap().push(msg.to_owned()))),
        sync_directory: Some(Box::new(|_| Err("fsync unsupported".to_owned()))),
    });
    journal.begin(sample_operations()[3].clone()).unwrap();
    assert_eq!(*warnings.lock().unwrap(), vec!["fsync unsupported"]);
    let target = root.join(BOT_LIFECYCLE_JOURNAL_FILENAME);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(journal.list_pending().unwrap().len(), 1);
    assert_eq!(mode_bits(&root), 0o700);
    assert_eq!(mode_bits(&target), 0o600);
}

/// ts: legacy archive and restore entries still load so startup can close them
#[test]
fn legacy_archive_and_restore_entries_still_load_so_startup_can_close_them() {
    let doc = json!({
        "version": 2,
        "pending": [{
            "operationId": OPERATION_E,
            "kind": "archive_bot",
            "botId": "bot-1",
            "subject": { "expectedRevision": "botrev:before-archive" },
            "stage": "authority_archived",
            "startedAt": 1,
            "updatedAt": 2
        }],
        "completed": [{
            "operationId": OPERATION_F,
            "kind": "restore_bot",
            "botId": "bot-2",
            "subject": { "expectedRevision": "botrev:before-restore" },
            "outcome": "committed",
            "terminalStage": "authority_restored",
            "completedAt": 3
        }]
    });
    let journal = BotLifecycleJournalCore::new(Box::new(MemoryStorage::new(Some(doc))), Some(Box::new(|| 10)));
    let pending = journal.list_pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, BotLifecycleKind::ArchiveBot);
    journal.rollback(OPERATION_E, BotLifecycleStage::AuthorityArchived).unwrap();
    assert!(journal.list_pending().unwrap().is_empty());
}

//! port-of: main/services/pi-session-migration.test.ts

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use aiden_compaction::{decode_legacy_pi_session, migrate_pi_session_journal, rollback_pi_session_migration};
use aiden_core::{RandomIds, SystemClock};
use aiden_json::Value;
use tempfile::TempDir;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../main/services/fixtures/pi-legacy")
}

fn setup_journal(fixture: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new().prefix("aiden-pi-migration-").tempdir().unwrap();
    let journal_path = dir.path().join(fixture);
    let source = fs::read(fixtures_dir().join(fixture)).unwrap();
    fs::write(&journal_path, source).unwrap();
    fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o600)).unwrap();
    (dir, journal_path)
}

fn first_header(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap();
    let line = text.split('\n').next().unwrap();
    aiden_json::parse(line).unwrap()
}

fn mode_bits(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// ts: migration atomically promotes repeated checkpoints and preserves owner-only rollback data
#[tokio::test]
async fn migration_atomically_promotes_repeated_checkpoints_and_preserves_rollback_data() {
    let (_dir, journal_path) = setup_journal("repeated-split-turn.jsonl");
    let source = fs::read(&journal_path).unwrap();
    let clock = SystemClock::new();
    let ids = RandomIds;

    let result = migrate_pi_session_journal(&journal_path, "fixture-repeated", &clock, &ids).await.unwrap();
    let header = first_header(&journal_path);
    assert_eq!(header.get("kind").and_then(Value::as_str), Some("header"));
    assert_eq!(header.get("v").and_then(Value::as_i64), Some(4));
    assert_eq!(header.get("storageVersion").and_then(Value::as_i64), Some(1));
    assert_eq!(header.get("id").and_then(Value::as_str), Some("fixture-repeated"));

    let counts = result.receipt.get("counts").unwrap();
    assert_eq!(counts.get("compactions").and_then(Value::as_i64), Some(2));
    assert_eq!(counts.get("abandonedEntries").and_then(Value::as_i64), Some(2));

    let backup_path = PathBuf::from(result.receipt.get("backupPath").and_then(Value::as_str).unwrap());
    assert_eq!(fs::read(&backup_path).unwrap(), source);
    assert_eq!(mode_bits(&journal_path), 0o600);
    assert_eq!(mode_bits(&backup_path), 0o600);
    assert_eq!(mode_bits(&result.receipt_path), 0o600);

    let receipt_text = fs::read_to_string(&result.receipt_path).unwrap();
    assert!(!receipt_text.contains("toolCall"));
    assert!(!receipt_text.contains("summary"));
    assert!(!receipt_text.contains("content"));

    let repeated = migrate_pi_session_journal(&journal_path, "fixture-repeated", &clock, &ids).await.unwrap();
    assert_eq!(repeated.receipt, result.receipt);

    // Mutate session-metadata chatId and ensure migration rejects it.
    let promoted = fs::read_to_string(&journal_path).unwrap();
    let mut altered_lines: Vec<String> = promoted.split('\n').map(ToOwned::to_owned).collect();
    let metadata_index = altered_lines
        .iter()
        .position(|line| line.contains("\"key\":\"session-metadata\""))
        .expect("session-metadata line");
    assert!(metadata_index > 0);
    let mut altered_metadata = aiden_json::parse(&altered_lines[metadata_index]).unwrap();
    if let Some(obj) = altered_metadata.as_object_mut()
        && let Some(val) = obj.get_mut("value").and_then(Value::as_object_mut)
    {
        val.insert("chatId", Value::from("different-chat"));
    }
    altered_lines[metadata_index] = aiden_json::to_string(&altered_metadata);
    fs::write(&journal_path, altered_lines.join("\n")).unwrap();
    fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o600)).unwrap();

    let err = migrate_pi_session_journal(&journal_path, "fixture-repeated", &clock, &ids).await.unwrap_err();
    assert!(err.contains("immutable session metadata"), "unexpected error: {err}");

    fs::write(&journal_path, &promoted).unwrap();
    fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o600)).unwrap();

    let rollback_artifact = rollback_pi_session_migration(&result.receipt, &clock, &ids).await.unwrap();
    let rollback_evidence = fs::read(&rollback_artifact).unwrap();
    assert_eq!(fs::read(&journal_path).unwrap(), source);
    let _ = decode_legacy_pi_session(&fs::read_to_string(&journal_path).unwrap()).unwrap();
    assert_eq!(first_header(&journal_path).get("version").and_then(Value::as_i64), Some(3));
    assert_eq!(mode_bits(&rollback_artifact), 0o600);
    assert!(!result.receipt_path.exists());

    let repeated_rollback = rollback_pi_session_migration(&result.receipt, &clock, &ids).await.unwrap();
    assert_eq!(repeated_rollback, rollback_artifact);
    assert_eq!(fs::read(&rollback_artifact).unwrap(), rollback_evidence);
}

/// ts: migration recovers a promoted journal whose receipt write was interrupted
#[tokio::test]
async fn migration_recovers_promoted_journal_whose_receipt_was_interrupted() {
    let (_dir, journal_path) = setup_journal("uncompacted.jsonl");
    let clock = SystemClock::new();
    let ids = RandomIds;

    let first = migrate_pi_session_journal(&journal_path, "fixture-uncompacted", &clock, &ids).await.unwrap();
    fs::remove_file(&first.receipt_path).unwrap();

    let recovered = migrate_pi_session_journal(&journal_path, "fixture-uncompacted", &clock, &ids).await.unwrap();
    assert_eq!(recovered.receipt.get("sourceSha256"), first.receipt.get("sourceSha256"));
    assert_eq!(first_header(&journal_path).get("v").and_then(Value::as_i64), Some(4));
}

/// ts: migration rejects stale receipts and non-private rollback backups
#[tokio::test]
async fn migration_rejects_stale_receipts_and_non_private_rollback_backups() {
    let (_dir, journal_path) = setup_journal("uncompacted.jsonl");
    let clock = SystemClock::new();
    let ids = RandomIds;

    let result = migrate_pi_session_journal(&journal_path, "fixture-uncompacted", &clock, &ids).await.unwrap();
    let receipt_bytes = fs::read(&result.receipt_path).unwrap();
    rollback_pi_session_migration(&result.receipt, &clock, &ids).await.unwrap();
    fs::write(&result.receipt_path, &receipt_bytes).unwrap();
    fs::set_permissions(&result.receipt_path, fs::Permissions::from_mode(0o600)).unwrap();

    let err = migrate_pi_session_journal(&journal_path, "fixture-uncompacted", &clock, &ids).await.unwrap_err();
    assert!(err.contains("not a header") || err.contains("unsupported session version"), "unexpected error: {err}");
    let _ = decode_legacy_pi_session(&fs::read_to_string(&journal_path).unwrap()).unwrap();
    assert_eq!(first_header(&journal_path).get("version").and_then(Value::as_i64), Some(3));

    fs::remove_file(&result.receipt_path).unwrap();
    let backup_path = PathBuf::from(result.receipt.get("backupPath").and_then(Value::as_str).unwrap());
    fs::set_permissions(&backup_path, fs::Permissions::from_mode(0o644)).unwrap();

    let err = migrate_pi_session_journal(&journal_path, "fixture-uncompacted", &clock, &ids).await.unwrap_err();
    assert!(err.contains("private regular file"), "unexpected error: {err}");
}

/// ts: migration accepts a torn final append but backup retains exact source bytes
#[tokio::test]
async fn migration_accepts_torn_final_append_and_backup_retains_exact_source_bytes() {
    let (_dir, journal_path) = setup_journal("torn-tail.jsonl");
    let before = fs::read(&journal_path).unwrap();
    let clock = SystemClock::new();
    let ids = RandomIds;

    let result = migrate_pi_session_journal(&journal_path, "fixture-torn", &clock, &ids).await.unwrap();
    let backup_path = PathBuf::from(result.receipt.get("backupPath").and_then(Value::as_str).unwrap());
    assert_eq!(fs::read(&backup_path).unwrap(), before);
    assert_eq!(first_header(&journal_path).get("v").and_then(Value::as_i64), Some(4));
}

/// ts: migration fails closed without changing a structurally invalid journal
#[tokio::test]
async fn migration_fails_closed_without_changing_structurally_invalid_journal() {
    let (_dir, journal_path) = setup_journal("corrupt-parent.jsonl");
    let before = fs::read(&journal_path).unwrap();
    let clock = SystemClock::new();
    let ids = RandomIds;

    let err = migrate_pi_session_journal(&journal_path, "chat-corrupt", &clock, &ids).await.unwrap_err();
    assert!(err.contains("missing parent"), "unexpected error: {err}");
    assert_eq!(fs::read(&journal_path).unwrap(), before);
}

/// ts: randomized repeated checkpoint chains retain valid v4 context
#[tokio::test]
async fn randomized_repeated_checkpoint_chains_retain_valid_v4_context() {
    let clock = SystemClock::new();
    let ids = RandomIds;

    for seed in 1..=24usize {
        let dir = tempfile::Builder::new().prefix("aiden-pi-migration-fuzz-").tempdir().unwrap();
        let journal_path = dir.path().join(format!("random-{seed}.jsonl"));
        let chat_id = format!("random-{seed}");
        let mut lines = vec![serde_json::json!({
            "type": "session",
            "version": 3,
            "id": chat_id,
            "timestamp": "2026-08-31T00:00:00.000Z",
            "cwd": dir.path().display().to_string(),
            "metadata": { "kind": "aiden-chat-compaction-v1", "chatId": chat_id },
        })];
        let mut parent_id: Option<String> = None;
        for index in 0..(3 + (seed % 8)) {
            let message_id = format!("m-{index}");
            let ts = format!("2026-08-31T00:00:{:02}.000Z", index + 1);
            lines.push(serde_json::json!({
                "type": "message",
                "id": message_id,
                "parentId": parent_id,
                "timestamp": ts,
                "message": {
                    "role": "user",
                    "content": format!("message-{index}"),
                    "timestamp": index + 1,
                },
            }));
            parent_id = Some(message_id.clone());
            if index > 0 && (index + seed) % 3 == 0 {
                let checkpoint_id = format!("cp-{index}");
                let cp_ts = format!("2026-08-31T00:01:{:02}.000Z", index);
                lines.push(serde_json::json!({
                    "type": "compaction",
                    "id": checkpoint_id,
                    "parentId": parent_id,
                    "timestamp": cp_ts,
                    "summary": format!("checkpoint-{index}"),
                    "firstKeptEntryId": message_id,
                    "tokensBefore": 100 + index,
                }));
                parent_id = Some(checkpoint_id);
            }
        }
        let body = format!("{}\n", lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n"));
        fs::write(&journal_path, body).unwrap();
        fs::set_permissions(&journal_path, fs::Permissions::from_mode(0o600)).unwrap();

        let result = migrate_pi_session_journal(&journal_path, &chat_id, &clock, &ids).await.unwrap();
        assert_eq!(result.receipt.get("validation").and_then(Value::as_str), Some("passed"));
        assert_eq!(first_header(&journal_path).get("v").and_then(Value::as_i64), Some(4));
    }
}

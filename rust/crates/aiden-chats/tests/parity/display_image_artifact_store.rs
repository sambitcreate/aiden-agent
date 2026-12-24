//! port-of: main/services/display-image-artifact-store.test.ts

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_chats::chat_artifacts::{
    ChatImageArtifact, ChatImageAttachment, MAX_DISPLAY_IMAGE_PIXELS, MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT,
    MAX_DISPLAY_IMAGES_PER_CHAT,
};
use aiden_chats::display_image_store::{
    DisplayImageArtifactStore, DisplayImageAvailability, DisplayImageRecoveryChat, DisplayImageStoreOptions,
    RecoveredDisplayImageMessage,
};
use aiden_core::{SequentialIds, SystemClock};
use aiden_fs::store::RootResolver;
use aiden_json::{Value, json};
use base64::Engine as _;

const ONE_PIXEL_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn one_pixel_png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG_BASE64).unwrap()
}

fn artifact(id: &str) -> ChatImageArtifact {
    artifact_with(id, &one_pixel_png())
}

fn artifact_with(id: &str, bytes: &[u8]) -> ChatImageArtifact {
    ChatImageArtifact {
        attachment: ChatImageAttachment {
            id: id.to_owned(),
            name: format!("{id}.png"),
            mime_type: "image/png".to_owned(),
            size: bytes.len() as u64,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        },
    }
}

struct Clock(Arc<AtomicI64>);

impl Clock {
    fn new(start: i64) -> Self {
        Self(Arc::new(AtomicI64::new(start)))
    }
    fn set(&self, value: i64) {
        self.0.store(value, Ordering::SeqCst);
    }
}

fn store_with(root: &Path, clock: &Clock) -> DisplayImageArtifactStore {
    let root: PathBuf = root.to_path_buf();
    let now = clock.0.clone();
    DisplayImageArtifactStore::new(DisplayImageStoreOptions {
        root: Arc::new(move || root.clone()) as RootResolver,
        filename: "display-image-artifacts.json".to_owned(),
        now: Arc::new(move || now.load(Ordering::SeqCst) as f64),
        clock: Arc::new(SystemClock::new()),
        ids: Arc::new(SequentialIds::new(1, 0)),
    })
}

fn temp_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn recovery_chat(id: &str, messages: Value) -> DisplayImageRecoveryChat {
    DisplayImageRecoveryChat { id: id.to_owned(), messages: messages.as_array().cloned().unwrap_or_default() }
}

/// ts: staged image payloads survive restart and recover into ChatStore input
#[test]
fn staged_image_payloads_survive_restart_and_recover_into_chat_store_input() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    store.stage("chat-1", "generation-1", Some("test-model"), &artifact("image-1"), 1).unwrap();

    let restarted = store_with(&root, &Clock::new(99));
    restarted.initialize().unwrap();
    let mut recovered: Vec<RecoveredDisplayImageMessage> = Vec::new();
    restarted
        .recover(&[recovery_chat("chat-1", json!([{ "role": "assistant" }]))], &mut |message| {
            recovered.push(message);
            Ok(())
        })
        .unwrap();

    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].chat_id, "chat-1");
    assert_eq!(recovered[0].created_at, 42.0);
    assert_eq!(recovered[0].model.as_deref(), Some("test-model"));
    assert_eq!(recovered[0].attachments, vec![artifact("image-1").attachment.to_value()]);
    assert!(restarted.pending().unwrap().is_empty());
}

/// ts: staging is idempotent and pending usage remains chat-scoped
#[test]
fn staging_is_idempotent_and_pending_usage_remains_chat_scoped() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    assert_eq!(store.stage("chat-1", "generation-1", None, &artifact("image-1"), 1).unwrap(), "inserted");
    assert_eq!(store.stage("chat-1", "generation-1", None, &artifact("image-1"), 1).unwrap(), "existing");
    let usage = store.usage_by_chat("chat-1").unwrap();
    assert_eq!((usage.bytes, usage.count, usage.pixels), (one_pixel_png().len() as u64, 1, 1));
    let empty = store.usage_by_chat("chat-2").unwrap();
    assert_eq!((empty.bytes, empty.count, empty.pixels), (0, 0, 0));
}

/// ts: pending usage projections do not clone staged image payloads
#[test]
fn pending_usage_projections_do_not_clone_staged_image_payloads() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    store.stage("chat-1", "generation-1", None, &artifact("image-1"), 1).unwrap();
    let usage = store.usage_by_chat("chat-1").unwrap();
    assert_eq!((usage.bytes, usage.count, usage.pixels), (one_pixel_png().len() as u64, 1, 1));
    assert!(store.has_pending("chat-1").unwrap());
}

/// ts: unreadable staging is quarantined without blocking unrelated chats
#[test]
fn unreadable_staging_is_quarantined_without_blocking_unrelated_chats() {
    let (_dir, root) = temp_root();
    let file = root.join("display-image-artifacts.json");
    std::fs::write(&file, "{").unwrap();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    assert_eq!(store.availability().unwrap(), DisplayImageAvailability::Available);
    assert!(!store.has_pending("chat-1").unwrap());
    let preserved = store.quarantined_path().unwrap().expect("a quarantined copy");
    assert!(preserved.starts_with(&format!("{}.invalid-", file.display())));
    assert_eq!(std::fs::read_to_string(&preserved).unwrap(), "{");
    store.stage("chat-1", "generation-1", None, &artifact("image-1"), 1).unwrap();
    assert!(store.has_pending("chat-1").unwrap());
    assert!(!file.exists(), "new images go to the current list only");
}

/// ts: unsupported staging is quarantined before a clean store is opened
#[test]
fn unsupported_staging_is_quarantined_before_a_clean_store_is_opened() {
    let (_dir, root) = temp_root();
    let file = root.join("display-image-artifacts.json");
    let unsupported = aiden_json::to_string(&json!({ "version": 99, "records": [] }));
    std::fs::write(&file, &unsupported).unwrap();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    assert_eq!(store.availability().unwrap(), DisplayImageAvailability::Available);
    assert!(!store.has_pending("chat-1").unwrap());
    let preserved = store.quarantined_path().unwrap().expect("a quarantined copy");
    assert_eq!(std::fs::read_to_string(&preserved).unwrap(), unsupported);
}

/// ts: startup recovery retains the only durable copy when chat storage is unresolved
#[test]
fn startup_recovery_retains_the_only_durable_copy_when_chat_storage_is_unresolved() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    store.stage("chat-unresolved", "generation-1", None, &artifact("image-unresolved"), 1).unwrap();
    let mut appended = false;
    store
        .recover(&[], &mut |_message| {
            appended = true;
            Ok(())
        })
        .unwrap();
    assert!(!appended);
    assert_eq!(store.pending().unwrap().len(), 1);
}

/// ts: startup recovery keeps interrupted generations as separate messages
#[test]
fn startup_recovery_keeps_interrupted_generations_as_separate_messages() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(10);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    store.stage("chat-1", "generation-1", None, &artifact("image-1"), 1).unwrap();
    clock.set(20);
    store.stage("chat-1", "generation-2", None, &artifact("image-2"), 1).unwrap();
    let mut recovered: Vec<RecoveredDisplayImageMessage> = Vec::new();
    store
        .recover(&[recovery_chat("chat-1", json!([]))], &mut |message| {
            recovered.push(message);
            Ok(())
        })
        .unwrap();
    assert_eq!(recovered.len(), 2);
    let ids: Vec<Vec<String>> = recovered
        .iter()
        .map(|message| {
            message
                .attachments
                .iter()
                .filter_map(|attachment| attachment.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .collect();
    assert_eq!(ids, vec![vec!["image-1".to_owned()], vec!["image-2".to_owned()]]);
}

/// ts: startup recovery accounts for persisted images before appending a stage
#[test]
fn startup_recovery_accounts_for_persisted_images_before_appending_a_stage() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    store.stage("chat-1", "generation-1", None, &artifact("pending-image"), 1).unwrap();
    let persisted: Vec<Value> = (0..MAX_DISPLAY_IMAGES_PER_CHAT)
        .map(|index| artifact(&format!("persisted-{index}")).attachment.to_value())
        .collect();
    let chat = DisplayImageRecoveryChat {
        id: "chat-1".to_owned(),
        messages: vec![json!({ "role": "assistant", "attachments": persisted })],
    };
    let error = store
        .recover(&[chat], &mut |_message| Ok(()))
        .expect_err("persisted images plus the stage exceed the chat limit");
    assert!(error.to_string().contains("would exceed chat"), "{error}");
    assert_eq!(store.pending().unwrap().len(), 1);
}

/// ts: startup recovery deduplicates a payload already committed to chat history
#[test]
fn startup_recovery_deduplicates_a_payload_already_committed_to_chat_history() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    let staged = artifact("committed-image");
    store.stage("chat-1", "generation-1", None, &staged, 1).unwrap();
    let mut appended = false;
    let chat = DisplayImageRecoveryChat {
        id: "chat-1".to_owned(),
        messages: vec![json!({ "role": "assistant", "attachments": [staged.attachment.to_value()] })],
    };
    store
        .recover(&[chat], &mut |_message| {
            appended = true;
            Ok(())
        })
        .unwrap();
    assert!(!appended);
    assert!(store.pending().unwrap().is_empty());
}

/// ts: durable staging enforces a process-wide decoded-pixel budget
#[test]
fn durable_staging_enforces_a_process_wide_decoded_pixel_budget() {
    let (_dir, root) = temp_root();
    let clock = Clock::new(42);
    let store = store_with(&root, &clock);
    store.initialize().unwrap();
    let width = 5_000u32;
    let height = (MAX_DISPLAY_IMAGE_PIXELS / u64::from(width)) as u32;
    let mut large = one_pixel_png();
    large[16..20].copy_from_slice(&width.to_be_bytes());
    large[20..24].copy_from_slice(&height.to_be_bytes());
    let accepted = MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT / MAX_DISPLAY_IMAGE_PIXELS;
    for index in 0..accepted {
        store
            .stage(
                &format!("chat-{index}"),
                &format!("generation-{index}"),
                None,
                &artifact_with(&format!("image-{index}"), &large),
                MAX_DISPLAY_IMAGE_PIXELS,
            )
            .unwrap();
    }
    let error = store
        .stage(
            "chat-overflow",
            "generation-overflow",
            None,
            &artifact_with("image-overflow", &large),
            MAX_DISPLAY_IMAGE_PIXELS,
        )
        .expect_err("the process-wide budget is spent");
    assert!(error.to_string().to_lowercase().contains("process-wide limit"), "{error}");
}

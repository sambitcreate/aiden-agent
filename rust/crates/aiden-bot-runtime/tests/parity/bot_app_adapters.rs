//! Store adapters behind the Bot application service: what an Electron profile already holds must
//! be read as it is. Covers the files of `main/services/bot-capability-migration-seal.ts` and
//! `main/services/bot-legacy-transcript-wipe.ts`.

use std::sync::Arc;

use aiden_bot_runtime::bot_app_adapters::{
    ChatStoreAdapter, FileLegacyTranscriptWipeAdapter, FileMigrationSealAdapter,
};
use aiden_bots::application_service::{
    AppChatStorePort, AppLegacyTranscriptWipePort, AppMigrationSealPort, BotApplicationError,
};
use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};
use tempfile::TempDir;

/// rust-only: a profile the Electron app already migrated is not migrated or wiped again
#[test]
fn a_profile_the_electron_app_already_migrated_is_not_migrated_or_wiped_again() {
    let profile = TempDir::new().unwrap();
    let seal = FileMigrationSealAdapter::new(profile.path());
    let wipe = FileLegacyTranscriptWipeAdapter::new(profile.path(), Arc::new(|_| Ok(())));
    assert!(!seal.is_sealed().unwrap());
    assert!(!wipe.is_done().unwrap());

    std::fs::write(
        profile.path().join("bot-service/bot-capability-migration-seal.json"),
        r#"{"version":1,"sealedAt":1790000000000}"#,
    )
    .unwrap();
    std::fs::write(
        profile.path().join("bot-legacy-transcripts-wiped.json"),
        "{\"version\":1,\"wipedAt\":1790000000000}\n",
    )
    .unwrap();
    assert!(seal.is_sealed().unwrap());
    assert!(wipe.is_done().unwrap());

    // A damaged seal stops the start; it never counts as "not migrated yet".
    std::fs::write(profile.path().join("bot-service/bot-capability-migration-seal.json"), "{}").unwrap();
    assert_eq!(seal.is_sealed().unwrap_err().to_string(), "Bot capability migration seal is invalid.");
}

/// rust-only: the markers this app writes are the ones it and the Electron app read
#[test]
fn the_markers_this_app_writes_are_the_ones_the_electron_app_reads() {
    let profile = TempDir::new().unwrap();
    let seal = FileMigrationSealAdapter::new(profile.path());
    let wipe = FileLegacyTranscriptWipeAdapter::new(profile.path(), Arc::new(|_| Ok(())));
    seal.seal().unwrap();
    wipe.mark_done().unwrap();
    assert!(seal.is_sealed().unwrap());
    assert!(wipe.is_done().unwrap());
    let read = |name: &str| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(profile.path().join(name)).unwrap()).unwrap()
    };
    assert!(read("bot-service/bot-capability-migration-seal.json")["sealedAt"].is_i64());
    assert!(read("bot-legacy-transcripts-wiped.json")["wipedAt"].is_i64());
}

/// rust-only: a refused chat deletion keeps the chat and the refusal's own type
#[test]
fn a_refused_chat_deletion_keeps_the_chat_and_the_refusals_own_type() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(ChatStore::new(dir.path().to_path_buf(), ChatStoreOptions::default()));
    store
        .create(NewChat { id: Some("chat-1".to_owned()), bot_id: Some("bot-1".to_owned()), ..Default::default() })
        .unwrap();
    let port = ChatStoreAdapter::new(store);
    let refusal = port
        .remove("chat-1", &|chat| {
            assert_eq!(chat.and_then(|c| c.bot_id.as_deref()), Some("bot-1"));
            Err(BotApplicationError::InventoryLeaseInvalid("moved on".to_owned()))
        })
        .unwrap_err();
    assert!(matches!(refusal, BotApplicationError::InventoryLeaseInvalid(_)));
    assert!(port.get("chat-1").unwrap().is_some());
    port.remove("chat-1", &|_| Ok(())).unwrap();
    assert!(port.get("chat-1").unwrap().is_none());
}

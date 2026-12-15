//! port-of: main/handlers/bot-pending-changes.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_bot_handlers::bot_pending_changes::{
    BOT_PENDING_CHANGES_RETIRED_CHANNEL, BotPendingChangeCleanupPort, register_bot_pending_change_cleanup,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, DocumentOwnerController, IpcResult, RendererDocumentOwner};
use aiden_json::json;
use async_trait::async_trait;
use pretty_assertions::assert_eq;

struct CleanupPort {
    stored: Vec<String>,
    absent: Vec<String>,
    unavailable: Arc<AtomicBool>,
    destroy_on_absent: Option<DocumentOwnerController>,
}

#[async_trait]
impl BotPendingChangeCleanupPort for CleanupPort {
    async fn initialize(&self) -> IpcResult<()> {
        Ok(())
    }

    async fn stored_ids(&self) -> IpcResult<Vec<String>> {
        Ok(self.stored.clone())
    }

    async fn absent_authorities(&self, _ids: &[String]) -> IpcResult<Vec<String>> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err("Protected state unavailable.".to_owned());
        }
        if let Some(controller) = &self.destroy_on_absent {
            controller.destroy();
        }
        Ok(self.absent.clone())
    }
}

/// ts: retirement requires absence of both raw identity and authenticated authority
#[tokio::test]
async fn retirement_requires_absence_of_raw_identity_and_authenticated_authority() {
    let mut registry = BotHandlerRegistry::new();
    register_bot_pending_change_cleanup(
        &mut registry,
        Arc::new(CleanupPort {
            stored: vec!["corrupt_but_present".to_owned()],
            absent: vec!["corrupt_but_present".to_owned(), "deleted".to_owned()],
            unavailable: Arc::new(AtomicBool::new(false)),
            destroy_on_absent: None,
        }),
    );
    assert_eq!(
        registry
            .invoke_live(
                BOT_PENDING_CHANGES_RETIRED_CHANNEL,
                json!(["corrupt_but_present", "deleted", "live_authority"])
            )
            .await
            .unwrap(),
        json!(["deleted"])
    );
    assert!(registry.invoke_live(BOT_PENDING_CHANGES_RETIRED_CHANNEL, json!(["../other"])).await.is_err());
}

/// ts: unreadable protected authority and a closed document cannot produce deletion proof
#[tokio::test]
async fn unreadable_protected_authority_and_closed_document_cannot_produce_deletion_proof() {
    let (owner, controller) = RendererDocumentOwner::controllable();
    let unavailable = Arc::new(AtomicBool::new(true));
    let mut registry = BotHandlerRegistry::new();
    register_bot_pending_change_cleanup(
        &mut registry,
        Arc::new(CleanupPort {
            stored: vec![],
            absent: vec!["bot_a".to_owned()],
            unavailable: unavailable.clone(),
            destroy_on_absent: Some(controller),
        }),
    );
    let err = registry.invoke(BOT_PENDING_CHANGES_RETIRED_CHANNEL, owner.clone(), json!(["bot_a"])).await.unwrap_err();
    assert!(err.contains("Protected state unavailable"), "unexpected: {err}");

    unavailable.store(false, Ordering::SeqCst);
    let err = registry.invoke(BOT_PENDING_CHANGES_RETIRED_CHANNEL, owner, json!(["bot_a"])).await.unwrap_err();
    assert!(err.contains("document"), "unexpected: {err}");
}

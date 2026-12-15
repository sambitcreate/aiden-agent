//! port-of: main/services/telegram/telegram-bot-binding-authority.test.ts

use std::sync::{Arc, Mutex};

use aiden_telegram::binding_authority::{TelegramBotBindingAuthorityNarrower, TelegramBotBindingNarrowingPort};
use aiden_telegram::binding_store::TelegramBotBinding;
use async_trait::async_trait;

fn disabled_binding(bot_id: &str) -> TelegramBotBinding {
    TelegramBotBinding {
        bot_id: bot_id.to_owned(),
        profile: "work".into(),
        chat_id: 42,
        thread_id: None,
        owner_user_id: 7,
        workspace_id: "external".into(),
        backing_workspace_id: "managed".into(),
        backing_chat_id: "telegram-bot-11111111-1111-4111-8111-111111111111".into(),
        created_at: 1,
        updated_at: 2,
        enabled: false,
    }
}

struct RecordingNarrowingStore {
    events: Mutex<Vec<String>>,
}

#[async_trait]
impl TelegramBotBindingNarrowingPort for RecordingNarrowingStore {
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        self.events.lock().unwrap().push(format!("disable-bot:{bot_id}"));
        Ok(disabled_binding(bot_id))
    }

    async fn unbind_profile(&self, profile: &str) -> Result<usize, String> {
        self.events.lock().unwrap().push(format!("disable-profile:{profile}"));
        Ok(2)
    }
}

/// ts: direct disconnect and profile reset share a reduction-only authority surface
#[tokio::test]
async fn direct_disconnect_and_profile_reset_share_reduction_only_authority_surface() {
    let store = Arc::new(RecordingNarrowingStore { events: Mutex::new(Vec::new()) });
    let authority = TelegramBotBindingAuthorityNarrower::new(store.clone());

    assert!(!authority.disable_bot("bot:one").await.unwrap().enabled);
    assert_eq!(authority.disable_profile("work").await.unwrap(), 2);
    assert_eq!(
        *store.events.lock().unwrap(),
        vec!["disable-bot:bot:one".to_owned(), "disable-profile:work".to_owned()]
    );
}

struct PoisonedNarrowingStore {
    calls: Mutex<usize>,
}

#[async_trait]
impl TelegramBotBindingNarrowingPort for PoisonedNarrowingStore {
    async fn unbind(&self, _bot_id: &str) -> Result<TelegramBotBinding, String> {
        *self.calls.lock().unwrap() += 1;
        Err("independent binding authority unavailable".to_owned())
    }

    async fn unbind_profile(&self, _profile: &str) -> Result<usize, String> {
        *self.calls.lock().unwrap() += 1;
        Err("independent binding authority unavailable".to_owned())
    }
}

/// ts: protected-store poison fails closed without a widening fallback
#[tokio::test]
async fn protected_store_poison_fails_closed_without_widening_fallback() {
    let store = Arc::new(PoisonedNarrowingStore { calls: Mutex::new(0) });
    let authority = TelegramBotBindingAuthorityNarrower::new(store.clone());

    let err1 = authority.disable_bot("bot:one").await.unwrap_err();
    assert!(err1.contains("independent binding authority unavailable"));
    let err2 = authority.disable_profile("work").await.unwrap_err();
    assert!(err2.contains("independent binding authority unavailable"));
    assert_eq!(*store.calls.lock().unwrap(), 2);
}

//! port-of: main/services/telegram/telegram-bot-binding-platform.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_telegram::binding_platform::{
    TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE, UnavailableTelegramBotBindingStore,
    revoke_telegram_bot_notice_if_supported,
};
use aiden_telegram::binding_store::{TelegramBotBindingInput, TelegramBotBindingStorePort};

/// ts: unsupported Bot bindings leave ordinary Telegram routing healthy and unbound
#[tokio::test]
async fn unsupported_bot_bindings_leave_ordinary_telegram_routing_healthy_and_unbound() {
    let store = UnavailableTelegramBotBindingStore;
    store.assert_healthy().await.unwrap();
    assert!(store.list(false).await.unwrap().is_empty());
    assert_eq!(store.get("bot", false).await.unwrap(), None);
    assert_eq!(store.resolve("default", 42, None).await.unwrap(), None);
    assert_eq!(store.unbind_profile("default").await.unwrap(), 0);
}

/// ts: unsupported Bot binding mutations fail closed
#[tokio::test]
async fn unsupported_bot_binding_mutations_fail_closed() {
    let store = UnavailableTelegramBotBindingStore;
    let err1 = store
        .bind(TelegramBotBindingInput {
            bot_id: "bot".into(),
            profile: "default".into(),
            chat_id: 42,
            thread_id: None,
            owner_user_id: 42,
            workspace_id: "workspace".into(),
            backing_workspace_id: "bot-workspace".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(err1, TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE);

    let err2 = store.unbind("bot").await.unwrap_err();
    assert_eq!(err2, TELEGRAM_BOT_BINDINGS_UNSUPPORTED_MESSAGE);
}

/// ts: ordinary Telegram cleanup cannot activate Bot notice storage on Linux
#[tokio::test]
async fn ordinary_telegram_cleanup_cannot_activate_bot_notice_storage_on_linux() {
    let called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&called);
    revoke_telegram_bot_notice_if_supported(false, "telegram:default:owner:7", move |_| {
        let flag = Arc::clone(&flag);
        async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert!(!called.load(Ordering::SeqCst));

    let flag2 = Arc::clone(&called);
    revoke_telegram_bot_notice_if_supported(true, "telegram:default:owner:7", move |_| {
        let flag = Arc::clone(&flag2);
        async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert!(called.load(Ordering::SeqCst));
}

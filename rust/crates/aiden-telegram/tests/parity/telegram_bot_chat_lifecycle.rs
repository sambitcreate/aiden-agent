//! port-of: main/services/telegram/telegram-bot-chat-lifecycle.test.ts

use aiden_telegram::bot_chat_lifecycle::{
    TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE, assert_telegram_backing_chat_may_be_deleted,
};
use aiden_telegram::types::TelegramBotBinding;

fn sample_binding() -> TelegramBotBinding {
    TelegramBotBinding {
        bot_id: "bot:one".into(),
        profile: "work".into(),
        chat_id: 7,
        thread_id: None,
        owner_user_id: 7,
        workspace_id: "external".into(),
        backing_workspace_id: "managed-home".into(),
        backing_chat_id: "telegram-bot-11111111-1111-4111-8111-111111111111".into(),
        created_at: 1,
        updated_at: 1,
        enabled: true,
    }
}

/// ts: enabled backing conversation deletion is rejected with fixed product-safe copy
#[tokio::test]
async fn enabled_backing_conversation_deletion_is_rejected_with_fixed_product_safe_copy() {
    let binding = sample_binding();
    let b = binding.clone();
    let err = assert_telegram_backing_chat_may_be_deleted(&binding.bot_id, &binding.backing_chat_id, |_| async move {
        Ok(Some(b))
    })
    .await
    .unwrap_err();
    assert_eq!(err, TELEGRAM_BACKING_CHAT_DELETE_BLOCKED_MESSAGE);
}

/// ts: ordinary and disabled backing conversations remain deletable
#[tokio::test]
async fn ordinary_and_disabled_backing_conversations_remain_deletable() {
    let binding = sample_binding();
    let disabled = TelegramBotBinding { enabled: false, ..binding.clone() };

    assert_telegram_backing_chat_may_be_deleted(&binding.bot_id, &binding.backing_chat_id, |_| async { Ok(None) })
        .await
        .unwrap();

    let d = disabled.clone();
    assert_telegram_backing_chat_may_be_deleted(
        &binding.bot_id,
        &binding.backing_chat_id,
        |_| async move { Ok(Some(d)) },
    )
    .await
    .unwrap();

    let b = binding.clone();
    assert_telegram_backing_chat_may_be_deleted(&binding.bot_id, "chat:ordinary", |_| async move { Ok(Some(b)) })
        .await
        .unwrap();
}

/// rust-only: binding state that cannot be read blocks the deletion
#[tokio::test]
async fn unreadable_binding_state_blocks_the_deletion() {
    let binding = sample_binding();
    let error = assert_telegram_backing_chat_may_be_deleted(&binding.bot_id, &binding.backing_chat_id, |_| async {
        Err("Telegram binding state is unavailable.".to_owned())
    })
    .await
    .unwrap_err();
    assert_eq!(error, "Telegram binding state is unavailable.");
}

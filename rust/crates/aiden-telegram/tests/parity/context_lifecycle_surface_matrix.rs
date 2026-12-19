//! port-of: main/services/context-lifecycle-surface-matrix.test.ts

use aiden_telegram::telegram_turn::telegram_chat_id;

/// ts: ordinary Telegram journals remain profile/workspace scoped and distinct from Bot backing chats
#[test]
fn ordinary_telegram_journals_remain_profile_and_workspace_scoped() {
    assert_eq!(telegram_chat_id(42, None, None), "telegram-42");
    assert_eq!(telegram_chat_id(42, Some("workspace-a"), None), "telegram-42-workspace-a");
    assert_eq!(telegram_chat_id(42, Some("workspace-a"), Some("work")), "telegram-work-42-workspace-a");
}

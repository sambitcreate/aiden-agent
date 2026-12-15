//! port-of: main/services/telegram/telegram-bot-binding-validation.test.ts

use std::sync::Arc;

use aiden_telegram::binding_store::TelegramBotBinding;
use aiden_telegram::binding_validation::{
    TelegramBotBindingValidationCopy, TelegramBotBindingValidationDeps, TelegramBotBindingValidator,
    ValidatedChatAccess, ValidatedManagedWorkspace,
};
use aiden_telegram::queue::TelegramBotBindingSnapshot;
use async_trait::async_trait;

fn sample_binding() -> TelegramBotBinding {
    TelegramBotBinding {
        bot_id: "bot:planner".into(),
        profile: "work".into(),
        chat_id: 42,
        thread_id: Some(8),
        owner_user_id: 7,
        workspace_id: "external-project".into(),
        backing_workspace_id: "11111111-1111-4111-8111-111111111111".into(),
        backing_chat_id: "telegram-bot-11111111-1111-4111-8111-111111111111".into(),
        created_at: 1,
        updated_at: 2,
        enabled: true,
    }
}

fn snapshot(b: &TelegramBotBinding) -> TelegramBotBindingSnapshot {
    TelegramBotBindingSnapshot {
        bot_id: b.bot_id.clone(),
        profile: b.profile.clone(),
        chat_id: b.chat_id,
        thread_id: b.thread_id,
        owner_user_id: b.owner_user_id,
        workspace_id: b.workspace_id.clone(),
        backing_workspace_id: b.backing_workspace_id.clone(),
        backing_chat_id: b.backing_chat_id.clone(),
        enabled: Some(b.enabled),
    }
}

struct StubValidationDeps {
    bot: Result<Option<String>, String>,
    owner: Result<Option<i64>, String>,
    active: Result<Option<TelegramBotBinding>, String>,
    managed_ws: Result<ValidatedManagedWorkspace, String>,
    access: Result<ValidatedChatAccess, String>,
}

impl StubValidationDeps {
    fn valid(b: &TelegramBotBinding) -> Self {
        Self {
            bot: Ok(Some(b.bot_id.clone())),
            owner: Ok(Some(b.owner_user_id)),
            active: Ok(Some(b.clone())),
            managed_ws: Ok(ValidatedManagedWorkspace {
                bot_id: b.bot_id.clone(),
                workspace_id: b.backing_workspace_id.clone(),
            }),
            access: Ok(ValidatedChatAccess { bot_id: b.bot_id.clone(), chat_id: b.backing_chat_id.clone() }),
        }
    }
}

#[async_trait]
impl TelegramBotBindingValidationDeps for StubValidationDeps {
    async fn get_bot(&self, _bot_id: &str) -> Result<Option<String>, String> {
        self.bot.clone()
    }
    async fn get_profile_owner_user_id(&self, _profile: &str) -> Result<Option<i64>, String> {
        self.owner.clone()
    }
    async fn get_active_binding(&self, _bot_id: &str) -> Result<Option<TelegramBotBinding>, String> {
        self.active.clone()
    }
    async fn resolve_managed_workspace(&self, _bot_id: &str) -> Result<ValidatedManagedWorkspace, String> {
        self.managed_ws.clone()
    }
    async fn get_chat_access(&self, _chat_id: &str) -> Result<ValidatedChatAccess, String> {
        self.access.clone()
    }
}

/// ts: production Bot binding validation accepts only the exact live route
#[tokio::test]
async fn production_bot_binding_validation_accepts_only_exact_live_route() {
    let b = sample_binding();
    let validator = TelegramBotBindingValidator::new(Arc::new(StubValidationDeps::valid(&b)));
    assert_eq!(validator.validate(&snapshot(&b)).await, Ok(()));
}

/// ts: missing, mismatched, and archived Bot identities use fixed unavailable copy
#[tokio::test]
async fn missing_mismatched_and_archived_bot_identities_use_fixed_unavailable_copy() {
    let b = sample_binding();
    for bot in [None, Some("bot:other".to_owned())] {
        let mut deps = StubValidationDeps::valid(&b);
        deps.bot = Ok(bot);
        let validator = TelegramBotBindingValidator::new(Arc::new(deps));
        assert_eq!(
            validator.validate(&snapshot(&b)).await.unwrap_err(),
            TelegramBotBindingValidationCopy::UNAVAILABLE_OR_ARCHIVED
        );
    }
}

/// ts: stale route fields, disabled records, and profile-owner drift fail independently
#[tokio::test]
async fn stale_route_fields_disabled_records_and_owner_drift_fail_independently() {
    let b = sample_binding();
    let stale_cases: Vec<Option<TelegramBotBinding>> = vec![
        None,
        Some(TelegramBotBinding { enabled: false, ..b.clone() }),
        Some(TelegramBotBinding { profile: "personal".into(), ..b.clone() }),
        Some(TelegramBotBinding { chat_id: 43, ..b.clone() }),
        Some(TelegramBotBinding { thread_id: Some(9), ..b.clone() }),
        Some(TelegramBotBinding { owner_user_id: 8, ..b.clone() }),
        Some(TelegramBotBinding { workspace_id: "other".into(), ..b.clone() }),
        Some(TelegramBotBinding { backing_workspace_id: "other".into(), ..b.clone() }),
        Some(TelegramBotBinding {
            backing_chat_id: "telegram-bot-22222222-2222-4222-8222-222222222222".into(),
            ..b.clone()
        }),
    ];
    for active in stale_cases {
        let mut deps = StubValidationDeps::valid(&b);
        deps.active = Ok(active);
        let validator = TelegramBotBindingValidator::new(Arc::new(deps));
        assert_eq!(
            validator.validate(&snapshot(&b)).await.unwrap_err(),
            TelegramBotBindingValidationCopy::BINDING_CHANGED
        );
    }

    let mut owner_deps = StubValidationDeps::valid(&b);
    owner_deps.owner = Ok(Some(99));
    let validator = TelegramBotBindingValidator::new(Arc::new(owner_deps));
    assert_eq!(validator.validate(&snapshot(&b)).await.unwrap_err(), TelegramBotBindingValidationCopy::OWNER_MISMATCH);
}

/// ts: managed-home and chat-policy identity mismatches use fixed conversation copy
#[tokio::test]
async fn managed_home_and_chat_policy_identity_mismatches_use_fixed_conversation_copy() {
    let b = sample_binding();
    let mut c1 = StubValidationDeps::valid(&b);
    c1.managed_ws =
        Ok(ValidatedManagedWorkspace { bot_id: "bot:other".into(), workspace_id: b.backing_workspace_id.clone() });
    let mut c2 = StubValidationDeps::valid(&b);
    c2.managed_ws = Ok(ValidatedManagedWorkspace {
        bot_id: b.bot_id.clone(),
        workspace_id: "22222222-2222-4222-8222-222222222222".into(),
    });
    let mut c3 = StubValidationDeps::valid(&b);
    c3.access = Ok(ValidatedChatAccess { bot_id: "bot:other".into(), chat_id: b.backing_chat_id.clone() });
    let mut c4 = StubValidationDeps::valid(&b);
    c4.access = Ok(ValidatedChatAccess { bot_id: b.bot_id.clone(), chat_id: "chat:other".into() });

    for deps in [c1, c2, c3, c4] {
        let validator = TelegramBotBindingValidator::new(Arc::new(deps));
        assert_eq!(
            validator.validate(&snapshot(&b)).await.unwrap_err(),
            TelegramBotBindingValidationCopy::CONVERSATION_MISMATCH
        );
    }
}

/// ts: private dependency failures collapse to one fixed repair message
#[tokio::test]
async fn private_dependency_failures_collapse_to_one_fixed_repair_message() {
    let b = sample_binding();
    let expected = TelegramBotBindingValidationCopy::temporarily_unavailable();
    for idx in 0..5 {
        let mut deps = StubValidationDeps::valid(&b);
        match idx {
            0 => deps.bot = Err("private storage detail".into()),
            1 => deps.owner = Err("private storage detail".into()),
            2 => deps.active = Err("private storage detail".into()),
            3 => deps.managed_ws = Err("private storage detail".into()),
            _ => deps.access = Err("private storage detail".into()),
        }
        let validator = TelegramBotBindingValidator::new(Arc::new(deps));
        assert_eq!(validator.validate(&snapshot(&b)).await.unwrap_err(), expected);
    }
}

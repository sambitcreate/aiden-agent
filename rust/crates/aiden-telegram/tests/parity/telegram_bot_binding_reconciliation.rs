//! port-of: main/services/telegram/telegram-bot-binding-reconciliation.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_telegram::binding_authority::{TelegramBotBindingAuthorityNarrower, TelegramBotBindingNarrowingPort};
use aiden_telegram::binding_reconciliation::{
    ReconciledBackingChat, TelegramBotBindingReconciliationDeps, TelegramBotBindingReconciliationResult,
    TelegramBotMutationOps, reconcile_telegram_bot_bindings,
};
use aiden_telegram::binding_store::TelegramBotBinding;
use async_trait::async_trait;

const BOT_ID: &str = "bot:planner";
const HOME_ID: &str = "11111111-1111-4111-8111-111111111111";
const CHAT_ID: &str = "telegram-bot-11111111-1111-4111-8111-111111111111";

fn make_binding(enabled: bool) -> TelegramBotBinding {
    TelegramBotBinding {
        bot_id: BOT_ID.into(),
        profile: "work".into(),
        chat_id: 42,
        thread_id: None,
        owner_user_id: 7,
        workspace_id: "external-project".into(),
        backing_workspace_id: HOME_ID.into(),
        backing_chat_id: CHAT_ID.into(),
        created_at: 1,
        updated_at: 1,
        enabled,
    }
}

fn make_chat(bot_id: &str) -> ReconciledBackingChat {
    ReconciledBackingChat { id: CHAT_ID.into(), workspace_id: HOME_ID.into(), bot_id: Some(bot_id.to_owned()) }
}

struct NarrowPort {
    disabled: Arc<Mutex<Vec<String>>>,
    fail_disable: bool,
}

#[async_trait]
impl TelegramBotBindingNarrowingPort for NarrowPort {
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        if self.fail_disable {
            return Err("disk unavailable".to_owned());
        }
        self.disabled.lock().unwrap().push(bot_id.to_owned());
        Ok(make_binding(false))
    }

    async fn unbind_profile(&self, _profile: &str) -> Result<usize, String> {
        Err("startup reconciliation never disables a whole profile".to_owned())
    }
}

struct StubMutationOps {
    home_id: String,
    fail_create: bool,
    chats: Arc<Mutex<HashMap<String, ReconciledBackingChat>>>,
    creates: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl TelegramBotMutationOps for StubMutationOps {
    fn managed_workspace_id(&self) -> &str {
        &self.home_id
    }

    async fn create_chat(&self, audience_id: &str, chat_id: &str) -> Result<ReconciledBackingChat, String> {
        self.creates.lock().unwrap().push((audience_id.to_owned(), chat_id.to_owned()));
        if self.fail_create {
            return Err("create failed".to_owned());
        }
        let created =
            ReconciledBackingChat { id: chat_id.to_owned(), workspace_id: HOME_ID.into(), bot_id: Some(BOT_ID.into()) };
        self.chats.lock().unwrap().insert(created.id.clone(), created.clone());
        Ok(created)
    }
}

struct Fixture {
    bindings: Vec<TelegramBotBinding>,
    chats: Arc<Mutex<HashMap<String, ReconciledBackingChat>>>,
    disabled: Arc<Mutex<Vec<String>>>,
    creates: Arc<Mutex<Vec<(String, String)>>>,
    authority: TelegramBotBindingAuthorityNarrower,
    home_id: String,
    access_bot_id: String,
    fail_create: bool,
    fail_access: bool,
}

impl Fixture {
    fn new() -> Self {
        let disabled = Arc::new(Mutex::new(Vec::new()));
        let authority = TelegramBotBindingAuthorityNarrower::new(Arc::new(NarrowPort {
            disabled: Arc::clone(&disabled),
            fail_disable: false,
        }));
        Self {
            bindings: vec![make_binding(true)],
            chats: Arc::new(Mutex::new(HashMap::new())),
            disabled,
            creates: Arc::new(Mutex::new(Vec::new())),
            authority,
            home_id: HOME_ID.into(),
            access_bot_id: BOT_ID.into(),
            fail_create: false,
            fail_access: false,
        }
    }

    fn with_fail_disable(mut self) -> Self {
        self.authority = TelegramBotBindingAuthorityNarrower::new(Arc::new(NarrowPort {
            disabled: Arc::clone(&self.disabled),
            fail_disable: true,
        }));
        self
    }
}

#[async_trait]
impl TelegramBotBindingReconciliationDeps for Fixture {
    async fn list_bindings(&self) -> Result<Vec<TelegramBotBinding>, String> {
        Ok(self.bindings.clone())
    }

    async fn disable_binding(&self, bot_id: &str) -> Result<(), String> {
        self.authority.disable_bot(bot_id).await.map(|_| ())
    }

    async fn with_bot_mutation(&self, _bot_id: &str) -> Result<Box<dyn TelegramBotMutationOps>, String> {
        Ok(Box::new(StubMutationOps {
            home_id: self.home_id.clone(),
            fail_create: self.fail_create,
            chats: Arc::clone(&self.chats),
            creates: Arc::clone(&self.creates),
        }))
    }

    async fn get_chat(&self, chat_id: &str) -> Result<Option<ReconciledBackingChat>, String> {
        Ok(self.chats.lock().unwrap().get(chat_id).cloned())
    }

    async fn get_chat_access_bot_id(&self, _chat_id: &str) -> Result<String, String> {
        if self.fail_access {
            return Err("policy unavailable".to_owned());
        }
        Ok(self.access_bot_id.clone())
    }
}

/// ts: repairs a binding committed before its backing chat and is idempotent after restart
#[tokio::test]
async fn repairs_binding_committed_before_backing_chat_and_is_idempotent() {
    let f = Fixture::new();
    let first = reconcile_telegram_bot_bindings(&f).await.unwrap();
    let second = reconcile_telegram_bot_bindings(&f).await.unwrap();

    assert_eq!(first, TelegramBotBindingReconciliationResult { inspected: 1, repaired: 1, disabled: 0 });
    assert_eq!(second, TelegramBotBindingReconciliationResult { inspected: 1, repaired: 0, disabled: 0 });
    assert_eq!(*f.creates.lock().unwrap(), vec![("telegram:work:owner:7".to_owned(), CHAT_ID.to_owned())]);
    assert!(f.disabled.lock().unwrap().is_empty());
    assert_eq!(f.chats.lock().unwrap().get(CHAT_ID).unwrap().workspace_id, HOME_ID);
}

/// ts: keeps an exact existing backing chat enabled only when its policy is accessible
#[tokio::test]
async fn keeps_exact_existing_backing_chat_enabled_when_policy_is_accessible() {
    let f = Fixture::new();
    f.chats.lock().unwrap().insert(CHAT_ID.into(), make_chat(BOT_ID));
    let res = reconcile_telegram_bot_bindings(&f).await.unwrap();
    assert_eq!(res, TelegramBotBindingReconciliationResult { inspected: 1, repaired: 0, disabled: 0 });
    assert!(f.creates.lock().unwrap().is_empty());
    assert!(f.disabled.lock().unwrap().is_empty());
}

/// ts: durably disables bindings with a mismatched home, chat, or policy owner
#[tokio::test]
async fn durably_disables_bindings_with_mismatched_home_chat_or_policy_owner() {
    let mut f1 = Fixture::new();
    f1.home_id = "22222222-2222-4222-8222-222222222222".into();

    let f2 = Fixture::new();
    f2.chats.lock().unwrap().insert(CHAT_ID.into(), make_chat("bot:other"));

    let mut f3 = Fixture::new();
    f3.chats.lock().unwrap().insert(CHAT_ID.into(), make_chat(BOT_ID));
    f3.access_bot_id = "bot:other".into();

    let mut f4 = Fixture::new();
    f4.chats.lock().unwrap().insert(CHAT_ID.into(), make_chat(BOT_ID));
    f4.fail_access = true;

    for f in [f1, f2, f3, f4] {
        let res = reconcile_telegram_bot_bindings(&f).await.unwrap();
        assert_eq!(res, TelegramBotBindingReconciliationResult { inspected: 1, repaired: 0, disabled: 1 });
        assert_eq!(*f.disabled.lock().unwrap(), vec![BOT_ID.to_owned()]);
    }
}

/// ts: disables a binding when backing-chat repair fails
#[tokio::test]
async fn disables_binding_when_backing_chat_repair_fails() {
    let mut f = Fixture::new();
    f.fail_create = true;
    let res = reconcile_telegram_bot_bindings(&f).await.unwrap();
    assert_eq!(res, TelegramBotBindingReconciliationResult { inspected: 1, repaired: 0, disabled: 1 });
    assert_eq!(*f.disabled.lock().unwrap(), vec![BOT_ID.to_owned()]);
}

/// ts: propagates a durable-disable failure so Telegram startup can remain closed
#[tokio::test]
async fn propagates_durable_disable_failure_so_telegram_startup_remains_closed() {
    let mut f = Fixture::new().with_fail_disable();
    f.home_id = "22222222-2222-4222-8222-222222222222".into();
    let err = reconcile_telegram_bot_bindings(&f).await.unwrap_err();
    assert!(err.contains("disk unavailable"));
}

/// ts: ignores disabled records returned by a defensive dependency
#[tokio::test]
async fn ignores_disabled_records_returned_by_defensive_dependency() {
    let mut f = Fixture::new();
    f.bindings = vec![make_binding(false)];
    let res = reconcile_telegram_bot_bindings(&f).await.unwrap();
    assert_eq!(res, TelegramBotBindingReconciliationResult { inspected: 0, repaired: 0, disabled: 0 });
}

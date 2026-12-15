//! port-of: main/handlers/bot-telegram.test.ts

use std::sync::{Arc, Mutex};

use aiden_skills::workspace_gate::{WorkspaceMutation, WorkspaceMutationGate};
use aiden_telegram::binding_authority::{TelegramBotBindingAuthorityNarrower, TelegramBotBindingNarrowingPort};
use aiden_telegram::binding_store::{TelegramBotBinding, TelegramBotBindingInput};
use aiden_telegram::bot_telegram_handler::{
    AsyncBotMutationGate, BotTelegramCreateChatInput, BotTelegramHandlerDeps, BotTelegramHandlers,
    BotTelegramMutationOps, BotTelegramProfile, BotTelegramTarget, ExistingBotChatInfo,
};
use aiden_telegram::profile_mutation_fence::{TELEGRAM_PROFILE_CHANGED_MESSAGE, TelegramProfileMutationFence};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Notify;

const OWNER: i64 = 4242;
const BACKING_CHAT: &str = "chat-backing-sentinel";
const BOT_HOME: &str = "ws-bot-home";

fn sample_profiles() -> Vec<BotTelegramProfile> {
    vec![
        BotTelegramProfile {
            name: "work".into(),
            has_token: true,
            enabled: Some(true),
            allowed_user_id: Some(OWNER),
            provider_id: Some("provider-telegram".into()),
            model: Some("model-telegram".into()),
            workspace_id: Some("ws-direct".into()),
        },
        BotTelegramProfile {
            name: "unpaired".into(),
            has_token: true,
            enabled: None,
            allowed_user_id: None,
            provider_id: None,
            model: None,
            workspace_id: Some("ws-direct".into()),
        },
        BotTelegramProfile {
            name: "tokenless".into(),
            has_token: false,
            enabled: None,
            allowed_user_id: Some(OWNER),
            provider_id: None,
            model: None,
            workspace_id: Some("ws-direct".into()),
        },
    ]
}

fn sample_targets(profile: &str) -> Vec<BotTelegramTarget> {
    if profile == "work" {
        vec![
            BotTelegramTarget {
                thread_id: 9,
                chat_id: OWNER,
                name: "Research".into(),
                workspace_id: Some("ws-thread".into()),
            },
            BotTelegramTarget {
                thread_id: 10,
                chat_id: 777,
                name: "Someone else's group".into(),
                workspace_id: Some("ws-thread".into()),
            },
            BotTelegramTarget { thread_id: 11, chat_id: OWNER, name: "Unplaced".into(), workspace_id: None },
        ]
    } else {
        Vec::new()
    }
}

struct RecordingNarrowPort {
    disabled: Arc<Mutex<Vec<String>>>,
    events: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl TelegramBotBindingNarrowingPort for RecordingNarrowPort {
    async fn unbind(&self, bot_id: &str) -> Result<TelegramBotBinding, String> {
        self.disabled.lock().unwrap().push(bot_id.to_owned());
        self.events.lock().unwrap().push(format!("disable:{bot_id}"));
        Ok(TelegramBotBinding {
            bot_id: bot_id.to_owned(),
            profile: "work".into(),
            chat_id: OWNER,
            thread_id: None,
            owner_user_id: OWNER,
            workspace_id: "ws-direct".into(),
            backing_workspace_id: BOT_HOME.into(),
            backing_chat_id: BACKING_CHAT.into(),
            created_at: 1,
            updated_at: 1,
            enabled: false,
        })
    }

    async fn unbind_profile(&self, _profile: &str) -> Result<usize, String> {
        Ok(0)
    }
}

struct TestMutationOps {
    bot_id: String,
    created_chats: Arc<Mutex<Vec<Value>>>,
    events: Arc<Mutex<Vec<String>>>,
    on_create_chat: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Drop for TestMutationOps {
    fn drop(&mut self) {
        self.events.lock().unwrap().push("mutation:end".into());
    }
}

#[async_trait]
impl BotTelegramMutationOps for TestMutationOps {
    fn managed_workspace_id(&self) -> &str {
        BOT_HOME
    }

    async fn create_chat(&self, input: BotTelegramCreateChatInput) -> Result<(), String> {
        self.created_chats.lock().unwrap().push(json!({
            "audienceId": input.audience_id,
            "chatId": input.chat_id,
            "providerId": input.provider_id,
            "model": input.model,
            "botId": self.bot_id,
        }));
        self.events.lock().unwrap().push("create".into());
        if let Some(ref f) = self.on_create_chat {
            f();
        }
        (input.assert_current)()?;
        Ok(())
    }
}

struct HandlerFixture {
    events: Arc<Mutex<Vec<String>>>,
    bound: Arc<Mutex<Vec<TelegramBotBindingInput>>>,
    created_chats: Arc<Mutex<Vec<Value>>>,
    disabled: Arc<Mutex<Vec<String>>>,
    mutated_bots: Arc<Mutex<Vec<String>>>,
    fence: Arc<TelegramProfileMutationFence>,
    bot_gate: AsyncBotMutationGate,
    authority: TelegramBotBindingAuthorityNarrower,
    workspaces: Arc<WorkspaceMutationGate>,
    existing_chat: Option<ExistingBotChatInfo>,
    chat_policy_bot_id: String,
    bot_mutation_unavailable: bool,
    on_create_chat: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl HandlerFixture {
    fn new() -> Self {
        let disabled = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let authority = TelegramBotBindingAuthorityNarrower::new(Arc::new(RecordingNarrowPort {
            disabled: Arc::clone(&disabled),
            events: Arc::clone(&events),
        }));
        Self {
            events,
            bound: Arc::new(Mutex::new(Vec::new())),
            created_chats: Arc::new(Mutex::new(Vec::new())),
            disabled,
            mutated_bots: Arc::new(Mutex::new(Vec::new())),
            fence: Arc::new(TelegramProfileMutationFence::new()),
            bot_gate: AsyncBotMutationGate::new(),
            authority,
            workspaces: Arc::new(WorkspaceMutationGate::new()),
            existing_chat: None,
            chat_policy_bot_id: "bot-1".into(),
            bot_mutation_unavailable: false,
            on_create_chat: None,
        }
    }
}

#[async_trait]
impl BotTelegramHandlerDeps for HandlerFixture {
    async fn with_bot_mutation(&self, bot_id: &str) -> Result<Box<dyn BotTelegramMutationOps>, String> {
        if self.bot_mutation_unavailable {
            return Err("Bot storage is unavailable.".to_owned());
        }
        self.mutated_bots.lock().unwrap().push(bot_id.to_owned());
        self.events.lock().unwrap().push("mutation:start".into());
        Ok(Box::new(TestMutationOps {
            bot_id: bot_id.to_owned(),
            created_chats: Arc::clone(&self.created_chats),
            events: Arc::clone(&self.events),
            on_create_chat: self.on_create_chat.clone(),
        }))
    }

    async fn get_chat_access_bot_id(&self, chat_id: &str) -> Result<String, String> {
        self.events.lock().unwrap().push(format!("policy:{chat_id}"));
        Ok(self.chat_policy_bot_id.clone())
    }

    async fn list_profiles(&self) -> Result<Vec<BotTelegramProfile>, String> {
        Ok(sample_profiles())
    }

    async fn list_targets(&self, profile: &str) -> Result<Vec<BotTelegramTarget>, String> {
        Ok(sample_targets(profile))
    }

    async fn get_binding(&self, _bot_id: &str) -> Result<Option<TelegramBotBinding>, String> {
        Ok(None)
    }

    async fn bind(&self, input: TelegramBotBindingInput) -> Result<TelegramBotBinding, String> {
        self.bound.lock().unwrap().push(input.clone());
        Ok(TelegramBotBinding {
            bot_id: input.bot_id,
            profile: input.profile,
            chat_id: input.chat_id,
            thread_id: input.thread_id,
            owner_user_id: input.owner_user_id,
            workspace_id: input.workspace_id,
            backing_workspace_id: input.backing_workspace_id,
            backing_chat_id: BACKING_CHAT.into(),
            created_at: 1,
            updated_at: 1,
            enabled: true,
        })
    }

    fn binding_authority(&self) -> &TelegramBotBindingAuthorityNarrower {
        &self.authority
    }

    fn profile_fence(&self) -> &TelegramProfileMutationFence {
        &self.fence
    }

    fn bot_mutation_gate(&self) -> &AsyncBotMutationGate {
        &self.bot_gate
    }

    fn workspace_gate(&self) -> &Arc<WorkspaceMutationGate> {
        &self.workspaces
    }

    async fn list_workspaces(&self) -> Result<Vec<(String, String)>, String> {
        Ok(vec![("ws-direct".into(), "Direct".into()), ("ws-thread".into(), "Thread".into())])
    }

    async fn workspace_exists(&self, workspace_id: &str) -> Result<bool, String> {
        Ok(workspace_id.starts_with("ws-"))
    }

    async fn get_chat(&self, _chat_id: &str) -> Result<Option<ExistingBotChatInfo>, String> {
        Ok(self.existing_chat.clone())
    }
}

/// ts: a direct-message binding targets the paired owner and creates the backing chat inside the Bot mutation
#[tokio::test]
async fn direct_message_binding_targets_paired_owner_and_creates_backing_chat() {
    let fixture = Arc::new(HandlerFixture::new());
    let handlers = BotTelegramHandlers::new(fixture.clone());

    let binding = handlers.bind_telegram(&json!({ "botId": "bot-1", "profile": "Work" })).await.unwrap();
    assert_eq!(binding.backing_chat_id, BACKING_CHAT);
    assert_eq!(*fixture.mutated_bots.lock().unwrap(), vec!["bot-1"]);
    assert_eq!(
        *fixture.bound.lock().unwrap(),
        vec![TelegramBotBindingInput {
            bot_id: "bot-1".into(),
            profile: "work".into(),
            chat_id: OWNER,
            thread_id: None,
            owner_user_id: OWNER,
            workspace_id: "ws-direct".into(),
            backing_workspace_id: BOT_HOME.into(),
        }]
    );
    assert_eq!(
        *fixture.created_chats.lock().unwrap(),
        vec![json!({
            "audienceId": format!("telegram:work:owner:{OWNER}"),
            "chatId": BACKING_CHAT,
            "providerId": "provider-telegram",
            "model": "model-telegram",
            "botId": "bot-1",
        })]
    );
    assert_eq!(
        *fixture.events.lock().unwrap(),
        vec!["mutation:start", "create", "mutation:end"],
        "the backing chat is created while the Bot mutation is held"
    );
}

/// ts: a thread binding only accepts the paired owner's own placed thread
#[tokio::test]
async fn thread_binding_only_accepts_paired_owners_own_placed_thread() {
    let fixture = Arc::new(HandlerFixture::new());
    let handlers = BotTelegramHandlers::new(fixture.clone());

    handlers.bind_telegram(&json!({ "botId": "bot-1", "profile": "work", "threadId": 9 })).await.unwrap();
    {
        let bound = fixture.bound.lock().unwrap();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].chat_id, OWNER);
        assert_eq!(bound[0].thread_id, Some(9));
        assert_eq!(bound[0].workspace_id, "ws-thread");
    }

    fixture.bound.lock().unwrap().clear();
    assert!(
        handlers
            .bind_telegram(&json!({ "botId": "bot-1", "profile": "work", "threadId": 10 }))
            .await
            .unwrap_err()
            .contains("no longer available")
    );
    assert!(
        handlers
            .bind_telegram(&json!({ "botId": "bot-1", "profile": "work", "threadId": 11 }))
            .await
            .unwrap_err()
            .contains("live folder workspace")
    );
    for malformed in [
        json!({ "botId": "bot-1", "profile": "work", "chatId": 777 }),
        json!({ "botId": "bot-1", "profile": "work", "threadId": 0 }),
        json!({ "botId": "bot-1", "profile": "work", "threadId": "9" }),
        json!({ "botId": "bot-1", "profile": "work", "threadId": null }),
        json!({ "botId": "../bot", "profile": "work" }),
        json!(["bot-1", "work"]),
    ] {
        assert!(handlers.bind_telegram(&malformed).await.is_err(), "{malformed}");
    }
    assert!(fixture.bound.lock().unwrap().is_empty());
}

/// ts: binding requires a profile with both a token and a paired owner
#[tokio::test]
async fn binding_requires_profile_with_token_and_paired_owner() {
    let fixture = Arc::new(HandlerFixture::new());
    let handlers = BotTelegramHandlers::new(fixture.clone());
    for profile in ["unpaired", "tokenless", "absent"] {
        let err = handlers.bind_telegram(&json!({ "botId": "bot-1", "profile": profile })).await.unwrap_err();
        assert!(err.contains("token and paired owner"));
    }
    assert!(fixture.bound.lock().unwrap().is_empty());
}

/// ts: an existing backing chat is reused only when it belongs to the same Bot home and policy
#[tokio::test]
async fn existing_backing_chat_reused_only_when_same_bot_home_and_policy() {
    let mut reused_f = HandlerFixture::new();
    reused_f.existing_chat =
        Some(ExistingBotChatInfo { bot_id: Some("bot-1".into()), workspace_id: Some(BOT_HOME.into()) });
    let reused_f = Arc::new(reused_f);
    let handlers = BotTelegramHandlers::new(reused_f.clone());
    handlers.bind_telegram(&json!({ "botId": "bot-1", "profile": "work" })).await.unwrap();
    assert!(reused_f.created_chats.lock().unwrap().is_empty());
    assert!(reused_f.disabled.lock().unwrap().is_empty());
    assert!(reused_f.events.lock().unwrap().contains(&format!("policy:{BACKING_CHAT}")));

    let bad_cases = [
        (Some("bot-2".into()), Some(BOT_HOME.into()), "bot-1", "different backing home"),
        (Some("bot-1".into()), Some("ws-other".into()), "bot-1", "different backing home"),
        (Some("bot-1".into()), Some(BOT_HOME.into()), "bot-2", "invalid access state"),
    ];
    for (bot_id, ws_id, policy_bot, expected_msg) in bad_cases {
        let mut f = HandlerFixture::new();
        f.existing_chat = Some(ExistingBotChatInfo { bot_id, workspace_id: ws_id });
        f.chat_policy_bot_id = policy_bot.into();
        let f = Arc::new(f);
        let h = BotTelegramHandlers::new(f.clone());
        let err = h.bind_telegram(&json!({ "botId": "bot-1", "profile": "work" })).await.unwrap_err();
        assert!(err.contains(expected_msg));
        assert_eq!(*f.disabled.lock().unwrap(), vec!["bot-1"]);
        assert!(f.created_chats.lock().unwrap().is_empty());
    }
}

/// ts: a profile reset or workspace change during binding fences the backing chat and rolls back
#[tokio::test]
async fn profile_reset_or_workspace_change_during_binding_fences_and_rolls_back() {
    // Case 1: destructive profile reset invalidates in-flight binding synchronously.
    let mut f1 = HandlerFixture::new();
    let fence1 = Arc::clone(&f1.fence);
    let reset_handle = Arc::new(Mutex::new(None::<tokio::task::JoinHandle<&'static str>>));
    let rh = Arc::clone(&reset_handle);
    f1.on_create_chat = Some(Arc::new(move || {
        let fut = fence1.run_destructive("work", || async { "reset" });
        *rh.lock().unwrap() = Some(tokio::spawn(fut));
    }));
    let f1 = Arc::new(f1);
    let h1 = BotTelegramHandlers::new(f1.clone());
    let err = h1.bind_telegram(&json!({ "botId": "bot-1", "profile": "work" })).await.unwrap_err();
    assert_eq!(err, TELEGRAM_PROFILE_CHANGED_MESSAGE);
    assert_eq!(*f1.disabled.lock().unwrap(), vec!["bot-1"]);
    let handle = reset_handle.lock().unwrap().take().unwrap();
    let reset_res = handle.await.unwrap();
    assert_eq!(reset_res, "reset");

    // Case 2: a workspace change during binding aborts its admission and rolls back.
    let mut f2 = HandlerFixture::new();
    let change = Arc::new(Mutex::new(None::<WorkspaceMutation>));
    f2.on_create_chat = Some(Arc::new({
        let (gate, change) = (Arc::clone(&f2.workspaces), Arc::clone(&change));
        move || *change.lock().unwrap() = Some(gate.begin("ws-direct").unwrap())
    }));
    let f2 = Arc::new(f2);
    let h2 = BotTelegramHandlers::new(f2.clone());
    let bind = json!({ "botId": "bot-1", "profile": "work" });
    let err2 = h2.bind_telegram(&bind).await.unwrap_err();
    assert!(err2.contains("workspace changed before binding completed"), "{err2}");
    assert_eq!(*f2.disabled.lock().unwrap(), vec!["bot-1"]);

    // A workspace that is still changing refuses the binding before anything is stored.
    assert_eq!(h2.bind_telegram(&bind).await.unwrap_err(), "The workspace is changing. Try again in a moment.");
    assert_eq!(f2.bound.lock().unwrap().len(), 1);
    drop(change.lock().unwrap().take());
    // The admission was released, so the workspace can change again afterwards.
    f2.workspaces.begin("ws-direct").unwrap().end();
}

/// ts: unbinding narrows authority even when Bot mutation is unavailable, serialized per Bot
#[tokio::test]
async fn unbinding_narrows_authority_even_when_bot_mutation_unavailable() {
    let mut f = HandlerFixture::new();
    f.bot_mutation_unavailable = true;
    let f = Arc::new(f);
    let handlers = Arc::new(BotTelegramHandlers::new(f.clone()));

    let release = Arc::new(Notify::new());
    let rel_clone = Arc::clone(&release);
    let f_run = Arc::clone(&f);
    let entered = Arc::new(Notify::new());
    let ent_clone = Arc::clone(&entered);
    let running = tokio::spawn(async move {
        f_run
            .bot_gate
            .run("bot-1", move || async move {
                ent_clone.notify_one();
                rel_clone.notified().await;
                Ok::<(), String>(())
            })
            .await
    });
    entered.notified().await;

    let h_unbind = Arc::clone(&handlers);
    let unbinding = tokio::spawn(async move { h_unbind.unbind_telegram(&json!("bot-1")).await });
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    assert!(f.disabled.lock().unwrap().is_empty());

    release.notify_one();
    running.await.unwrap().unwrap();
    unbinding.await.unwrap().unwrap();
    assert_eq!(*f.disabled.lock().unwrap(), vec!["bot-1"]);
    assert!(f.mutated_bots.lock().unwrap().is_empty());
    assert!(handlers.unbind_telegram(&json!("../bot")).await.unwrap_err().contains("bot id"));
}

/// ts: binding targets list paired direct messages and placed threads with workspace names
#[tokio::test]
async fn binding_targets_list_paired_dms_and_placed_threads_with_workspace_names() {
    let fixture = Arc::new(HandlerFixture::new());
    let handlers = BotTelegramHandlers::new(fixture);
    let options = handlers.list_telegram_targets().await.unwrap();
    let work: Vec<_> = options
        .iter()
        .filter(|o| o.profile == "work")
        .map(|o| (o.label.as_str(), o.chat_id, o.thread_id, o.workspace_name.as_deref()))
        .collect();
    assert_eq!(
        work,
        vec![
            ("work · Direct message", OWNER, None, Some("Direct")),
            ("work · Research", OWNER, Some(9), Some("Thread")),
            ("work · Someone else's group", 777, Some(10), Some("Thread")),
            ("work · Unplaced", OWNER, Some(11), None),
        ]
    );
    assert!(!options.iter().any(|o| o.profile == "unpaired" && o.label.ends_with("Direct message")));
}

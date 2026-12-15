//! port-of: main/services/telegram/telegram-turn.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_telegram::queue::{TelegramAttachment, TelegramBotBindingSnapshot, TelegramSkillInvocation};
use aiden_telegram::telegram_turn::{
    BotTurnAuthorityPreflightInput, ChatTurnLease, CreateTelegramChatInput, ResolvedTelegramProvider,
    SendTelegramTurnOptions, TelegramBackgroundOwner, TelegramChatRecord, TelegramChatStore, TelegramLlmClient,
    TelegramLlmStartOptions, TelegramLlmStartParams, TelegramOwnerEvent, TelegramStoredProviderRef, TelegramTurnDeps,
    TelegramTurnResult, TelegramTurnTerminal, TelegramWorkspaceResolution, ensure_telegram_chat, send_telegram_turn,
    telegram_chat_id,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

/// Records the order of `settle` and `release` calls.
#[derive(Clone, Default)]
struct RecordingLease(Arc<Mutex<Vec<&'static str>>>);
impl ChatTurnLease for RecordingLease {
    fn release(&self) {
        self.0.lock().unwrap().push("release");
    }
    fn settle_async_work(&self) {
        self.0.lock().unwrap().push("settle");
    }
}

type StartFn =
    Box<dyn Fn(&str, TelegramLlmStartParams, TelegramBackgroundOwner, TelegramLlmStartOptions) -> bool + Send + Sync>;

struct StubLlm {
    allow_begin: bool,
    begin_calls: AtomicUsize,
    start_calls: AtomicUsize,
    on_start: Option<StartFn>,
    lease: RecordingLease,
}

impl StubLlm {
    fn new(on_start: Option<StartFn>) -> Self {
        Self {
            allow_begin: true,
            begin_calls: AtomicUsize::new(0),
            start_calls: AtomicUsize::new(0),
            on_start,
            lease: RecordingLease::default(),
        }
    }
}

#[async_trait]
impl TelegramLlmClient for StubLlm {
    fn begin_chat_turn(&self, _chat_id: &str, _turn_id: &str, _owner_id: &str) -> Option<Box<dyn ChatTurnLease>> {
        self.begin_calls.fetch_add(1, Ordering::SeqCst);
        self.allow_begin.then(|| Box::new(self.lease.clone()) as Box<dyn ChatTurnLease>)
    }

    async fn start(
        &self,
        stream_id: &str,
        params: TelegramLlmStartParams,
        owner: TelegramBackgroundOwner,
        options: TelegramLlmStartOptions,
    ) -> Result<bool, String> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(ref f) = self.on_start { Ok(f(stream_id, params, owner, options)) } else { Ok(true) }
    }

    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }

    async fn wait_for_chat_idle(&self, _chat_id: &str) -> bool {
        true
    }
}

struct StubChatStore {
    existing: Mutex<Option<TelegramChatRecord>>,
    created: Mutex<Vec<CreateTelegramChatInput>>,
    gets: Mutex<Vec<String>>,
    appended: Mutex<Vec<(String, String, String)>>,
    on_append: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl StubChatStore {
    fn new(existing: Option<TelegramChatRecord>) -> Self {
        Self {
            existing: Mutex::new(existing),
            created: Mutex::new(Vec::new()),
            gets: Mutex::new(Vec::new()),
            appended: Mutex::new(Vec::new()),
            on_append: None,
        }
    }
}

#[async_trait]
impl TelegramChatStore for StubChatStore {
    async fn create(&self, input: CreateTelegramChatInput) -> Result<TelegramChatRecord, String> {
        let rec = TelegramChatRecord {
            id: input.id.clone(),
            workspace_id: input.workspace_id.clone(),
            bot_id: input.bot_id.clone(),
            provider_id: input.provider_id.clone(),
            model: input.model.clone(),
            title: input.title.clone(),
            updated_at: 1,
        };
        self.created.lock().unwrap().push(input);
        *self.existing.lock().unwrap() = Some(rec.clone());
        Ok(rec)
    }

    async fn get(&self, id: &str) -> Result<Option<TelegramChatRecord>, String> {
        self.gets.lock().unwrap().push(id.to_owned());
        let guard = self.existing.lock().unwrap();
        Ok(guard.as_ref().filter(|c| c.id == id).cloned())
    }

    async fn append_message(
        &self,
        id: &str,
        role: &str,
        content: &str,
        _attachments: &[TelegramAttachment],
        _provider_id: Option<&str>,
        _model: Option<&str>,
    ) -> Result<TelegramChatRecord, String> {
        self.appended.lock().unwrap().push((id.to_owned(), role.to_owned(), content.to_owned()));
        if let Some(ref f) = self.on_append {
            f();
        }
        Ok(TelegramChatRecord {
            id: id.to_owned(),
            workspace_id: None,
            bot_id: None,
            provider_id: None,
            model: None,
            title: "Telegram".into(),
            updated_at: 2,
        })
    }
}

fn mock_provider_ref() -> TelegramStoredProviderRef {
    TelegramStoredProviderRef {
        id: "openai".into(),
        kind: "openai".into(),
        label: "OpenAI".into(),
        base_url: Some("https://api.openai.com/v1".into()),
        needs_key: true,
        deployment: None,
        is_builtin: None,
    }
}

struct StubTurnDeps {
    llm: StubLlm,
    store: StubChatStore,
    provider: Option<(String, String)>,
    requested_provider: Mutex<Option<(Option<String>, Option<String>)>>,
    workspace: TelegramWorkspaceResolution,
    broadcasts: Mutex<Vec<TelegramChatRecord>>,
    preflight_error: Option<String>,
    preflight_seen: Mutex<Option<BotTurnAuthorityPreflightInput>>,
}

impl StubTurnDeps {
    fn new(llm: StubLlm, store: StubChatStore) -> Self {
        Self {
            llm,
            store,
            provider: Some(("openai".into(), "gpt-4o".into())),
            requested_provider: Mutex::new(None),
            workspace: TelegramWorkspaceResolution::Assistant,
            broadcasts: Mutex::new(Vec::new()),
            preflight_error: None,
            preflight_seen: Mutex::new(None),
        }
    }
}

#[async_trait]
impl TelegramTurnDeps for StubTurnDeps {
    fn llm_client(&self) -> &dyn TelegramLlmClient {
        &self.llm
    }
    fn chat_store(&self) -> &dyn TelegramChatStore {
        &self.store
    }
    async fn resolve_provider(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<Option<ResolvedTelegramProvider>, String> {
        *self.requested_provider.lock().unwrap() = Some((provider_id.map(str::to_owned), model.map(str::to_owned)));
        Ok(self.provider.as_ref().map(|(pid, m)| ResolvedTelegramProvider {
            provider_id: pid.clone(),
            model: m.clone(),
            provider: mock_provider_ref(),
        }))
    }
    fn broadcast_metadata(&self, chat: &TelegramChatRecord) {
        self.broadcasts.lock().unwrap().push(chat.clone());
    }
    async fn resolve_workspace(&self, _workspace_id: Option<&str>) -> Result<TelegramWorkspaceResolution, String> {
        Ok(self.workspace.clone())
    }
    async fn preflight_bot_turn_authority(&self, input: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        *self.preflight_seen.lock().unwrap() = Some(input);
        match &self.preflight_error {
            Some(err) => Err(err.clone()),
            None => Ok(()),
        }
    }
}

fn bot_binding() -> TelegramBotBindingSnapshot {
    TelegramBotBindingSnapshot {
        bot_id: "bot-a".into(),
        profile: "work".into(),
        chat_id: 100,
        thread_id: None,
        owner_user_id: 123,
        workspace_id: "work".into(),
        backing_workspace_id: "bot-home-a".into(),
        backing_chat_id: "telegram-work-bot-a".into(),
        enabled: Some(true),
    }
}

/// ts: telegramChatId returns telegram-<userId>
#[test]
fn telegram_chat_id_returns_telegram_user_id() {
    assert_eq!(telegram_chat_id(123, None, None), "telegram-123");
    assert_eq!(telegram_chat_id(0, None, None), "telegram-0");
}

/// ts: telegramChatId namespaces named Telegram profiles without changing the default legacy id
#[test]
fn telegram_chat_id_namespaces_named_profiles_without_changing_default() {
    assert_eq!(telegram_chat_id(123, None, Some("default")), "telegram-123");
    assert_eq!(telegram_chat_id(123, None, Some("work")), "telegram-work-123");
    assert_ne!(
        telegram_chat_id(123, Some("workspace-a"), Some("work")),
        telegram_chat_id(123, Some("workspace-a"), Some("notes"))
    );
}

/// ts: workspace Telegram turn starts assistant automation with the selected workspace
#[tokio::test]
async fn workspace_telegram_turn_starts_assistant_automation() {
    let seen = Arc::new(Mutex::new(None::<(TelegramLlmStartParams, TelegramLlmStartOptions)>));
    let seen_clone = Arc::clone(&seen);
    let llm = StubLlm::new(Some(Box::new(move |stream_id, params, owner, opts| {
        *seen_clone.lock().unwrap() = Some((params, opts));
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "done".into() });
        true
    })));
    let mut deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    deps.workspace = TelegramWorkspaceResolution::Project { workspace_id: "workspace-a".into() };
    let chat_id = telegram_chat_id(123, Some("workspace-a"), None);

    send_telegram_turn(&deps, &chat_id, "list files", None, &[], SendTelegramTurnOptions::default()).await.unwrap();

    assert_eq!(chat_id, "telegram-123-workspace-a");
    let (params, opts) = seen.lock().unwrap().take().unwrap();
    assert_eq!(params.chat_id, chat_id);
    assert_eq!(params.workspace_id.as_deref(), Some("workspace-a"));
    assert_eq!(params.mode.as_deref(), Some("assistant-automation"));
    assert_eq!(opts.interaction_surface, "telegram");
}

/// ts: stale Telegram workspace errors before generation
#[tokio::test]
async fn stale_telegram_workspace_errors_before_generation() {
    let llm = StubLlm::new(Some(Box::new(|stream_id, _, owner, _| {
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "done".into() });
        true
    })));
    let mut deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    deps.workspace = TelegramWorkspaceResolution::Stale;

    let res = send_telegram_turn(
        &deps,
        &telegram_chat_id(123, Some("missing"), None),
        "list files",
        None,
        &[],
        SendTelegramTurnOptions::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        res,
        TelegramTurnResult {
            ok: false,
            content: String::new(),
            error: Some(
                "The Telegram workspace is no longer available. Choose a folder workspace in Aiden Settings.".into()
            ),
        }
    );
    assert_eq!(deps.llm.start_calls.load(Ordering::SeqCst), 0);
}

/// ts: assistant-only Telegram turn preserves the owner chat and assistant mode
#[tokio::test]
async fn assistant_only_telegram_turn_preserves_owner_chat_and_mode() {
    let seen = Arc::new(Mutex::new(None::<(TelegramLlmStartParams, TelegramLlmStartOptions)>));
    let seen_clone = Arc::clone(&seen);
    let llm = StubLlm::new(Some(Box::new(move |stream_id, params, owner, opts| {
        *seen_clone.lock().unwrap() = Some((params, opts));
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "done".into() });
        true
    })));
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    let chat_id = telegram_chat_id(123, None, None);

    send_telegram_turn(&deps, &chat_id, "settings help", None, &[], SendTelegramTurnOptions::default()).await.unwrap();

    let (params, opts) = seen.lock().unwrap().take().unwrap();
    assert_eq!(params.chat_id, "telegram-123");
    assert_eq!(params.workspace_id, None);
    assert_eq!(params.mode.as_deref(), Some("assistant-unattended"));
    assert_eq!(opts.interaction_surface, "telegram");
}

/// ts: bot-bound Telegram turn omits assistant mode while retaining the Pi admission path
#[tokio::test]
async fn bot_bound_telegram_turn_omits_assistant_mode_while_retaining_pi_admission() {
    let seen = Arc::new(Mutex::new(None::<(TelegramLlmStartParams, TelegramLlmStartOptions)>));
    let seen_clone = Arc::clone(&seen);
    let llm = StubLlm::new(Some(Box::new(move |stream_id, params, owner, opts| {
        *seen_clone.lock().unwrap() = Some((params, opts));
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "done".into() });
        true
    })));
    let binding = bot_binding();
    let store = StubChatStore::new(Some(TelegramChatRecord {
        id: binding.backing_chat_id.clone(),
        bot_id: Some(binding.bot_id.clone()),
        workspace_id: Some(binding.backing_workspace_id.clone()),
        provider_id: Some("openai".into()),
        model: Some("gpt-4o".into()),
        title: "Bot A".into(),
        updated_at: 1,
    }));
    let deps = StubTurnDeps::new(llm, store);

    let res = send_telegram_turn(
        &deps,
        &binding.backing_chat_id,
        "bot prompt",
        Some(TelegramWorkspaceResolution::Project { workspace_id: "bot-home-a".into() }),
        &[],
        SendTelegramTurnOptions { binding: Some(binding.clone()), ..Default::default() },
    )
    .await
    .unwrap();

    assert!(res.ok);
    let (params, opts) = seen.lock().unwrap().take().unwrap();
    assert_eq!(params.chat_id, binding.backing_chat_id);
    assert_eq!(params.workspace_id.as_deref(), Some("bot-home-a"));
    assert_eq!(params.mode, None);
    assert_eq!(opts.bot_audience_id.as_deref(), Some("telegram:work:owner:123"));
    assert!(!opts.allow_computer_use);
    assert!(!opts.allow_subagents);
    assert!(!opts.allow_mcp_tools);
    assert_eq!(opts.interaction_surface, "telegram");
    assert_eq!(*deps.requested_provider.lock().unwrap(), Some((Some("openai".into()), Some("gpt-4o".into()))));
}

/// ts: bot-bound Telegram rejects a non-exact provider resolution before durable append
#[tokio::test]
async fn bot_bound_telegram_rejects_non_exact_provider_resolution_before_append() {
    let binding = bot_binding();
    let store = StubChatStore::new(Some(TelegramChatRecord {
        id: binding.backing_chat_id.clone(),
        bot_id: Some(binding.bot_id.clone()),
        workspace_id: Some(binding.backing_workspace_id.clone()),
        provider_id: Some("provider-bot".into()),
        model: Some("model-bot".into()),
        title: "Bot A".into(),
        updated_at: 1,
    }));
    let mut deps = StubTurnDeps::new(StubLlm::new(None), store);
    deps.provider = Some(("provider-profile".into(), "model-profile".into()));

    let err = send_telegram_turn(
        &deps,
        &binding.backing_chat_id,
        "must not persist",
        Some(TelegramWorkspaceResolution::Project { workspace_id: binding.backing_workspace_id.clone() }),
        &[],
        SendTelegramTurnOptions { binding: Some(binding.clone()), ..Default::default() },
    )
    .await
    .unwrap_err();
    assert!(err.contains("no longer resolves exactly"));
    assert!(deps.store.appended.lock().unwrap().is_empty());
    assert_eq!(deps.llm.begin_calls.load(Ordering::SeqCst), 0);
    assert_eq!(deps.llm.start_calls.load(Ordering::SeqCst), 0);
}

/// ts: bot-bound Telegram preflights protected runtime authority before reserving or appending
#[tokio::test]
async fn bot_bound_telegram_preflights_protected_runtime_authority_before_appending() {
    let binding = bot_binding();
    let store = StubChatStore::new(Some(TelegramChatRecord {
        id: binding.backing_chat_id.clone(),
        bot_id: Some(binding.bot_id.clone()),
        workspace_id: Some(binding.backing_workspace_id.clone()),
        provider_id: Some("provider-bot".into()),
        model: Some("model-bot".into()),
        title: "Bot A".into(),
        updated_at: 1,
    }));
    let mut deps = StubTurnDeps::new(StubLlm::new(None), store);
    deps.provider = Some(("provider-bot".into(), "model-bot".into()));
    deps.preflight_error = Some("protected Bot policy uses another model".into());

    let err = send_telegram_turn(
        &deps,
        &binding.backing_chat_id,
        "must not persist",
        Some(TelegramWorkspaceResolution::Project { workspace_id: binding.backing_workspace_id.clone() }),
        &[],
        SendTelegramTurnOptions { binding: Some(binding.clone()), ..Default::default() },
    )
    .await
    .unwrap_err();
    assert!(err.contains("protected Bot policy uses another model"));
    assert_eq!(
        *deps.preflight_seen.lock().unwrap(),
        Some(BotTurnAuthorityPreflightInput {
            audience_id: "telegram:work:owner:123".into(),
            bot_id: "bot-a".into(),
            chat_id: binding.backing_chat_id,
            provider_id: "provider-bot".into(),
            model: "model-bot".into(),
        })
    );
    assert!(deps.store.appended.lock().unwrap().is_empty());
    assert_eq!(deps.llm.begin_calls.load(Ordering::SeqCst), 0);
    assert_eq!(deps.llm.start_calls.load(Ordering::SeqCst), 0);
}

/// ts: createTelegramBackgroundOwner exposes telegram:<streamId> documentId and resolves terminal on chat:done
#[tokio::test]
async fn background_owner_exposes_document_id_and_resolves_terminal_on_done() {
    let (owner, terminal) = TelegramBackgroundOwner::new("stream-abc", None);
    assert_eq!(owner.document_id(), "telegram:stream-abc");
    owner.send(TelegramOwnerEvent::Done { stream_id: "stream-abc".into(), content: "hello".into() }).unwrap();
    assert_eq!(
        terminal.await.unwrap(),
        TelegramTurnTerminal::Done { stream_id: "stream-abc".into(), content: "hello".into() }
    );
}

/// ts: createTelegramBackgroundOwner captures chat:delta events into deltas
#[test]
fn background_owner_captures_delta_events() {
    let (owner, _rx) = TelegramBackgroundOwner::new("stream-1", None);
    owner.send(TelegramOwnerEvent::Delta("Hello".into())).unwrap();
    owner.send(TelegramOwnerEvent::Delta(" ".into())).unwrap();
    owner.send(TelegramOwnerEvent::Delta("world".into())).unwrap();
    owner.send(TelegramOwnerEvent::Delta(String::new())).unwrap();
    assert_eq!(owner.deltas(), vec!["Hello", " ", "world"]);
}

/// ts: sendTelegramTurn returns ok with content when start resolves true and terminal has content
#[tokio::test]
async fn send_telegram_turn_returns_ok_with_content() {
    let llm = StubLlm::new(Some(Box::new(|stream_id, _, owner, _| {
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "hello world".into() });
        true
    })));
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    let res =
        send_telegram_turn(&deps, "telegram-123", "ping", None, &[], SendTelegramTurnOptions::default()).await.unwrap();
    assert_eq!(res, TelegramTurnResult { ok: true, content: "hello world".into(), error: None });
    let appended = deps.store.appended.lock().unwrap();
    assert_eq!(appended.len(), 1);
    assert_eq!(appended[0].1, "user");
    assert_eq!(appended[0].2, "ping");
}

/// ts: sendTelegramTurn reports in-progress when beginChatTurn returns null
#[tokio::test]
async fn send_telegram_turn_reports_in_progress_when_begin_returns_none() {
    let mut llm = StubLlm::new(None);
    llm.allow_begin = false;
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    let res =
        send_telegram_turn(&deps, "telegram-123", "ping", None, &[], SendTelegramTurnOptions::default()).await.unwrap();
    assert!(!res.ok);
    assert!(res.error.unwrap().to_ascii_lowercase().contains("in progress"));
}

/// ts: sendTelegramTurn reports no provider when resolveProvider returns null
#[tokio::test]
async fn send_telegram_turn_reports_no_provider_when_resolve_provider_returns_none() {
    let mut deps = StubTurnDeps::new(StubLlm::new(None), StubChatStore::new(None));
    deps.provider = None;
    let res =
        send_telegram_turn(&deps, "telegram-123", "ping", None, &[], SendTelegramTurnOptions::default()).await.unwrap();
    assert!(!res.ok);
    assert!(res.error.unwrap().to_ascii_lowercase().contains("provider"));
}

/// ts: sendTelegramTurn returns error when the terminal is a ChatError
#[tokio::test]
async fn send_telegram_turn_returns_error_on_chat_error() {
    let llm = StubLlm::new(Some(Box::new(|stream_id, _, owner, _| {
        let _ = owner.send(TelegramOwnerEvent::Error {
            stream_id: stream_id.to_owned(),
            message: "boom".into(),
            content: Some("partial".into()),
        });
        true
    })));
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    let res =
        send_telegram_turn(&deps, "telegram-123", "ping", None, &[], SendTelegramTurnOptions::default()).await.unwrap();
    assert!(!res.ok);
    assert_eq!(res.error.as_deref(), Some("boom"));
    assert_eq!(res.content, "partial");
}

/// ts: ensureTelegramChat creates a chat when none exists and reuses an existing one
#[tokio::test]
async fn ensure_telegram_chat_creates_when_missing_and_reuses_existing() {
    let deps = StubTurnDeps::new(StubLlm::new(None), StubChatStore::new(None));
    let first = ensure_telegram_chat(&deps, 123, "Telegram Owner", Some("openai"), Some("gpt-4o"), None, None, None)
        .await
        .unwrap();
    assert_eq!(first, "telegram-123");
    assert_eq!(*deps.store.gets.lock().unwrap(), vec!["telegram-123"]);
    assert_eq!(deps.store.created.lock().unwrap().len(), 1);
    assert_eq!(deps.store.created.lock().unwrap()[0].id, "telegram-123");
    assert_eq!(deps.broadcasts.lock().unwrap().len(), 1);

    let second = ensure_telegram_chat(&deps, 123, "Telegram Owner", Some("openai"), Some("gpt-4o"), None, None, None)
        .await
        .unwrap();
    assert_eq!(second, "telegram-123");
    assert_eq!(deps.store.created.lock().unwrap().len(), 1);
    assert_eq!(deps.broadcasts.lock().unwrap().len(), 2);
}

/// ts: ensureTelegramChat tags a bot backing chat with botId
#[tokio::test]
async fn ensure_telegram_chat_tags_bot_backing_chat_with_bot_id() {
    let deps = StubTurnDeps::new(StubLlm::new(None), StubChatStore::new(None));
    let binding = bot_binding();
    let chat_id = ensure_telegram_chat(
        &deps,
        123,
        "Bot A",
        Some("openai"),
        Some("gpt-4o"),
        Some("bot-home-a"),
        Some("work"),
        Some(&binding),
    )
    .await
    .unwrap();
    assert_eq!(chat_id, "telegram-work-bot-a");
    let created = &deps.store.created.lock().unwrap()[0];
    assert_eq!(created.id, "telegram-work-bot-a");
    assert_eq!(created.workspace_id.as_deref(), Some("bot-home-a"));
    assert_eq!(created.bot_id.as_deref(), Some("bot-a"));
}

/// ts: ensureTelegramChat refuses to reuse an untagged or differently tagged bot backing chat
#[tokio::test]
async fn ensure_telegram_chat_refuses_untagged_or_differently_tagged_bot_backing_chat() {
    let binding = bot_binding();
    let store = StubChatStore::new(Some(TelegramChatRecord {
        id: binding.backing_chat_id.clone(),
        workspace_id: None,
        bot_id: None,
        provider_id: None,
        model: None,
        title: "Existing".into(),
        updated_at: 1,
    }));
    let deps = StubTurnDeps::new(StubLlm::new(None), store);
    let err = ensure_telegram_chat(
        &deps,
        123,
        "Bot A",
        Some("openai"),
        Some("gpt-4o"),
        Some("bot-home-a"),
        Some("work"),
        Some(&binding),
    )
    .await
    .unwrap_err();
    assert!(err.contains("different bot or workspace binding"));
}

/// ts: owner.send throws after destroy is called
#[test]
fn owner_send_throws_after_destroy_is_called() {
    let (owner, _rx) = TelegramBackgroundOwner::new("stream-x", None);
    assert!(!owner.is_destroyed());
    owner.destroy();
    assert!(owner.is_destroyed());
    let err =
        owner.send(TelegramOwnerEvent::Done { stream_id: "stream-x".into(), content: "late".into() }).unwrap_err();
    assert!(err.contains("no longer active"));
}

/// ts: Telegram skill provenance reaches generation while only raw user text is persisted
#[tokio::test]
async fn skill_provenance_reaches_generation_while_only_raw_user_text_is_persisted() {
    let selection = TelegramSkillInvocation { workspace_id: "project".into(), invocation_id: "opaque-skill".into() };
    let expected = selection.clone();
    let llm = StubLlm::new(Some(Box::new(move |stream_id, params, owner, opts| {
        assert_eq!(opts.telegram_skill_invocation.as_ref(), Some(&expected));
        assert_eq!(params.user_content, "inspect this patch");
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "Reviewed".into() });
        true
    })));
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    let res = send_telegram_turn(
        &deps,
        "telegram-test",
        "inspect this patch",
        Some(TelegramWorkspaceResolution::Project { workspace_id: "project".into() }),
        &[],
        SendTelegramTurnOptions { skill_invocation: Some(selection), ..Default::default() },
    )
    .await
    .unwrap();
    assert!(res.ok);
    let appended: Vec<String> = deps.store.appended.lock().unwrap().iter().map(|(_, _, c)| c.clone()).collect();
    assert_eq!(appended, vec!["inspect this patch".to_owned()]);
}

/// ts: Stop during transcript append prevents a later generation start
#[tokio::test]
async fn stop_during_transcript_append_prevents_later_generation_start() {
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let mut store = StubChatStore::new(None);
    store.on_append = Some(Arc::new(move || cancel_trigger.cancel()));
    let deps = StubTurnDeps::new(StubLlm::new(None), store);
    let res = send_telegram_turn(
        &deps,
        "telegram-42",
        "work",
        None,
        &[],
        SendTelegramTurnOptions { cancel: Some(cancel), ..Default::default() },
    )
    .await
    .unwrap();
    assert!(!res.ok);
    assert!(res.error.unwrap().contains("stopped before"));
    assert_eq!(deps.llm.start_calls.load(Ordering::SeqCst), 0);
    assert_eq!(deps.store.appended.lock().unwrap().len(), 1);
}

/// rust-only: the run carries the shared provider fingerprint, with the label and a strict built-in flag
#[tokio::test]
async fn the_run_carries_the_shared_provider_fingerprint_and_a_base36_stream_id() {
    let seen = Arc::new(Mutex::new(None::<(String, String)>));
    let sink = Arc::clone(&seen);
    let llm = StubLlm::new(Some(Box::new(move |stream_id, _, owner, opts| {
        *sink.lock().unwrap() = Some((stream_id.to_owned(), opts.provider_fingerprint));
        let _ = owner.send(TelegramOwnerEvent::Done { stream_id: stream_id.to_owned(), content: "ok".into() });
        true
    })));
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    send_telegram_turn(&deps, "telegram-1", "hi", None, &[], SendTelegramTurnOptions::default()).await.unwrap();
    let (stream_id, fingerprint) = seen.lock().unwrap().take().unwrap();
    // `scheduledProviderFingerprint(MOCK_PROVIDER)` from the TypeScript module.
    assert_eq!(fingerprint, "b9768e47ccb4fe17fe91900f880831fc70be381b05673fabe144f0d3e3361f73");
    let parts: Vec<&str> = stream_id.split('-').collect();
    assert_eq!((parts.len(), parts[0]), (3, "telegram"));
    let started = u64::from_str_radix(parts[1], 36).unwrap();
    assert!(started > 1_600_000_000_000 && started < 10_000_000_000_000, "{stream_id}");
    assert_eq!(*deps.llm.lease.0.lock().unwrap(), vec!["settle", "release"]);
}

/// rust-only: a turn whose future is dropped gives the chat back and closes its owner
#[tokio::test]
async fn a_dropped_turn_releases_the_chat_and_closes_its_owner() {
    let owner_slot = Arc::new(Mutex::new(None::<TelegramBackgroundOwner>));
    let sink = Arc::clone(&owner_slot);
    let llm = StubLlm::new(Some(Box::new(move |_, _, owner, _| {
        *sink.lock().unwrap() = Some(owner);
        true
    })));
    let deps = StubTurnDeps::new(llm, StubChatStore::new(None));
    {
        let turn = send_telegram_turn(&deps, "telegram-1", "hi", None, &[], SendTelegramTurnOptions::default());
        tokio::pin!(turn);
        for _ in 0..8 {
            assert!(futures_poll(turn.as_mut()).await.is_none(), "the generation never finishes");
        }
    }
    assert_eq!(*deps.llm.lease.0.lock().unwrap(), vec!["settle", "release"]);
    assert!(owner_slot.lock().unwrap().as_ref().unwrap().is_destroyed());
}

async fn futures_poll<F: Future>(mut future: std::pin::Pin<&mut F>) -> Option<F::Output> {
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(match future.as_mut().poll(cx) {
            std::task::Poll::Ready(value) => Some(value),
            std::task::Poll::Pending => None,
        })
    })
    .await
}

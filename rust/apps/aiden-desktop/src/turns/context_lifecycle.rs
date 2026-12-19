//! `main/services/context-lifecycle-service-main.ts`: the one lifecycle every surface compacts a
//! saved chat through, over the desktop's chats, journals, providers, hooks and settings.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::CancelSignal;
use aiden_agent_runtime::SessionPort;
use aiden_agent_runtime::side_call_prefix::{SideCallPrefix, chat_side_call_prefixes};
use aiden_chat_orchestration::context_lifecycle::{
    CompactChatResult, CompactionPreferences, CompactionRuntime, ContextLifecycleAudience, ContextLifecyclePorts,
    ContextLifecycleService, ContextLifecycleSource,
};
use aiden_chat_orchestration::service::{ServiceDispatcher, pre_compact_instructions};
use aiden_chat_orchestration::{ChatTurnAdmission, ChatTurnLease, Deployment, GenerationService, ModelCatalog as _};
use aiden_chats::ChatStore;
use aiden_chats::application::persisted_chat_workspace_id;
use aiden_compaction::coordinator::SummaryInstructionsHook;
use aiden_compaction::vcc::{LocalCompiler, local_compiler};
use aiden_compaction::{CompactionListener, SummaryAccounting};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::compaction::{CompactionEngine, compaction_engine_from};
use aiden_generation_core::contracts::UsageOwner;
use aiden_hooks::{
    HookDispatcher, HooksToolSurface, WorkspaceChatHookOptions, WorkspaceChatHookTarget, WorkspaceChatHooks,
};
use aiden_json::{Object, Value};
use aiden_pi_ai::Model;
use aiden_provider_prefs::thinking::ThinkingModel;
use async_trait::async_trait;

use super::generation::{ProviderBook, Sessions};

const ASSISTANT_WORKSPACE_ID: &str = "assistant";
const NO_PROVIDER: &str = "The saved provider is unavailable.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the lifecycle reads and writes of the app.
pub struct DesktopLifecycleDeps {
    pub chats: Arc<ChatStore>,
    pub stores: Arc<PortableConfigStores>,
    pub sessions: Arc<Sessions>,
    pub service: GenerationService,
    pub admission: ChatTurnAdmission,
    pub providers: ProviderBook,
    pub hooks: aiden_hooks::HookService,
    pub home: std::path::PathBuf,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdSource>,
}

struct Ports {
    deps: DesktopLifecycleDeps,
    /// The progress of the compaction a window shows, by chat.
    listeners: Mutex<HashMap<String, CompactionListener>>,
}

impl Ports {
    fn settings(&self) -> Object {
        let settings = self.deps.stores.settings.load().ok();
        settings.as_ref().and_then(Value::as_object).cloned().unwrap_or_default()
    }

    fn model(&self, provider_id: &str, model: &str) -> Result<(Model, Deployment), String> {
        self.deps.providers.resolve(provider_id, model).ok_or_else(|| NO_PROVIDER.to_owned())
    }

    /// The chat's project folder; a No workspace chat runs only global and chat hooks.
    fn workspace_root(&self, chat: &Object) -> Option<String> {
        let workspace = self.deps.stores.get_workspace(&persisted_chat_workspace_id(chat)).ok().flatten()?;
        if workspace.get("noWorkspace") == Some(&Value::Bool(true)) {
            return None;
        }
        workspace.get("folderPath").and_then(Value::as_str).filter(|folder| !folder.is_empty()).map(str::to_owned)
    }
}

fn text<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

/// The level the audience asks for: a Telegram profile's own, else the one saved for the model.
fn requested_thinking_level(
    settings: &Object,
    audience: &ContextLifecycleAudience,
    provider_id: &str,
    model_id: &str,
) -> Option<String> {
    if let ContextLifecycleAudience::Telegram { profile, .. } = audience {
        let own = settings.get("telegramProfiles").and_then(|profiles| profiles.get(profile));
        return own
            .and_then(|profile| profile.get("thinkingLevel"))
            .and_then(Value::as_str)
            .or_else(|| text(settings, "telegramThinkingLevel"))
            .map(str::to_owned);
    }
    let settings = serde_json::from_str(&aiden_json::to_string(&Value::Object(settings.clone()))).ok()?;
    aiden_subagents::model_runtime::saved_thinking_level_for(&settings, provider_id, model_id)
}

#[async_trait]
impl ContextLifecyclePorts for Ports {
    async fn preferences(&self) -> CompactionPreferences {
        let settings = self.settings();
        CompactionPreferences {
            engine: compaction_engine_from(settings.get("compactionEngine")),
            model_overrides: settings.get("compactionModelOverrides").cloned(),
        }
    }
    async fn skills_enabled(&self) -> bool {
        self.settings().get("skillsEnabled") != Some(&Value::Bool(false))
    }
    async fn get_chat(&self, chat_id: &str) -> Result<Option<Object>, String> {
        self.deps.chats.get(chat_id).map_err(|error| error.to_string())
    }
    async fn chats_by_bot(&self, bot_id: &str) -> Result<Vec<Object>, String> {
        let chats = self.deps.chats.list(None).map_err(|error| error.to_string())?;
        Ok(chats.into_iter().filter(|chat| text(chat, "botId") == Some(bot_id)).collect())
    }
    fn begin_chat_turn(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Option<ChatTurnLease> {
        self.deps.admission.try_begin(chat_id, turn_id, owner_id, self.deps.service.is_busy(chat_id))
    }
    async fn open_session(&self, chat_id: &str) -> Result<Option<Arc<dyn SessionPort>>, String> {
        // The lifecycle projects the chat itself when Skills are off.
        self.deps.sessions.open_journal(chat_id).map(Some)
    }
    async fn resolve_local_model(&self, provider_id: &str, model: &str, _: &str) -> Result<Model, String> {
        self.model(provider_id, model).map(|(model, _)| model)
    }
    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model: &str,
        _: &CancelSignal,
        _: &str,
    ) -> Result<CompactionRuntime, String> {
        let (model, _) = self.model(provider_id, model)?;
        Ok(CompactionRuntime { provider_id: model.provider.clone(), model, runtime: self.deps.service.runtime_port() })
    }
    async fn resolve_thinking_level(
        &self,
        _: &Object,
        audience: &ContextLifecycleAudience,
        runtime: &CompactionRuntime,
    ) -> Result<String, String> {
        let requested = requested_thinking_level(&self.settings(), audience, &runtime.provider_id, &runtime.model.id);
        let model = ThinkingModel {
            reasoning: Some(runtime.model.reasoning),
            thinking_level_map: runtime.model.thinking_level_map.clone(),
        };
        let level = aiden_providers::generation_runtime::resolve_generation_thinking_level(
            &runtime.provider_id,
            &model,
            requested.as_deref(),
        );
        Ok(level.to_owned())
    }
    fn pre_compact(
        &self,
        chat: &Object,
        audience: &ContextLifecycleAudience,
        trigger: &'static str,
    ) -> Option<SummaryInstructionsHook> {
        let surface = HooksToolSurface {
            usage_source: Some("chat".to_owned()),
            interaction_surface: (audience.kind() == "telegram").then(|| "telegram".to_owned()),
            bot: text(chat, "botId").is_some(),
            assistant: persisted_chat_workspace_id(chat) == ASSISTANT_WORKSPACE_ID,
            harness_provider: text(chat, "providerId").is_some_and(aiden_goals::core::is_acp_harness_provider),
            ..HooksToolSurface::default()
        };
        if !aiden_hooks::runs_workspace_chat_hooks(&surface) {
            return None;
        }
        let target = WorkspaceChatHookTarget {
            chat_id: text(chat, "id")?.to_owned(),
            workspace_root: self.workspace_root(chat),
        };
        let service = self.deps.hooks.clone();
        let hooks = WorkspaceChatHooks::new(
            target,
            &self.deps.home.to_string_lossy(),
            Arc::new(move || Arc::new(ServiceDispatcher(service.clone())) as Arc<dyn HookDispatcher>),
            WorkspaceChatHookOptions::default(),
        );
        Some(pre_compact_instructions(hooks, trigger))
    }
    fn summary_accounting(&self, chat: &Object, runtime: &CompactionRuntime) -> Option<SummaryAccounting> {
        let owner = match text(chat, "botId") {
            Some(bot_id) => UsageOwner::Bot(bot_id.to_owned()),
            None => UsageOwner::Chat(text(chat, "id")?.to_owned()),
        };
        let (_, deployment) = self.model(&runtime.provider_id, &runtime.model.id).ok()?;
        let local = deployment == Deployment::Local;
        Some(self.deps.service.summary_accounting(owner, runtime.model.clone(), local))
    }
    // The next SessionStart reports `compact`, and nothing continues the prefix the summary replaced.
    fn compacted(&self, chat: &Object, _: &ContextLifecycleAudience) {
        if let Some(chat_id) = text(chat, "id") {
            aiden_hooks::mark_workspace_chat_compacted(chat_id);
            aiden_chat_orchestration::turn_prompt_cache::chat_prompt_prefix_compacted(chat_id);
        }
    }
    async fn cached_prefix(&self, chat_id: &str) -> Option<SideCallPrefix> {
        chat_side_call_prefixes().latest(chat_id).await
    }
    fn listener(&self, chat_id: &str) -> Option<CompactionListener> {
        lock(&self.listeners).get(chat_id).cloned()
    }
    fn local_compiler(&self) -> LocalCompiler {
        local_compiler(aiden_design_core::credential_redaction::sanitize_credential_text)
    }
    fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.deps.clock)
    }
    fn ids(&self) -> Arc<dyn IdSource> {
        Arc::clone(&self.deps.ids)
    }
}

/// `contextLifecycleService`.
pub struct DesktopContextLifecycle {
    ports: Arc<Ports>,
    service: ContextLifecycleService,
}

impl DesktopContextLifecycle {
    /// The lifecycle over `deps`.
    pub fn new(deps: DesktopLifecycleDeps) -> Self {
        let ports = Arc::new(Ports { deps, listeners: Mutex::default() });
        let service = ContextLifecycleService::new(Arc::clone(&ports) as Arc<dyn ContextLifecyclePorts>);
        Self { ports, service }
    }

    /// Compacts `chat_id` because `audience` asked, telling `listener` how it goes.
    pub async fn compact(
        &self,
        chat_id: &str,
        audience: &ContextLifecycleAudience,
        engine: Option<CompactionEngine>,
        listener: Option<CompactionListener>,
    ) -> CompactChatResult {
        let shown = listener.is_some();
        if let Some(listener) = listener {
            lock(&self.ports.listeners).insert(chat_id.to_owned(), listener);
        }
        let result = self.service.compact_chat(chat_id, audience, ContextLifecycleSource::Operator, engine).await;
        if shown {
            lock(&self.ports.listeners).remove(chat_id);
        }
        result
    }

    /// Stops `chat_id`'s compaction if `owner_id` started it.
    pub fn cancel(&self, chat_id: &str, owner_id: &str) -> bool {
        self.service.cancel_chat(chat_id, Some(owner_id))
    }
}

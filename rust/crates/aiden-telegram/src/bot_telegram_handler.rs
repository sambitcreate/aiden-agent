//! Bot <-> Telegram binding IPC handlers (`bots:getTelegramBinding`, `bots:listTelegramTargets`,
//! `bots:bindTelegram`, `bots:unbindTelegram`).
//! Port of `main/handlers/bot-telegram.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_skills::workspace_gate::WorkspaceMutationGate;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use crate::binding_authority::TelegramBotBindingAuthorityNarrower;
use crate::binding_store::{TelegramBotBinding, TelegramBotBindingInput};
use crate::profile_config::{normalize_telegram_profile_name, telegram_bot_notice_audience_id};
use crate::profile_mutation_fence::TelegramProfileMutationFence;

/// Telegram profile summary exposed to Bot binding handlers.
#[derive(Debug, Clone)]
pub struct BotTelegramProfile {
    pub name: String,
    pub has_token: bool,
    pub enabled: Option<bool>,
    pub allowed_user_id: Option<i64>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub workspace_id: Option<String>,
}

/// Telegram thread target exposed to Bot binding handlers.
#[derive(Debug, Clone)]
pub struct BotTelegramTarget {
    pub thread_id: i64,
    pub chat_id: i64,
    pub name: String,
    pub workspace_id: Option<String>,
}

/// One selectable target returned by `bots:listTelegramTargets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotTelegramTargetOption {
    pub profile: String,
    pub label: String,
    pub paired: bool,
    pub has_token: bool,
    pub enabled: bool,
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
}

/// Existing chat metadata inspected during `bots:bindTelegram`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingBotChatInfo {
    pub bot_id: Option<String>,
    pub workspace_id: Option<String>,
}

/// Input passed to `BotTelegramMutationOps::create_chat`.
#[derive(Clone)]
pub struct BotTelegramCreateChatInput {
    pub audience_id: String,
    pub chat_id: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// Operations exposed inside a Bot mutation gate during `bots:bindTelegram`.
#[async_trait]
pub trait BotTelegramMutationOps: Send + Sync {
    fn managed_workspace_id(&self) -> &str;
    async fn create_chat(&self, input: BotTelegramCreateChatInput) -> Result<(), String>;
}

/// `BotMutationGate` for operations that await: the lane is held until the operation settles.
///
/// The host must hand out the same gate its [`BotTelegramHandlerDeps::with_bot_mutation`] takes,
/// or an unbind could overlap a running Bot mutation.
#[derive(Default)]
pub struct AsyncBotMutationGate {
    lanes: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl AsyncBotMutationGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn run<T, F, Fut>(&self, bot_id: &str, operation: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _guard = self.enter(bot_id).await;
        operation().await
    }

    /// Waits for every earlier change of `bot_id`; the next one waits until the guard is dropped.
    pub async fn enter(&self, bot_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lane = {
            let mut map = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
        };
        lane.lock_owned().await
    }
}

/// Dependencies for [`BotTelegramHandlers`].
#[async_trait]
pub trait BotTelegramHandlerDeps: Send + Sync {
    /// Admit a Bot mutation; the Bot's lane stays held until the returned operations are dropped.
    async fn with_bot_mutation(&self, bot_id: &str) -> Result<Box<dyn BotTelegramMutationOps>, String>;
    async fn get_chat_access_bot_id(&self, chat_id: &str) -> Result<String, String>;
    async fn list_profiles(&self) -> Result<Vec<BotTelegramProfile>, String>;
    async fn list_targets(&self, profile: &str) -> Result<Vec<BotTelegramTarget>, String>;
    async fn get_binding(&self, bot_id: &str) -> Result<Option<TelegramBotBinding>, String>;
    async fn bind(&self, input: TelegramBotBindingInput) -> Result<TelegramBotBinding, String>;
    fn binding_authority(&self) -> &TelegramBotBindingAuthorityNarrower;
    fn profile_fence(&self) -> &TelegramProfileMutationFence;
    fn bot_mutation_gate(&self) -> &AsyncBotMutationGate;
    /// The gate every workspace mutation of this app goes through.
    fn workspace_gate(&self) -> &Arc<WorkspaceMutationGate>;
    async fn list_workspaces(&self) -> Result<Vec<(String, String)>, String>;
    async fn workspace_exists(&self, workspace_id: &str) -> Result<bool, String>;
    async fn get_chat(&self, chat_id: &str) -> Result<Option<ExistingBotChatInfo>, String>;
}

/// Strict Bot ID parser matching `main/handlers/bot-params.ts::parseBotId`.
pub fn parse_bot_id(value: &Value) -> Result<String, String> {
    value
        .as_str()
        .filter(|id| {
            (1..=160).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        })
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot id.".to_owned())
}

/// Main-owned Bot <-> Telegram binding handler service.
pub struct BotTelegramHandlers {
    deps: Arc<dyn BotTelegramHandlerDeps>,
}

impl BotTelegramHandlers {
    pub fn new(deps: Arc<dyn BotTelegramHandlerDeps>) -> Self {
        Self { deps }
    }

    /// `bots:getTelegramBinding`
    pub async fn get_telegram_binding(&self, id: &Value) -> Result<Option<TelegramBotBinding>, String> {
        let bot_id = parse_bot_id(id)?;
        self.deps.get_binding(&bot_id).await
    }

    /// `bots:listTelegramTargets`
    pub async fn list_telegram_targets(&self) -> Result<Vec<BotTelegramTargetOption>, String> {
        let (profiles_res, workspaces_res) = tokio::join!(self.deps.list_profiles(), self.deps.list_workspaces());
        let profiles = profiles_res?;
        let workspaces = workspaces_res?;
        let workspace_names: HashMap<String, String> = workspaces.into_iter().collect();

        let mut options = Vec::new();
        for profile in profiles {
            let paired = profile.allowed_user_id.is_some();
            let enabled = profile.enabled == Some(true);
            if let Some(chat_id) = profile.allowed_user_id {
                let workspace_name = profile.workspace_id.as_ref().and_then(|id| workspace_names.get(id).cloned());
                options.push(BotTelegramTargetOption {
                    profile: profile.name.clone(),
                    label: format!("{} · Direct message", profile.name),
                    paired,
                    has_token: profile.has_token,
                    enabled,
                    chat_id,
                    thread_id: None,
                    workspace_id: profile.workspace_id.clone(),
                    workspace_name,
                });
            }
            for target in self.deps.list_targets(&profile.name).await? {
                let workspace_name = target.workspace_id.as_ref().and_then(|id| workspace_names.get(id).cloned());
                options.push(BotTelegramTargetOption {
                    profile: profile.name.clone(),
                    label: format!("{} · {}", profile.name, target.name),
                    paired,
                    has_token: profile.has_token,
                    enabled,
                    chat_id: target.chat_id,
                    thread_id: Some(target.thread_id),
                    workspace_id: target.workspace_id,
                    workspace_name,
                });
            }
        }
        Ok(options)
    }

    /// `bots:bindTelegram`
    pub async fn bind_telegram(&self, input: &Value) -> Result<TelegramBotBinding, String> {
        let Some(raw) = input.as_object() else {
            return Err("Invalid Telegram bot binding fields.".to_owned());
        };
        if !raw.keys().all(|k| matches!(k.as_str(), "botId" | "profile" | "threadId")) {
            return Err("Invalid Telegram bot binding fields.".to_owned());
        }
        let bot_id = parse_bot_id(raw.get("botId").unwrap_or(&Value::Null))?;
        let profile_str = raw.get("profile").and_then(Value::as_str).unwrap_or("");
        let profile_name = normalize_telegram_profile_name(profile_str)?;
        let thread_id = match raw.get("threadId") {
            None => None,
            Some(v) => {
                let Some(tid) = v.as_i64().filter(|&n| n > 0 && n <= 9_007_199_254_740_991) else {
                    return Err("Invalid Telegram thread id.".to_owned());
                };
                Some(tid)
            }
        };

        let operations = self.deps.with_bot_mutation(&bot_id).await?;
        let managed_workspace_id = operations.managed_workspace_id().to_owned();
        let deps = Arc::clone(&self.deps);
        let profile_name_clone = profile_name.clone();

        self.deps
            .profile_fence()
            .run_binding(&profile_name, move |profile_admission| async move {
                let profiles = deps.list_profiles().await?;
                let Some(profile) = profiles.into_iter().find(|p| p.name == profile_name_clone) else {
                    return Err("Choose a Telegram profile that has a token and paired owner.".to_owned());
                };
                let Some(owner_user_id) = profile.allowed_user_id else {
                    return Err("Choose a Telegram profile that has a token and paired owner.".to_owned());
                };
                if !profile.has_token {
                    return Err("Choose a Telegram profile that has a token and paired owner.".to_owned());
                }

                let (target_chat_id, target_workspace_id) = match thread_id {
                    None => (owner_user_id, profile.workspace_id.clone()),
                    Some(tid) => {
                        let targets = deps.list_targets(&profile_name_clone).await?;
                        let Some(found) =
                            targets.into_iter().find(|c| c.thread_id == tid && c.chat_id == owner_user_id)
                        else {
                            return Err("That Telegram thread is no longer available.".to_owned());
                        };
                        (found.chat_id, found.workspace_id)
                    }
                };

                let Some(target_workspace_id) = target_workspace_id.filter(|w| !w.is_empty()) else {
                    return Err("Choose a live folder workspace for this Telegram target before binding it.".to_owned());
                };

                let workspace = deps.workspace_gate().admit(&target_workspace_id).map_err(|e| e.to_string())?;
                let workspace = Arc::new(workspace);
                if workspace.aborted() || !deps.workspace_exists(&target_workspace_id).await? {
                    return Err("The Telegram target workspace is no longer available.".to_owned());
                }
                profile_admission.assert_current()?;

                let binding = deps
                    .bind(TelegramBotBindingInput {
                        bot_id: bot_id.clone(),
                        profile: profile_name_clone.clone(),
                        chat_id: target_chat_id,
                        thread_id,
                        owner_user_id,
                        workspace_id: target_workspace_id,
                        backing_workspace_id: managed_workspace_id.clone(),
                    })
                    .await?;

                let setup_res: Result<(), String> = async {
                    if let Some(existing) = deps.get_chat(&binding.backing_chat_id).await? {
                        if existing.bot_id.as_deref() != Some(bot_id.as_str())
                            || existing.workspace_id.as_deref() != Some(binding.backing_workspace_id.as_str())
                        {
                            return Err("This bot’s Telegram conversation has a different backing home.".to_owned());
                        }
                        let policy_bot_id = deps.get_chat_access_bot_id(&binding.backing_chat_id).await?;
                        if policy_bot_id != bot_id {
                            return Err("This bot’s Telegram conversation has invalid access state.".to_owned());
                        }
                    } else {
                        let audience_id = telegram_bot_notice_audience_id(&profile_name_clone, owner_user_id)?;
                        let pa = profile_admission.clone();
                        let workspace = Arc::clone(&workspace);
                        operations
                            .create_chat(BotTelegramCreateChatInput {
                                audience_id,
                                chat_id: binding.backing_chat_id.clone(),
                                provider_id: profile.provider_id.clone(),
                                model: profile.model.clone(),
                                assert_current: Arc::new(move || {
                                    pa.assert_current()?;
                                    if workspace.aborted() {
                                        return Err("The Telegram target workspace changed before binding completed."
                                            .to_owned());
                                    }
                                    Ok(())
                                }),
                            })
                            .await?;
                    }
                    Ok(())
                }
                .await;

                if setup_res.is_err() {
                    let _ignored = deps.binding_authority().disable_bot(&bot_id).await;
                }
                // `assert_current` may outlive this call; the admission must not.
                workspace.release();
                setup_res.map(|()| binding)
            })
            .await
    }

    /// `bots:unbindTelegram`
    pub async fn unbind_telegram(&self, id: &Value) -> Result<TelegramBotBinding, String> {
        let bot_id = parse_bot_id(id)?;
        let deps = Arc::clone(&self.deps);
        let id_clone = bot_id.clone();
        self.deps
            .bot_mutation_gate()
            .run(&bot_id, move || async move { deps.binding_authority().disable_bot(&id_clone).await })
            .await
    }
}

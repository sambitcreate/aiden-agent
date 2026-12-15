//! Exact managed-home and persisted provider/model preparation for Bot turns
//! (`main/services/bot-generation-preparation.ts`).

use std::path::{Component, Path};

use crate::capability::abort::BotAbortSignal;
use crate::managed_workspace::BotManagedWorkspaceResolution;
use crate::types::BotDefinition;

/// Minimal chat fields needed to prepare a Bot generation turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotGenerationChat {
    /// Chat id.
    pub id: String,
    /// Bound Bot id.
    pub bot_id: Option<String>,
    /// Persisted workspace id.
    pub workspace_id: Option<String>,
    /// Persisted provider id.
    pub provider_id: Option<String>,
    /// Persisted model id.
    pub model: Option<String>,
}

/// Requested target from renderer/caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedBotGenerationTarget {
    /// Optional workspace id requested by caller.
    pub workspace_id: Option<String>,
    /// Requested provider id.
    pub provider_id: String,
    /// Requested model id.
    pub model: String,
}

/// Exact resolved provider/model identity returned by runtime resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactBotRuntimeIdentity {
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model_id: String,
}

/// Trait implemented by runtime objects returned by `resolve_runtime`.
pub trait ExactBotRuntime {
    /// Resolved provider id.
    fn provider_id(&self) -> &str;
    /// Resolved model id.
    fn model_id(&self) -> &str;
}

impl ExactBotRuntime for ExactBotRuntimeIdentity {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
}

/// Main-only workspace adapter passed to the generation runtime (never persisted to config).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRuntimeWorkspace {
    /// Managed workspace id.
    pub id: String,
    /// Bot display name.
    pub name: String,
    /// Managed home absolute path.
    pub folder_path: String,
    /// Runtime baseline permission (`"full"`).
    pub permission: String,
    /// Creation timestamp.
    pub created_at: i64,
    /// Update timestamp (matches `created_at`).
    pub updated_at: i64,
}

/// Output of [`prepare_bot_generation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedBotGeneration<R: ExactBotRuntime> {
    /// Bot definition.
    pub bot: BotDefinition,
    /// Verified managed workspace resolution.
    pub managed_workspace: BotManagedWorkspaceResolution,
    /// Main-only workspace adapter.
    pub workspace: BotRuntimeWorkspace,
    /// Persisted provider id.
    pub provider_id: String,
    /// Persisted model id.
    pub model: String,
    /// Exact resolved runtime.
    pub runtime: R,
}

/// Assert that provider dispatch matches the exact admitted `(provider, model)` pair.
pub fn assert_exact_bot_provider_dispatch(
    expected_provider: &str,
    expected_model: &str,
    requested_provider: &str,
    requested_model: &str,
) -> Result<(), String> {
    if requested_provider != expected_provider || requested_model != expected_model {
        return Err("This Bot chat's AI connection or model changed before provider dispatch.".to_owned());
    }
    Ok(())
}

fn is_safe_managed_home_path(value: &str) -> bool {
    let path = Path::new(value);
    if !path.is_absolute() || value == "/" {
        return false;
    }
    let mut normalized = String::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => normalized.push('/'),
            Component::Normal(part) => {
                if !normalized.ends_with('/') {
                    normalized.push('/');
                }
                normalized.push_str(&part.to_string_lossy());
            }
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => return false,
        }
    }
    normalized == value
}

/// Resolve the exact main-owned cwd and persisted provider/model for a Bot turn.
pub fn prepare_bot_generation<R, FWorkspace, FRuntime>(
    chat: &BotGenerationChat,
    bot: &BotDefinition,
    requested: &RequestedBotGenerationTarget,
    signal: Option<&BotAbortSignal>,
    resolve_managed_workspace: FWorkspace,
    resolve_runtime: FRuntime,
) -> Result<PreparedBotGeneration<R>, String>
where
    R: ExactBotRuntime,
    FWorkspace: FnOnce(&str) -> Result<BotManagedWorkspaceResolution, String>,
    FRuntime: FnOnce(&str, &str, Option<&BotAbortSignal>, &str) -> Result<R, String>,
{
    if let Some(sig) = signal
        && sig.aborted()
    {
        return Err(sig.reason());
    }
    let (Some(provider_id), Some(model)) =
        (chat.provider_id.as_deref().filter(|s| !s.is_empty()), chat.model.as_deref().filter(|s| !s.is_empty()))
    else {
        return Err("This Bot chat needs an exact AI connection and model before it can reply.".to_owned());
    };
    if requested.provider_id != provider_id || requested.model != model {
        return Err("This Bot chat's saved AI connection changed. Reload it before sending.".to_owned());
    }

    let managed_workspace = resolve_managed_workspace(&bot.id)?;
    if chat.bot_id.as_deref() != Some(bot.id.as_str())
        || managed_workspace.bot_id != bot.id
        || chat.workspace_id.as_deref().is_none_or(str::is_empty)
        || (requested.workspace_id.is_some() && requested.workspace_id != chat.workspace_id)
    {
        return Err("This Bot chat is not bound to its persisted workspace identity.".to_owned());
    }
    if !is_safe_managed_home_path(&managed_workspace.home_path) {
        return Err("This Bot's managed home workspace is unavailable.".to_owned());
    }
    if let Some(sig) = signal
        && sig.aborted()
    {
        return Err(sig.reason());
    }

    let runtime = resolve_runtime(provider_id, model, signal, &chat.id)?;
    if runtime.provider_id() != provider_id || runtime.model_id() != model {
        return Err("This Bot chat's saved AI connection no longer resolves exactly. Choose it again.".to_owned());
    }

    let workspace = BotRuntimeWorkspace {
        id: managed_workspace.workspace_id.clone(),
        name: bot.name.clone(),
        folder_path: managed_workspace.home_path.clone(),
        permission: "full".to_owned(),
        created_at: managed_workspace.created_at,
        updated_at: managed_workspace.created_at,
    };

    Ok(PreparedBotGeneration {
        bot: bot.clone(),
        managed_workspace,
        workspace,
        provider_id: provider_id.to_owned(),
        model: model.to_owned(),
        runtime,
    })
}

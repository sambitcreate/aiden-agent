//! Runtime inventory publication fences:
//! `main/services/bot-runtime-inventory-publication.ts` and
//! `main/services/bot-provider-auth-admission-core.ts`.

use serde_json::Value;

use crate::capability::abort::BotAbortSignal;
use crate::runtime_inventory_lease::BotRuntimeInventoryMutation;

/// Portable config authority snapshot (`PortableConfigShape`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotPortableConfigShape {
    /// Configured providers.
    pub providers: Value,
    /// Configured MCP servers.
    pub mcp_servers: Value,
    /// Configured skills.
    pub skills: Value,
}

/// Provider model cache snapshot (`ProviderModelCacheShape`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotProviderModelCacheShape {
    /// Models keyed by provider id.
    pub by_provider: Value,
}

/// Settings authority snapshot (`SettingsShape`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotSettingsAuthorityShape {
    /// Legacy Exa enabled flag.
    pub exa_enabled: Option<bool>,
    /// Web search settings JSON.
    pub web_search: Option<Value>,
    /// Computer use enabled flag.
    pub computer_use_enabled: Option<bool>,
    /// Computer use always allow flag.
    pub computer_use_always_allow: Option<bool>,
    /// Scheduled tasks enabled flag.
    pub scheduled_tasks_enabled: Option<bool>,
}

/// Fence both sides of a provider inventory refresh (`withBotProviderInventoryMutation`).
pub fn with_bot_provider_inventory_mutation<T, F, I>(action: F, mut invalidate: I) -> T
where
    F: FnOnce(&mut I) -> T,
    I: FnMut(BotRuntimeInventoryMutation),
{
    invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    let result = action(&mut invalidate);
    invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    result
}

/// Invalidate changed portable config authority (`invalidateChangedBotPortableAuthority`).
pub fn invalidate_changed_bot_portable_authority<I>(
    previous: Option<&BotPortableConfigShape>,
    next: &BotPortableConfigShape,
    mut invalidate: I,
) where
    I: FnMut(BotRuntimeInventoryMutation),
{
    let Some(prev) = previous else { return };
    if prev.providers != next.providers {
        invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    }
    if prev.mcp_servers != next.mcp_servers {
        invalidate(BotRuntimeInventoryMutation::McpConfiguration);
    }
    if prev.skills != next.skills {
        invalidate(BotRuntimeInventoryMutation::SkillConfiguration);
    }
}

/// Invalidate changed provider model cache authority (`invalidateChangedBotProviderModelAuthority`).
pub fn invalidate_changed_bot_provider_model_authority<I>(
    previous: Option<&BotProviderModelCacheShape>,
    next: &BotProviderModelCacheShape,
    mut invalidate: I,
) where
    I: FnMut(BotRuntimeInventoryMutation),
{
    if let Some(prev) = previous
        && prev.by_provider != next.by_provider
    {
        invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    }
}

/// Invalidate changed settings authority (`invalidateChangedBotSettingsAuthority`).
pub fn invalidate_changed_bot_settings_authority<I>(
    previous: Option<&BotSettingsAuthorityShape>,
    next: &BotSettingsAuthorityShape,
    mut invalidate: I,
) where
    I: FnMut(BotRuntimeInventoryMutation),
{
    let Some(prev) = previous else { return };
    if prev.exa_enabled != next.exa_enabled
        || prev.web_search != next.web_search
        || prev.computer_use_enabled != next.computer_use_enabled
        || prev.computer_use_always_allow != next.computer_use_always_allow
        || prev.scheduled_tasks_enabled != next.scheduled_tasks_enabled
    {
        invalidate(BotRuntimeInventoryMutation::Settings);
    }
}

/// Admit Bot work only after provider auth preflight finishes and while `signal` is not aborted
/// (`admitBotAfterProviderAuthPreflight`).
pub fn admit_bot_after_provider_auth_preflight<T, P, A>(
    signal: Option<&BotAbortSignal>,
    preflight_auth: P,
    admit: A,
) -> Result<T, String>
where
    P: FnOnce() -> Result<(), String>,
    A: FnOnce() -> Result<T, String>,
{
    if let Some(sig) = signal
        && sig.aborted()
    {
        return Err(sig.reason());
    }
    preflight_auth()?;
    if let Some(sig) = signal
        && sig.aborted()
    {
        return Err(sig.reason());
    }
    admit()
}

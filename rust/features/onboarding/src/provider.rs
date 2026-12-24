//! `renderer/lib/onboarding-provider.ts`: the local connection onboarding tests and saves, the
//! default model a discovery keeps, and the platform filtering of the feature tour.

use aiden_core::Platform;
use aiden_provider_prefs::types::Provider;

/// `LocalRuntime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRuntime {
    LmStudio,
    Ollama,
}

impl LocalRuntime {
    /// The wire id (`lmstudio`, `ollama`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LmStudio => "lmstudio",
            Self::Ollama => "ollama",
        }
    }
}

/// Top-level Step 2 provider card selection (`OnboardingProviderChoice` in `#1047`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingProviderChoice {
    OpenAiSignIn,
    Anthropic,
    OpenAiKey,
    LmStudio,
    Ollama,
    Tailscale,
    Custom,
}

impl OnboardingProviderChoice {
    /// Built-in provider id for hosted API-key choices.
    pub const fn hosted_provider_id(self) -> Option<&'static str> {
        match self {
            Self::Anthropic => Some("anthropic"),
            Self::OpenAiKey => Some("openai"),
            _ => None,
        }
    }

    /// Whether this choice is a local/tailnet endpoint with an inline URL input.
    pub const fn is_endpoint(self) -> bool {
        matches!(self, Self::LmStudio | Self::Ollama | Self::Tailscale)
    }
}

/// Tailscale custom model provider id (`TAILSCALE_ONBOARDING_PROVIDER_ID`).
pub const TAILSCALE_PROVIDER_ID: &str = "custom:onboarding-tailscale";
/// Default Tailscale placeholder URL.
pub const TAILSCALE_PLACEHOLDER_URL: &str = "http://model.example.ts.net:11434/v1";

/// `makeOnboardingProvider` (`renderer/lib/onboarding-provider.ts`): builds the draft provider
/// that onboarding tests and saves for LM Studio, Ollama, or Tailscale.
pub fn make_onboarding_provider(
    choice: OnboardingProviderChoice,
    base_url: &str,
    providers: &[Provider],
) -> Option<Provider> {
    let trimmed = base_url.trim();
    match choice {
        OnboardingProviderChoice::LmStudio => {
            let mut draft = local_provider_draft(LocalRuntime::LmStudio, providers);
            if !trimmed.is_empty() {
                draft.base_url = trimmed.to_owned();
            }
            Some(draft)
        }
        OnboardingProviderChoice::Ollama => {
            let mut draft = local_provider_draft(LocalRuntime::Ollama, providers);
            if !trimmed.is_empty() {
                draft.base_url = trimmed.to_owned();
            }
            Some(draft)
        }
        OnboardingProviderChoice::Tailscale => {
            if let Some(existing) =
                providers.iter().find(|p| p.id == TAILSCALE_PROVIDER_ID && p.is_builtin != Some(true))
            {
                let mut draft = provider_intent(existing);
                if !trimmed.is_empty() {
                    draft.base_url = trimmed.to_owned();
                }
                return Some(draft);
            }
            Some(Provider {
                id: TAILSCALE_PROVIDER_ID.to_owned(),
                kind: "openai".to_owned(),
                label: "Tailscale model".to_owned(),
                base_url: trimmed.to_owned(),
                models: Vec::new(),
                needs_key: false,
                deployment: Some("local".to_owned()),
                ..Provider::default()
            })
        }
        _ => None,
    }
}

/// `fieldsAfterProviderChoiceChange` (`renderer/lib/onboarding-provider.ts`): clears typed API
/// keys and server URLs whenever the user switches to a different provider choice so credentials
/// or URLs never carry across providers.
pub fn fields_after_provider_choice_change(
    previous: Option<OnboardingProviderChoice>,
    next: Option<OnboardingProviderChoice>,
    api_key: &str,
    base_url: &str,
) -> (String, String) {
    if previous == next {
        return (api_key.to_owned(), base_url.to_owned());
    }
    (String::new(), String::new())
}

/// An interactive authentication method advertised by a built-in provider (`provider.authMethods`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinAuthMethod {
    pub method_type: String,
    pub label: String,
    pub can_login: bool,
}

/// Extracts every interactive (`canLogin: true`) auth method from `provider.auth_methods`.
pub fn interactive_auth_methods(provider: &Provider) -> Vec<BuiltinAuthMethod> {
    let Some(arr) = provider.auth_methods.as_ref().and_then(aiden_json::Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let can_login = obj.get("canLogin").and_then(aiden_json::Value::as_bool).unwrap_or(false);
            if !can_login {
                return None;
            }
            let method_type = obj.get("type").and_then(aiden_json::Value::as_str)?.to_owned();
            let label = obj
                .get("label")
                .and_then(aiden_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| if method_type == "oauth" { "Sign in".to_owned() } else { "API key".to_owned() });
            Some(BuiltinAuthMethod { method_type, label, can_login })
        })
        .collect()
}

/// Whether `provider` is an ACP harness provider shown in the Sign in group (`Google Antigravity`).
pub fn is_antigravity_provider(provider: &Provider) -> bool {
    provider.is_builtin == Some(true) && matches!(provider.id.as_str(), "antigravity" | "google-antigravity")
}

/// `isOnboardingBuiltinProviderReady` (`renderer/lib/pi-provider-display.ts`).
pub fn is_onboarding_builtin_provider_ready(
    provider: &Provider,
    available_chat_model: Option<&str>,
    gemini_usage_scope: Option<&str>,
) -> bool {
    if provider.id == "google" && provider.has_key && gemini_usage_scope == Some("transcription_only") {
        return false;
    }
    (provider.has_key || provider.can_logout == Some(true)) && available_chat_model.is_some()
}

/// `canConfigureOnboardingBuiltinProvider` (`renderer/lib/pi-provider-display.ts`).
pub fn can_configure_onboarding_builtin_provider(
    provider: &Provider,
    available_chat_model: Option<&str>,
    gemini_usage_scope: Option<&str>,
) -> bool {
    is_onboarding_builtin_provider_ready(provider, available_chat_model, gemini_usage_scope)
        || !interactive_auth_methods(provider).is_empty()
}

/// `onboardingBuiltinProviderSetupLabel` (`renderer/lib/pi-provider-display.ts`).
pub fn onboarding_builtin_provider_setup_label(
    provider: &Provider,
    available_chat_model: Option<&str>,
    gemini_usage_scope: Option<&str>,
) -> &'static str {
    if is_onboarding_builtin_provider_ready(provider, available_chat_model, gemini_usage_scope) {
        return "Ready to use";
    }
    if provider.id == "google" && provider.has_key && gemini_usage_scope == Some("transcription_only") {
        return "Voice transcription only — review chat access";
    }
    let methods = interactive_auth_methods(provider);
    let supports_api_key = methods.iter().any(|m| m.method_type == "api_key");
    let supports_oauth = methods.iter().any(|m| m.method_type == "oauth");
    if supports_api_key && supports_oauth {
        "Add an API key or sign in"
    } else if supports_api_key {
        "Add your API key"
    } else if supports_oauth {
        "Sign in to connect"
    } else if provider.has_key {
        "Configured; refresh in Settings"
    } else {
        "Available in Settings after onboarding"
    }
}

/// `providerIntent`: a provider without its derived `hasKey`, `legacyIds` and `authMethods`.
pub fn provider_intent(provider: &Provider) -> Provider {
    Provider { has_key: false, legacy_ids: None, auth_methods: None, ..provider.clone() }
}

/// `localProviderDraft`: the reserved local identity reuses the live provider's intent
/// exactly (an edited endpoint, protocol, auth or label is never reset); otherwise a fresh
/// loopback draft.
pub fn local_provider_draft(runtime: LocalRuntime, providers: &[Provider]) -> Provider {
    let id = format!("custom:{}", runtime.as_str());
    if let Some(existing) = providers.iter().find(|p| p.id == id && p.is_builtin != Some(true)) {
        return provider_intent(existing);
    }
    let (label, base_url) = match runtime {
        LocalRuntime::LmStudio => ("LM Studio (local)", "http://127.0.0.1:1234/v1"),
        LocalRuntime::Ollama => ("Ollama (local)", "http://127.0.0.1:11434/v1"),
    };
    Provider {
        id,
        kind: "openai".to_owned(),
        label: label.to_owned(),
        base_url: base_url.to_owned(),
        models: Vec::new(),
        needs_key: false,
        deployment: Some("local".to_owned()),
        ..Provider::default()
    }
}

/// `OnboardingDiscoveryResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryResult {
    pub models: Vec<String>,
    pub recommended_model: Option<String>,
}

/// `discoveredDefaultModel`: keep a still-listed default, else the runtime's recommendation,
/// else the first model.
pub fn discovered_default_model(provider: &Provider, discovery: &DiscoveryResult) -> Option<String> {
    let listed = |m: &String| discovery.models.contains(m);
    provider
        .default_model
        .clone()
        .filter(listed)
        .or_else(|| discovery.recommended_model.clone().filter(listed))
        .or_else(|| discovery.models.first().cloned())
}

/// `onboardingModelDescription`.
pub fn onboarding_model_description(platform: Platform) -> String {
    let providers = if platform == Platform::MacOs {
        "30+ Pi providers, ChatGPT sign-in, Apple models, or custom endpoints"
    } else {
        "30+ Pi providers, ChatGPT sign-in, or custom endpoints"
    };
    format!(
        "Choose from {providers}. Enable local llama.cpp classification in a custom provider’s Advanced panel under Model options. Configured classifiers evaluate structured data after you approve sending it; provider charges may apply."
    )
}

/// A tour feature's description: fixed, or naming the local computer.
#[derive(Debug, Clone)]
pub enum FeatureDescription {
    Text(String),
    ForComputer(fn(&str) -> String),
}

/// A tour feature (`{ id, description }`).
#[derive(Debug, Clone)]
pub struct OnboardingFeature {
    pub id: String,
    pub description: FeatureDescription,
}

/// A feature as the tour shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleFeature {
    pub id: String,
    pub description: String,
}

/// What the tour filters on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureCapabilities {
    pub computer_use: bool,
    pub bots: bool,
    pub bot_computers: bool,
    pub platform: Platform,
    pub design_mode: Option<bool>,
    pub design_live: Option<bool>,
    pub mcp_server: Option<bool>,
    pub child_chats: Option<bool>,
}

impl FeatureCapabilities {
    /// The tour's view of [`aiden_core::HostCapabilities`] (`hostPlatformCapabilities`). Design mode
    /// is not a platform capability: a host that does not ship it sets `design_mode: Some(false)`.
    pub fn from_host_capabilities(host: &aiden_core::HostCapabilities) -> Self {
        Self {
            computer_use: host.computer_use,
            bots: host.bots,
            bot_computers: host.bot_computers,
            platform: host.platform,
            design_mode: None,
            design_live: None,
            mcp_server: Some(host.mcp_server),
            child_chats: Some(host.child_chats),
        }
    }
}

const BOT_ONLY: [&str; 5] = ["bots", "botOpenWork", "botRoutineModels", "botPeers", "botWatches"];
const LINUX_COMMANDS: &str = "Use Ctrl-K or / for app commands, and $ to attach a reusable skill.";
const DESIGN_STATIC: &str = "Turn a chat into a design canvas with the Design button or /design. Arrange notes, shapes, flows, images, and static files beside your chat, and send comments back to Aiden.";

/// `visibleOnboardingFeatures`: drops features this host can't offer and keeps every setup and
/// privacy disclosure of the ones it can; never changes the input.
pub fn visible_onboarding_features(features: &[OnboardingFeature], caps: &FeatureCapabilities) -> Vec<VisibleFeature> {
    features
        .iter()
        .filter(|f| {
            let id = f.id.as_str();
            (caps.computer_use || id != "computerUse")
                // Only AIDEN_DESIGN_MODE=0 turns design mode off.
                && (caps.design_mode != Some(false) || id != "designMode")
                // Apps using Aiden exists only where the desktop can host the MCP server.
                && (caps.mcp_server == Some(true) || id != "otherApps")
                // Chats start other chats only where the desktop can run them (Mac and Linux).
                && (caps.child_chats == Some(true) || id != "chatsRunChats")
                && (caps.bots || !BOT_ONLY.contains(&id))
                // A Bot's own computer needs a Bot to give it to.
                && ((caps.bot_computers && caps.bots) || id != "botComputers")
        })
        .map(|f| {
            let description = match f.id.as_str() {
                "models" => onboarding_model_description(caps.platform),
                "commands" if caps.platform == Platform::Linux => LINUX_COMMANDS.to_owned(),
                "designMode" if caps.design_live == Some(false) || caps.platform == Platform::Other => {
                    DESIGN_STATIC.to_owned()
                }
                _ => match &f.description {
                    FeatureDescription::Text(text) => text.clone(),
                    FeatureDescription::ForComputer(describe) => {
                        describe(aiden_settings_core::copy::local_computer_noun(caps.platform))
                    }
                },
            };
            VisibleFeature { id: f.id.clone(), description }
        })
        .collect()
}

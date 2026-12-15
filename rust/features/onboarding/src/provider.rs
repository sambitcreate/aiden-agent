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

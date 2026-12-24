//! `aiden_manage_providers` (`provider-manage-tool.ts`): list model providers; propose changes.

use std::sync::Arc;

use aiden_app_proposals::{DetailRow, ProposalKind, SecretField, inspect_url_for_credentials, provider_edit_digest};
use aiden_config::provider_migration::custom_provider_id;
use aiden_json::{Value, json};
use aiden_providers::discovery::normalize_provider_base_url;
use aiden_tools::seam::ToolSpec;

use super::{Call, Declaration, Outcome, ProposalTurn, Record, answer, schema, strings, tool};

/// Its name.
pub const TOOL_NAME: &str = "aiden_manage_providers";
/// Its `load_tools` line.
pub const SUMMARY: &str =
    "List LLM providers or propose adding/editing custom providers and model preferences via 1-click cards.";

/// What the tool needs from the app.
pub trait ProviderManagePort: Send + Sync {
    /// Every provider: `id`, `label`, `kind`, `baseUrl`, `needsKey`, `hasKey`, `isBuiltin`, `models`.
    fn list_providers(&self) -> Result<Vec<Value>, String>;
    /// One stored custom provider.
    fn stored_provider(&self, id: &str) -> Result<Option<Value>, String>;
    /// `{ pinnedModels, hiddenModelsByProvider, chatTitleProviderId? }`.
    fn model_settings(&self) -> Result<Value, String>;
    /// Whether this computer can run Apple's on-device model.
    fn on_mac(&self) -> bool {
        cfg!(target_os = "macos")
    }
}

struct Tool {
    turn: Arc<ProposalTurn>,
    port: Arc<dyn ProviderManagePort>,
}

fn text<'a>(record: &'a Value, name: &str) -> Option<&'a str> {
    record.get(name).and_then(Value::as_str)
}

impl Tool {
    fn run(&self, call: &Call<'_>) -> Outcome {
        match call.text("action") {
            Some("list") => self.list(),
            Some("propose_remove_custom") => self.propose_remove(call),
            Some("propose_add_custom") => self.propose_save(call, false),
            Some("propose_edit_custom") => self.propose_save(call, true),
            Some("propose_settings") => self.propose_settings(call),
            _ => Err("Unsupported aiden_manage_providers action.".to_owned()),
        }
    }

    fn list(&self) -> Outcome {
        let mut providers = self.port.list_providers()?;
        for provider in &mut providers {
            let masked = inspect_url_for_credentials(text(provider, "baseUrl").unwrap_or_default()).masked_url;
            if let Some(object) = provider.as_object_mut() {
                object.insert("baseUrl", masked.into());
            }
        }
        Ok(answer(&json!({ "providers": providers, "modelSettings": self.port.model_settings()? })))
    }

    fn existing(&self, id: &str) -> Result<Value, String> {
        self.port.stored_provider(id)?.ok_or_else(|| format!("Custom provider \"{id}\" was not found."))
    }

    fn propose_remove(&self, call: &Call<'_>) -> Outcome {
        let id = call.need("providerId", "Provide providerId to remove a custom provider.")?;
        self.turn.can_present()?;
        let existing = self.existing(id)?;
        let label = text(&existing, "label").unwrap_or(id);
        let mut card = self.turn.draft(
            ProposalKind::ProviderRemove,
            format!("Remove provider: {label}"),
            format!("Remove custom provider \"{label}\" and its stored key."),
            json!({ "providerId": id }),
        );
        let endpoint = inspect_url_for_credentials(text(&existing, "baseUrl").unwrap_or_default()).masked_url;
        card.details = vec![DetailRow::mono("Provider ID", id), DetailRow::mono("Endpoint", endpoint)];
        card.approve_label = Some("Remove Provider".to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id, "providerId": id })))
    }

    fn propose_save(&self, call: &Call<'_>, edit: bool) -> Outcome {
        self.turn.can_present()?;
        let existing = if edit { Some(self.existing(call.text("providerId").unwrap_or_default())?) } else { None };
        let saved = |name: &str| existing.as_ref().and_then(|provider| text(provider, name));
        let asked = |name: &str| call.text(name).filter(|text| !text.is_empty());
        let (Some(label), Some(raw_url)) =
            (asked("label").or_else(|| saved("label")), asked("baseUrl").or_else(|| saved("baseUrl")))
        else {
            return Err("Custom providers require both label and baseUrl.".to_owned());
        };
        let kind = call.text("kind").or_else(|| saved("kind")).unwrap_or("openai");
        let saved_needs_key = existing.as_ref().and_then(|p| p.get("needsKey")).and_then(Value::as_bool);
        let needs_key = call.flag("needsKey").or(saved_needs_key).unwrap_or(true);
        let inspected = inspect_url_for_credentials(raw_url);
        if inspected.has_credentials() {
            return Err(format!(
                "Provider baseUrl must not contain embedded credentials or secret tokens ({}).",
                inspected.warnings.join(" ")
            ));
        }
        let base_url = normalize_provider_base_url(raw_url)?;
        let moved = edit && (saved("baseUrl") != Some(base_url.as_str()) || saved("kind") != Some(kind));

        let id = saved("id").map_or_else(
            || {
                let slug = super::slug(label, 32);
                let slug = if slug.is_empty() { "provider" } else { &slug };
                custom_provider_id(&format!("{slug}-{}", &self.turn.uuid()[..6]))
            },
            str::to_owned,
        );
        let default_model = call.text("defaultModel");
        let models = existing
            .as_ref()
            .and_then(|provider| provider.get("models").cloned())
            .unwrap_or_else(|| strings(default_model));
        let known = |model: &&str| models.as_array().is_some_and(|all| all.iter().any(|m| m.as_str() == Some(model)));
        let known_default = default_model.filter(known);
        let mut provider = existing.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
        provider.insert("id", id.as_str().into());
        provider.insert("label", label.into());
        provider.insert("kind", kind.into());
        provider.insert("baseUrl", base_url.as_str().into());
        provider.insert("needsKey", needs_key.into());
        if let Some(model) = known_default {
            provider.insert("defaultModel", model.into());
        }
        provider.insert("models", models);

        let payload = Record::default()
            .with("provider", Value::Object(provider))
            .maybe("editOfDigest", existing.as_ref().map(provider_edit_digest))
            .maybe("apiKeyField", needs_key.then_some("apiKey"))
            .with("discoverModels", true)
            .build();
        let title = if edit { format!("Update provider: {label}") } else { format!("Add provider: {label}") };
        let summary = format!("Save \"{label}\" and discover available models immediately.");
        let mut card = self.turn.draft(ProposalKind::ProviderSave, title, summary, payload);
        card.details = vec![
            DetailRow::new("Name", label),
            DetailRow::new("Protocol", kind),
            DetailRow::mono("Endpoint", base_url),
            DetailRow::new("Authentication", if needs_key { "API key (Keychain)" } else { "No key required" }),
        ];
        if moved {
            card.warnings = vec![
                "Endpoint or protocol changed: any previously stored API key will be cleared for security.".to_owned(),
            ];
        }
        if needs_key {
            let help = if moved {
                "Endpoint or protocol changed — enter an API key for the new destination."
            } else if edit {
                "Leave blank to keep existing key, or enter a new key."
            } else {
                "Stored encrypted in OS Keychain (never shown in chat)."
            };
            card.secret_fields = vec![SecretField {
                description: Some(help.to_owned()),
                required: Some(!edit || moved),
                ..SecretField::optional("apiKey", "API Key")
            }];
        }
        card.approve_label = Some(if edit { "Save Provider" } else { "Add & Discover Models" }.to_owned());
        let view = self.turn.present(card)?;
        Ok(answer(&json!({
            "status": "proposal_shown",
            "proposalId": view.id,
            "providerId": id,
            "requiresApiKey": needs_key,
        })))
    }

    fn propose_settings(&self, call: &Call<'_>) -> Outcome {
        self.turn.can_present()?;
        let mut details = Vec::new();
        let pinned = call.list("pinnedModels");
        if let Some(pinned) = &pinned {
            let list = if pinned.is_empty() { "(none)".to_owned() } else { pinned.join(", ") };
            details.push(DetailRow::mono("Pinned models", list));
        }
        let hidden = call.args.get("hiddenModelsByProvider").filter(|value| value.is_object());
        if let Some(by_provider) = hidden.and_then(Value::as_object) {
            let mut lines = Vec::new();
            for (id, models) in by_provider {
                let models: Vec<&str> = models.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                if models.contains(&"*") {
                    return Err("List the model IDs to hide; \"*\" is not supported.".to_owned());
                }
                lines
                    .push(format!("{id}: {}", if models.is_empty() { "(none)".to_owned() } else { models.join(", ") }));
            }
            let list = if lines.is_empty() { "(no change)".to_owned() } else { lines.join("\n") };
            details.push(DetailRow::block("Hidden models", list));
        }
        let title_provider = call.args.get("chatTitleProviderId");
        if let Some(value) = title_provider {
            if value.as_str() == Some("apple-foundation-models") && !self.port.on_mac() {
                return Err("Apple Foundation Models is only available on macOS.".to_owned());
            }
            details.push(DetailRow::new("Chat title provider", value.as_str().unwrap_or("Automatic")));
        }
        if details.is_empty() {
            return Err("Provide pinnedModels, hiddenModelsByProvider, or chatTitleProviderId.".to_owned());
        }
        let payload = Record::default()
            .maybe("pinnedModels", pinned.map(strings))
            .maybe("hiddenModelsByProvider", hidden.cloned())
            .maybe("chatTitleProviderId", title_provider.cloned())
            .build();
        let mut card = self.turn.draft(
            ProposalKind::ProviderSettings,
            "Update Model Preferences",
            "Apply model pinning, visibility, or title provider changes.",
            payload,
        );
        card.details = details;
        card.approve_label = Some("Apply Preferences".to_owned());
        card.remote_supported = true;
        let view = self.turn.present(card)?;
        Ok(answer(&json!({ "status": "proposal_shown", "proposalId": view.id })))
    }
}

/// `createAidenManageProvidersTool`.
pub fn aiden_manage_providers_tool(turn: Arc<ProposalTurn>, port: Arc<dyn ProviderManagePort>) -> ToolSpec {
    let state = Tool { turn, port };
    let mut title_providers = schema::one_of(&["automatic", "chat-model", "apple-foundation-models"]);
    if let Some(options) = title_providers.as_object_mut().and_then(|object| object.get_mut("anyOf")?.as_array_mut()) {
        options.push(json!({ "type": "null" }));
    }
    let parameters = schema::exact(
        &[(
            "action",
            schema::one_of(&[
                "list",
                "propose_add_custom",
                "propose_edit_custom",
                "propose_remove_custom",
                "propose_settings",
            ]),
        )],
        &[
            ("providerId", schema::text(1, 128)),
            ("label", schema::text(1, 120)),
            ("kind", schema::one_of(&["openai", "anthropic"])),
            ("baseUrl", schema::text(1, 2048)),
            ("needsKey", schema::flag()),
            ("defaultModel", schema::text(1, 200)),
            ("pinnedModels", schema::list(schema::short(300), 64)),
            ("hiddenModelsByProvider", schema::map_of(schema::list(schema::short(200), 200))),
            ("chatTitleProviderId", title_providers),
        ],
    );
    tool(
        Declaration {
            name: TOOL_NAME,
            label: "Manage LLM providers",
            description: "List configured LLM providers/models or propose adding/editing/removing a custom provider (Ollama, LM Studio, OpenRouter, custom OpenAI/Anthropic-compatible) or updating pinned/hidden models via a 1-click card with masked API key input. Never pass raw API keys in arguments.".to_owned(),
            parameters,
            cancelled: "Provider management request was cancelled.",
        },
        move |call| state.run(call),
    )
}

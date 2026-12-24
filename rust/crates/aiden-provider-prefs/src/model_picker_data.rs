//! Port of `renderer/lib/model-picker-data.ts`: the model picker's catalog (usable providers,
//! hosted before local, non-chat models out), pins, recents, visibility and sibling routes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;

use crate::helpers::{is_local_provider_deployment, is_non_chat_model, model_id_leaf};
use crate::model_display::resolve_model_display;
use crate::types::{ModelInfo, Provider};

#[allow(clippy::expect_used, reason = "constant pattern")]
static FORMAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\s._-](MLX|GGUF|GGML|FP16|BF16|F16|INT8|AWQ|GPTQ|Q[0-9](?:_[A-Z0-9]+)*)$").expect("valid")
});

/// `ModelEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelEntry {
    pub value: String,
    pub provider_id: String,
    pub model: String,
    pub label: String,
    pub format: Option<String>,
    pub provider_label: String,
    pub provider_artwork: Option<Value>,
    pub is_local: bool,
    pub info: Option<ModelInfo>,
}

/// `ChatModelProvider`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatModelProvider {
    pub provider: Provider,
    pub models: Vec<String>,
}

/// `ExplicitModelSelection`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplicitModelSelection {
    pub provider_id: String,
    pub model: String,
}

impl ExplicitModelSelection {
    pub fn new(provider_id: &str, model: &str) -> Self {
        Self { provider_id: provider_id.to_owned(), model: model.to_owned() }
    }
}

/// Catalog answers by provider id, then model id.
pub type InfoByProvider = HashMap<String, HashMap<String, ModelInfo>>;
/// Catalog answers by `provider::model`.
pub type InfoByValue = HashMap<String, ModelInfo>;

/// `encodeSelection`.
pub fn encode_selection(provider_id: &str, model: &str) -> String {
    format!("{provider_id}::{model}")
}

/// `decodeSelection`.
pub fn decode_selection(value: &str) -> ExplicitModelSelection {
    match value.split_once("::") {
        Some((provider_id, model)) => ExplicitModelSelection::new(provider_id, model),
        None => ExplicitModelSelection::new(value, ""),
    }
}

/// `isUsable`: models listed and (if required) a key.
pub fn is_usable(provider: &Provider) -> bool {
    !provider.models.is_empty() && (provider.has_key || !provider.needs_key)
}

/// `providerIsLocal`.
pub fn provider_is_local(provider: &Provider) -> bool {
    is_local_provider_deployment(provider.deployment.as_deref(), Some(&provider.base_url))
}

/// `parseModel`: a display label and an optional quant/format tag.
pub fn parse_model(name: &str) -> (String, Option<String>) {
    match FORMAT_RE.captures(name) {
        Some(c) => {
            let start = c.get(0).map_or(0, |m| m.start());
            let label = aiden_shared::js::trim(&name[..start]);
            (
                if label.is_empty() { name.to_owned() } else { label.to_owned() },
                c.get(1).map(|m| m.as_str().to_uppercase()),
            )
        }
        None => (name.to_owned(), None),
    }
}

/// `modelInfoByValue`: per-provider answers flattened to `provider::model`, only for listed
/// models.
pub fn model_info_by_value(providers: &[Provider], info_by_provider: &InfoByProvider) -> InfoByValue {
    let mut by_value = InfoByValue::new();
    for provider in providers {
        let data = info_by_provider.get(&provider.id);
        for model in &provider.models {
            if let Some(info) = data.and_then(|d| d.get(model)) {
                by_value.insert(encode_selection(&provider.id, model), info.clone());
            }
        }
    }
    by_value
}

/// `createModelEntries`.
pub fn create_model_entries(providers: &[Provider], info_by_value: &InfoByValue) -> Vec<ModelEntry> {
    entries_with(providers, |_, value| info_by_value.get(value))
}

/// `createModelEntries(providers, modelInfoByValue(providers, infoByProvider))` without building
/// the flat map: views ask for the entries on every build, and most catalog answers belong to
/// providers that list nothing here. Provider ids never contain `::` (`decodeSelection` splits on
/// the first one), so a provider's own answer is the one the flat map holds.
pub fn create_model_entries_from(providers: &[Provider], info_by_provider: &InfoByProvider) -> Vec<ModelEntry> {
    entries_with(providers, |entry, _| info_by_provider.get(entry.0)?.get(entry.1))
}

/// The entries, with `info` answering for a `(provider id, model id)` and its encoded value.
fn entries_with<'a>(
    providers: &[Provider],
    info: impl Fn((&str, &str), &str) -> Option<&'a ModelInfo>,
) -> Vec<ModelEntry> {
    let mut ordered: Vec<(usize, &Provider, bool)> =
        providers.iter().filter(|p| is_usable(p)).enumerate().map(|(i, p)| (i, p, provider_is_local(p))).collect();
    ordered.sort_by_key(|(index, _, local)| (*local, *index));
    let mut entries = Vec::new();
    for (_, provider, local) in ordered {
        for model in &provider.models {
            let value = encode_selection(&provider.id, model);
            let info = info((&provider.id, model), &value);
            let metadata_type = provider.metadata(model).and_then(|m| m.model_type.as_deref());
            if is_non_chat_model(model, metadata_type, info.and_then(|i| i.model_type.as_deref())) {
                continue;
            }
            let display = resolve_model_display(model, info);
            entries.push(ModelEntry {
                value,
                provider_id: provider.id.clone(),
                model: model.clone(),
                label: display.label,
                format: display.format.or_else(|| info.and_then(|i| i.format.clone())),
                provider_label: provider.label.clone(),
                provider_artwork: provider.artwork.clone(),
                is_local: local,
                info: info.cloned(),
            });
        }
    }
    entries
}

/// `visibleModelEntries`.
pub fn visible_model_entries(entries: &[ModelEntry], hidden: Option<&Value>) -> Vec<ModelEntry> {
    entries
        .iter()
        .filter(|e| !aiden_shared::model_visibility::is_model_hidden(hidden, &e.provider_id, &e.model))
        .cloned()
        .collect()
}

fn canonical_model_id(entry: &ModelEntry) -> Option<String> {
    let id = entry.info.as_ref()?.canonical_model_id.as_deref()?;
    let id = aiden_shared::js::trim(id).to_lowercase();
    (!id.is_empty()).then_some(id)
}

/// `modelIdentityKey`: the leaf of the canonical id when known, else of the model id.
pub fn model_identity_key(entry: &ModelEntry) -> String {
    model_id_leaf(&canonical_model_id(entry).unwrap_or_else(|| entry.model.clone()))
}

fn is_sibling_route(entry: &ModelEntry, other: &ModelEntry) -> bool {
    if other.value == entry.value || other.provider_id == entry.provider_id {
        return false;
    }
    !matches!((canonical_model_id(entry), canonical_model_id(other)), (Some(a), Some(b)) if a != b)
}

/// `modelSiblings`: other providers' routes to the same model, keyed by entry value.
pub fn model_siblings(entries: &[ModelEntry]) -> BTreeMap<String, Vec<ModelEntry>> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&ModelEntry>> = HashMap::new();
    for entry in entries {
        let key = model_identity_key(entry);
        groups.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Vec::new()
        });
        if let Some(group) = groups.get_mut(&model_identity_key(entry)) {
            group.push(entry);
        }
    }
    let mut siblings = BTreeMap::new();
    for key in order {
        let Some(group) = groups.get(&key) else { continue };
        if group.len() < 2 {
            continue;
        }
        for entry in group {
            let others: Vec<ModelEntry> =
                group.iter().filter(|o| is_sibling_route(entry, o)).map(|o| (*o).clone()).collect();
            if !others.is_empty() {
                siblings.insert(entry.value.clone(), others);
            }
        }
    }
    siblings
}

/// `alsoViaLabel`.
pub fn also_via_label(siblings: Option<&[ModelEntry]>) -> Option<String> {
    also_via_providers(siblings).map(|p| format!("Also via {p}"))
}

/// `alsoViaProviders`: "OpenRouter, Azure +2".
pub fn also_via_providers(siblings: Option<&[ModelEntry]>) -> Option<String> {
    let mut providers: Vec<&str> = Vec::new();
    for entry in siblings.unwrap_or_default() {
        if !providers.contains(&entry.provider_label.as_str()) {
            providers.push(&entry.provider_label);
        }
    }
    if providers.is_empty() {
        return None;
    }
    let named = providers.iter().take(2).copied().collect::<Vec<_>>().join(", ");
    let rest = providers.len().saturating_sub(2);
    Some(if rest > 0 { format!("{named} +{rest}") } else { named })
}

/// `createChatModelProviders`: text-generating models, in configured provider order.
pub fn create_chat_model_providers(
    providers: &[Provider],
    info_by_provider: &InfoByProvider,
) -> Vec<ChatModelProvider> {
    let mut models_by_provider: HashMap<String, Vec<String>> = HashMap::new();
    for entry in create_model_entries_from(providers, info_by_provider) {
        models_by_provider.entry(entry.provider_id).or_default().push(entry.model);
    }
    providers
        .iter()
        .filter_map(|p| {
            let models = models_by_provider.get(&p.id).filter(|m| !m.is_empty())?;
            Some(ChatModelProvider { provider: p.clone(), models: models.clone() })
        })
        .collect()
}

/// `resolveExplicitModelSelection`: never reroutes a stale nonempty selection.
pub fn resolve_explicit_model_selection(
    saved: &ExplicitModelSelection,
    providers: &[ChatModelProvider],
) -> ExplicitModelSelection {
    if let Some(selected) = providers.iter().find(|c| c.provider.id == saved.provider_id) {
        return if selected.models.contains(&saved.model) {
            saved.clone()
        } else {
            ExplicitModelSelection::new(&selected.provider.id, "")
        };
    }
    if !saved.provider_id.is_empty() || !saved.model.is_empty() {
        return ExplicitModelSelection::default();
    }
    let Some(first) = providers.first() else { return ExplicitModelSelection::default() };
    let model = match &first.provider.default_model {
        Some(default) if !default.is_empty() && first.models.contains(default) => default.clone(),
        _ => first.models.first().cloned().unwrap_or_default(),
    };
    ExplicitModelSelection { provider_id: first.provider.id.clone(), model }
}

/// `orderModelEntries`: pins lead, in pin order.
pub fn order_model_entries(entries: &[ModelEntry], pinned: &[String]) -> Vec<ModelEntry> {
    let by_value: HashMap<&str, &ModelEntry> = entries.iter().map(|e| (e.value.as_str(), e)).collect();
    let pinned_entries: Vec<&ModelEntry> = pinned.iter().filter_map(|v| by_value.get(v.as_str()).copied()).collect();
    let pinned_set: HashSet<&str> = pinned_entries.iter().map(|e| e.value.as_str()).collect();
    pinned_entries
        .iter()
        .map(|e| (*e).clone())
        .chain(entries.iter().filter(|e| !pinned_set.contains(e.value.as_str())).cloned())
        .collect()
}

/// `MAX_RECENT_MODEL_ROWS`.
pub const MAX_RECENT_MODEL_ROWS: usize = 3;

/// `recentModelsForList`: still-visible recents, skipping the current and pinned models.
pub fn recent_models_for_list(
    entries: &[ModelEntry],
    recent: &[String],
    selected_value: &str,
    pinned: &[String],
) -> Vec<ModelEntry> {
    let by_value: HashMap<&str, &ModelEntry> = entries.iter().map(|e| (e.value.as_str(), e)).collect();
    let mut skipped: HashSet<&str> = pinned.iter().map(String::as_str).collect();
    skipped.insert(selected_value);
    let mut rows = Vec::new();
    for value in recent {
        if rows.len() >= MAX_RECENT_MODEL_ROWS {
            break;
        }
        let Some(entry) = by_value.get(value.as_str()) else { continue };
        if skipped.contains(value.as_str()) {
            continue;
        }
        rows.push((*entry).clone());
        skipped.insert(value);
    }
    rows
}

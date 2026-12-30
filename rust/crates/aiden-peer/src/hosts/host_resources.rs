//! 1:1 Rust port of `renderer/lib/hosts/host-resources.ts`.

use std::fmt;

use aiden_shared::generation_thinking::is_generation_thinking_level;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `HostModel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostModel {
    pub id: String,
    pub label: String,
    pub supports_images: bool,
    pub thinking_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_thinking_level: Option<String>,
    pub thinking_can_disable: bool,
    pub hidden: bool,
}

/// `HostModelProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostModelProvider {
    pub id: String,
    pub label: String,
    pub models: Vec<HostModel>,
}

/// `HostModelDefaults`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostModelDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// `HostModelCatalog`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostModelCatalog {
    pub providers: Vec<HostModelProvider>,
    pub defaults: HostModelDefaults,
}

/// `HostModelChoice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostModelChoice {
    pub provider_id: String,
    pub model_id: String,
}

/// `HostBrowserRoot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBrowserRoot {
    pub id: String,
    pub label: String,
    pub location: String,
}

/// `HostBrowserLocation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBrowserLocation {
    pub label: String,
    pub location: String,
}

/// `HostBrowserEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBrowserEntry {
    pub id: String,
    pub name: String,
    pub location: String,
}

/// `HostBrowserPage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostBrowserPage {
    pub root_id: String,
    pub label: String,
    pub breadcrumbs: Vec<HostBrowserLocation>,
    pub entries: Vec<HostBrowserEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `HostFolderSelection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostFolderSelection {
    pub selection: String,
    pub display_name: String,
}

/// `HostWorkspaceCreate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum HostWorkspaceCreate {
    #[serde(rename = "scratch")]
    Scratch,
    #[serde(rename = "folderless")]
    Folderless { name: String },
    #[serde(rename = "selected-folder")]
    SelectedFolder {
        selection: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

/// `HostCreatedWorkspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCreatedWorkspace {
    pub id: String,
    pub name: String,
}

/// `HostCreatedChat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCreatedChat {
    pub id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
}

/// `HostNewChatInput`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostNewChatInput {
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<HostModelChoice>,
}

/// `HostResourceShapeError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostResourceShapeError;

impl fmt::Display for HostResourceShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("That computer's answer was incomplete.")
    }
}

impl std::error::Error for HostResourceShapeError {}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn required(value: Option<&Value>) -> Result<String, HostResourceShapeError> {
    non_empty_str(value).ok_or(HostResourceShapeError)
}

/// `mapHostModelCatalog`.
pub fn map_host_model_catalog(value: &Value) -> HostModelCatalog {
    let body = value.as_object();
    let providers = body
        .and_then(|o| o.get("providers"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let p = entry.as_object()?;
                    let id = non_empty_str(p.get("id"))?;
                    let models: Vec<HostModel> = p
                        .get("models")
                        .and_then(Value::as_array)
                        .map(|m_arr| {
                            m_arr
                                .iter()
                                .filter_map(|item| {
                                    let m = item.as_object()?;
                                    let model_id = non_empty_str(m.get("id"))?;
                                    let thinking_levels: Vec<String> = m
                                        .get("thinkingLevels")
                                        .and_then(Value::as_array)
                                        .map(|lvls| {
                                            lvls.iter()
                                                .filter_map(Value::as_str)
                                                .filter(|s| is_generation_thinking_level(s))
                                                .map(str::to_owned)
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    let default_thinking_level = m
                                        .get("defaultThinkingLevel")
                                        .and_then(Value::as_str)
                                        .filter(|s| {
                                            is_generation_thinking_level(s) && thinking_levels.iter().any(|l| l == s)
                                        })
                                        .map(str::to_owned);
                                    Some(HostModel {
                                        label: non_empty_str(m.get("label")).unwrap_or_else(|| model_id.clone()),
                                        id: model_id,
                                        supports_images: m.get("supportsImages").and_then(Value::as_bool) == Some(true),
                                        thinking_levels,
                                        default_thinking_level,
                                        thinking_can_disable: m.get("thinkingCanDisable").and_then(Value::as_bool)
                                            != Some(false),
                                        hidden: m.get("hidden").and_then(Value::as_bool) == Some(true),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if models.is_empty() {
                        return None;
                    }
                    Some(HostModelProvider {
                        label: non_empty_str(p.get("label")).unwrap_or_else(|| id.clone()),
                        id,
                        models,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let defaults_obj = body.and_then(|o| o.get("defaults")).and_then(Value::as_object);
    let provider_id = non_empty_str(defaults_obj.and_then(|d| d.get("providerId")));
    let model_id = non_empty_str(defaults_obj.and_then(|d| d.get("modelId")));
    // A provider without a model is kept: it can't answer there, and the person is asked for a model.
    let defaults = HostModelDefaults { model_id: model_id.filter(|_| provider_id.is_some()), provider_id };
    HostModelCatalog { providers, defaults }
}

/// `findHostModel`.
pub fn find_host_model<'a>(
    catalog: Option<&'a HostModelCatalog>,
    choice: Option<&HostModelChoice>,
) -> Option<&'a HostModel> {
    let catalog = catalog?;
    let choice = choice?;
    catalog.providers.iter().find(|p| p.id == choice.provider_id)?.models.iter().find(|m| m.id == choice.model_id)
}

/// `findOfferedHostModel`.
pub fn find_offered_host_model<'a>(
    catalog: Option<&'a HostModelCatalog>,
    choice: Option<&HostModelChoice>,
) -> Option<&'a HostModel> {
    find_host_model(catalog, choice).filter(|m| !m.hidden)
}

/// `defaultHostModel`. Unlike main (host-resources.ts:177-190), a provider the host names is never
/// exchanged for another one: without a model of its own to offer, the person has to choose.
pub fn default_host_model(catalog: Option<&HostModelCatalog>) -> Option<HostModelChoice> {
    let catalog = catalog?;
    if let (Some(provider_id), Some(model_id)) = (&catalog.defaults.provider_id, &catalog.defaults.model_id) {
        let choice = HostModelChoice { provider_id: provider_id.clone(), model_id: model_id.clone() };
        if find_offered_host_model(Some(catalog), Some(&choice)).is_some() {
            return Some(choice);
        }
    }
    let named = catalog.defaults.provider_id.as_deref();
    for provider in catalog.providers.iter().filter(|provider| named.is_none_or(|named| provider.id == named)) {
        if let Some(model) = provider.models.iter().find(|m| !m.hidden) {
            return Some(HostModelChoice { provider_id: provider.id.clone(), model_id: model.id.clone() });
        }
    }
    None
}

/// The model chosen for new chats on the host can't answer, and nothing else is picked yet.
pub fn host_model_choice_needed(catalog: Option<&HostModelCatalog>, choice: Option<&HostModelChoice>) -> bool {
    choice.is_none() && catalog.is_some_and(|catalog| catalog.defaults.provider_id.is_some())
}

/// `mapHostBrowserRoots`.
pub fn map_host_browser_roots(value: &Value) -> Result<Vec<HostBrowserRoot>, HostResourceShapeError> {
    let roots = value.as_object().and_then(|o| o.get("roots")).and_then(Value::as_array);
    let Some(arr) = roots else { return Ok(Vec::new()) };
    arr.iter()
        .map(|entry| {
            let root = entry.as_object();
            let id = required(root.and_then(|o| o.get("id")))?;
            let label = non_empty_str(root.and_then(|o| o.get("label"))).unwrap_or_else(|| id.clone());
            let location = required(root.and_then(|o| o.get("location")))?;
            Ok(HostBrowserRoot { id, label, location })
        })
        .collect()
}

/// `mapHostBrowserPage`.
pub fn map_host_browser_page(value: &Value) -> Result<HostBrowserPage, HostResourceShapeError> {
    let page = value.as_object();
    let root_id = required(page.and_then(|o| o.get("rootId")))?;
    let label = non_empty_str(page.and_then(|o| o.get("label"))).unwrap_or_default();
    let breadcrumbs = page
        .and_then(|o| o.get("breadcrumbs"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|entry| {
                    let crumb = entry.as_object();
                    Ok(HostBrowserLocation {
                        label: non_empty_str(crumb.and_then(|o| o.get("label"))).unwrap_or_default(),
                        location: required(crumb.and_then(|o| o.get("location")))?,
                    })
                })
                .collect::<Result<Vec<_>, HostResourceShapeError>>()
        })
        .transpose()?
        .unwrap_or_default();
    let entries = page
        .and_then(|o| o.get("entries"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|entry| {
                    let item = entry.as_object();
                    Ok(HostBrowserEntry {
                        id: required(item.and_then(|o| o.get("id")))?,
                        name: required(item.and_then(|o| o.get("name")))?,
                        location: required(item.and_then(|o| o.get("location")))?,
                    })
                })
                .collect::<Result<Vec<_>, HostResourceShapeError>>()
        })
        .transpose()?
        .unwrap_or_default();
    let next_cursor = non_empty_str(page.and_then(|o| o.get("nextCursor")));
    Ok(HostBrowserPage { root_id, label, breadcrumbs, entries, next_cursor })
}

/// `mapHostFolderSelection`.
pub fn map_host_folder_selection(value: &Value) -> Result<HostFolderSelection, HostResourceShapeError> {
    let body = value.as_object();
    Ok(HostFolderSelection {
        selection: required(body.and_then(|o| o.get("selection")))?,
        display_name: non_empty_str(body.and_then(|o| o.get("displayName"))).unwrap_or_default(),
    })
}

/// `mapHostCreatedWorkspace`.
pub fn map_host_created_workspace(value: &Value) -> Result<HostCreatedWorkspace, HostResourceShapeError> {
    let body = value.as_object();
    Ok(HostCreatedWorkspace {
        id: required(body.and_then(|o| o.get("id")))?,
        name: non_empty_str(body.and_then(|o| o.get("name"))).unwrap_or_default(),
    })
}

/// `mapHostCreatedChat`.
pub fn map_host_created_chat(value: &Value) -> Result<HostCreatedChat, HostResourceShapeError> {
    let body = value.as_object();
    Ok(HostCreatedChat {
        id: required(body.and_then(|o| o.get("id")))?,
        workspace_id: required(body.and_then(|o| o.get("workspaceId")))?,
        bot_id: non_empty_str(body.and_then(|o| o.get("botId"))),
    })
}

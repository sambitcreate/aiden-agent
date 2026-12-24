//! `aiden_manage_chats`.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_chat_orchestration::app_tools::chats::{ChatManagePort, ChatSearch, ChatSetup, ManagedChat, Privilege};
use aiden_chats::application::ChatMutationOptions;
use aiden_chats::contracts::is_user_visible_chat;
use aiden_chats::triage::{TriagePatch, TriageResult};
use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Object, Value, json};
use aiden_providers::remote_models::{acp_harness_unavailable_reason, is_acp_harness_provider};
use aiden_shared::gemini_usage_scope::can_use_gemini_chat_model;
use aiden_shared::model_visibility::is_model_hidden;

use super::super::host::{AppAction, DEFAULT_WORKSPACE_ID, Host, text, unless_stopped};
use super::record;
use crate::providers::load_providers;

/// Chats opened to look for words their titles do not hold.
const MAX_BODY_SCAN: usize = 80;

/// Every chat, seen from one chat.
pub struct ChatPort {
    pub host: Arc<Host>,
    pub chat_id: String,
}

fn workspace_of(chat: &Object) -> &str {
    text(chat, "workspaceId").unwrap_or(DEFAULT_WORKSPACE_ID)
}

fn updated_at(chat: &Object) -> Value {
    chat.get("updatedAt").cloned().unwrap_or_else(|| 0.into())
}

fn managed(chat: &Object, privilege: Privilege) -> Option<ManagedChat> {
    Some(ManagedChat {
        id: text(chat, "id")?.to_owned(),
        title: text(chat, "title").unwrap_or_default().to_owned(),
        workspace_id: workspace_of(chat).to_owned(),
        workspace_privilege: privilege,
        updated_at: updated_at(chat).as_f64().unwrap_or(0.0) as i64,
        message_count: None,
        pinned: None,
        done: None,
        provider_id: text(chat, "providerId").map(str::to_owned),
        model: text(chat, "model").map(str::to_owned),
    })
}

/// What the person and Aiden wrote, oldest first.
fn spoken(chat: &Object) -> impl DoubleEndedIterator<Item = &Object> {
    let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    messages
        .iter()
        .filter_map(Value::as_object)
        .filter(|message| matches!(text(message, "role"), Some("user" | "assistant")))
}

fn content(message: &Object) -> &str {
    text(message, "content").unwrap_or_default()
}

/// The words around the first match, from 60 units before it.
fn snippet(body: &str, needle: &str) -> Option<String> {
    let lower = body.to_lowercase();
    let at = utf16_len(&lower[..lower.find(needle)?]).saturating_sub(60);
    // Lowering can change a letter's length, so the start is found again in the original text.
    let start = utf16_prefix(body, at).len();
    Some(utf16_prefix(&body[start..], 220).to_owned())
}

fn created(chat: &Object) -> Value {
    record([
        ("id", chat.get("id").cloned()),
        ("title", chat.get("title").cloned()),
        ("workspaceId", Some(workspace_of(chat).into())),
    ])
}

impl ChatPort {
    fn privileges(&self) -> Result<HashMap<String, Privilege>, String> {
        let workspaces = self.host.workspaces()?;
        Ok(workspaces
            .iter()
            .filter_map(|workspace| {
                let privilege = Privilege::parse(text(workspace, "permission").unwrap_or("full"));
                Some((text(workspace, "id")?.to_owned(), privilege))
            })
            .collect())
    }

    fn visible(&self, chat_id: &str) -> Result<Option<Object>, String> {
        let chat = self.host.chats.get_with_image_references(chat_id).map_err(|error| error.to_string())?;
        Ok(chat.filter(is_user_visible_chat))
    }

    /// Refuses a model this chat could not run.
    fn check_model(&self, provider_id: &str, model: &str) -> Result<(), String> {
        if is_acp_harness_provider(provider_id) {
            return Err(acp_harness_unavailable_reason(provider_id));
        }
        let settings = self.host.settings()?;
        if !can_use_gemini_chat_model(text(&settings, "geminiUsageScope"), provider_id, false) {
            return Err("Google chat models are off while Gemini is configured for transcription only.".to_owned());
        }
        let keys = &self.host.providers;
        let providers = load_providers(&self.host.stores, &|provider| keys.has_stored_key(provider))?;
        let provider = providers
            .iter()
            .find(|provider| provider.id == provider_id && (!provider.needs_key || provider.has_key))
            .ok_or_else(|| format!("Provider \"{provider_id}\" is not configured for chat."))?;
        let hidden = is_model_hidden(settings.get("hiddenModelsByProvider"), provider_id, model);
        if hidden || !provider.models.iter().any(|known| known == model) {
            return Err(format!("Model \"{model}\" is not selectable or visible on provider \"{provider_id}\"."));
        }
        Ok(())
    }
}

impl ChatManagePort for ChatPort {
    fn list(&self, workspace_id: &str) -> Result<Vec<ManagedChat>, String> {
        let chats = self.host.chats.list_regular(Some(workspace_id)).map_err(|error| error.to_string())?;
        let privileges = self.privileges()?;
        let triage: HashMap<_, _> =
            self.host.triage.snapshot().map_err(|error| error.to_string())?.chats.into_iter().collect();
        Ok(chats
            .iter()
            .filter_map(|chat| {
                let privilege = privileges.get(workspace_of(chat)).copied().unwrap_or(Privilege::Full);
                let mut chat = managed(chat, privilege)?;
                let entry = triage.get(&chat.id);
                chat.pinned = entry.and_then(|entry| entry.pinned_at).map(|_| true);
                chat.done = entry.and_then(|entry| entry.done_at).map(|_| true);
                Some(chat)
            })
            .collect())
    }

    fn meta(&self, chat_id: &str) -> Result<Option<ManagedChat>, String> {
        let chat = self.host.chats.get_meta(chat_id).map_err(|error| error.to_string())?;
        let Some(chat) = chat.filter(is_user_visible_chat) else { return Ok(None) };
        let workspace = self.host.workspace(workspace_of(&chat))?;
        let permission = workspace.as_ref().and_then(|workspace| text(workspace, "permission")).unwrap_or("full");
        Ok(managed(&chat, Privilege::parse(permission)))
    }

    fn read(&self, chat_id: &str, limit: usize, per_message: usize, total: usize) -> Result<Vec<Value>, String> {
        let chat = self.visible(chat_id)?.ok_or_else(|| format!("Chat \"{chat_id}\" was not found."))?;
        let mut remaining = total;
        let mut read = Vec::new();
        for message in spoken(&chat).rev() {
            if read.len() >= limit || remaining == 0 {
                break;
            }
            let shown = utf16_prefix(content(message), per_message.min(remaining));
            remaining = remaining.saturating_sub(utf16_len(shown));
            read.push(record([
                ("id", message.get("id").cloned()),
                ("role", message.get("role").cloned()),
                ("content", Some(shown.into())),
                ("createdAt", message.get("createdAt").cloned()),
            ]));
        }
        read.reverse();
        Ok(read)
    }

    fn search(&self, search: &ChatSearch<'_>) -> Result<Vec<Value>, String> {
        let needle = search.query.to_lowercase();
        let chats = self.host.chats.list_regular(Some(search.workspace_id)).map_err(|error| error.to_string())?;
        let privileges = self.privileges()?;
        let found = |chat: &Object, snippet: &str| {
            record([
                ("chatId", chat.get("id").cloned()),
                ("title", chat.get("title").cloned()),
                ("snippet", Some(snippet.into())),
                ("updatedAt", Some(updated_at(chat))),
            ])
        };
        let mut matches = Vec::new();
        let mut unmatched = Vec::new();
        for chat in &chats {
            let target = privileges.get(workspace_of(chat)).copied().unwrap_or(Privilege::Full);
            if workspace_of(chat) != search.workspace_id || !search.privilege.may_reach(target) {
                continue;
            }
            let title = text(chat, "title").unwrap_or_default();
            if title.to_lowercase().contains(&needle) {
                matches.push(found(chat, title));
            } else {
                unmatched.push(chat);
            }
        }
        for chat in unmatched.into_iter().take(MAX_BODY_SCAN) {
            if matches.len() >= search.limit {
                break;
            }
            unless_stopped(search.signal, "Chat search was cancelled.")?;
            let Ok(Some(full)) = self.visible(text(chat, "id").unwrap_or_default()) else { continue };
            if let Some(snippet) = spoken(&full).find_map(|message| snippet(content(message), &needle)) {
                matches.push(found(chat, &snippet));
            }
        }
        matches.truncate(search.limit);
        Ok(matches)
    }

    fn rename(&self, chat_id: &str, title: &str) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let (id, title) = (chat_id.to_owned(), title.to_owned());
        self.host.window.call(move |s| {
            let options = ChatMutationOptions { reject_feature_owned: true, ..Default::default() };
            let chat = s.chat_application().rename(&id, &title, &options)?;
            s.reload_chats();
            s.sync();
            Ok(record([("id", chat.get("id").cloned()), ("title", chat.get("title").cloned())]))
        })
    }

    fn triage(&self, chat_id: &str, pinned: Option<bool>, done: Option<bool>) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let id = chat_id.to_owned();
        self.host.window.call(move |s| {
            let patch = TriagePatch { pinned, done, ..Default::default() };
            let saved = s.inbox.triage_store.set(&id, &patch, None).map_err(|error| error.to_string())?;
            let TriageResult::Ok(entry) = saved else {
                return Err("Could not update chat triage state.".to_owned());
            };
            s.inbox.reload_snapshot();
            s.sync();
            Ok(json!({ "pinned": entry.pinned_at.is_some(), "done": entry.done_at.is_some() }))
        })
    }

    fn fork(&self, chat_id: &str) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let id = chat_id.to_owned();
        self.host.window.call(move |s| {
            const REFUSED: &str = "Could not create a new chat right now.";
            let fork = crate::turns::fork::fork_or_duplicate(s, &id, None)?.ok_or(REFUSED)?;
            let chat = s.services.chats.get_meta(&fork).map_err(|error| error.to_string())?.ok_or(REFUSED)?;
            Ok(created(&chat))
        })
    }

    fn create(&self, workspace_id: &str, title: Option<&str>) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let (workspace, title) = (workspace_id.to_owned(), title.map(str::to_owned));
        self.host.window.call(move |s| {
            let chat = crate::workspaces::create_chat(s, Some(&workspace), title.as_deref())?;
            s.reload_chats();
            s.sync();
            Ok(created(&chat))
        })
    }

    fn switch(&self, chat_id: &str) -> Result<Value, String> {
        self.host.check(AppAction::Open)?;
        self.host.open_chat(chat_id.to_owned())
    }

    fn configure(&self, setup: &ChatSetup) -> Result<Value, String> {
        self.host.check(AppAction::Change)?;
        let id = if setup.chat_id.is_empty() { &self.chat_id } else { &setup.chat_id };
        let chat = self.host.chats.get_meta(id).map_err(|error| error.to_string())?;
        let chat = chat.filter(|chat| text(chat, "botId").is_none()).ok_or("Target chat cannot be configured.")?;
        let provider = setup.provider_id.as_deref().or_else(|| text(&chat, "providerId"));
        let model = setup.model.as_deref().or_else(|| text(&chat, "model"));
        let (provider, model) = provider.zip(model).ok_or("Select a providerId and model first.")?;
        self.check_model(provider, model)?;
        let (id, provider, model) = (id.clone(), provider.to_owned(), model.to_owned());
        let thinking = setup.thinking_level.clone();
        self.host.window.call(move |s| {
            let options = ChatMutationOptions { reject_feature_owned: true, ..Default::default() };
            let thinking = thinking.as_deref().map(Some);
            let chat = s.chat_application().set_model_selection(&id, &provider, &model, &options, thinking)?;
            s.reload_chats();
            s.sync();
            let field = |name: &'static str| (name, chat.get(name).cloned());
            Ok(record([field("providerId"), field("model"), field("thinkingLevel")]))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::snippet;

    #[test]
    fn a_snippet_starts_a_little_before_the_match() {
        let body = format!("{}Needle{}", "é".repeat(100), "z".repeat(400));
        let found = snippet(&body, "needle").unwrap();
        assert_eq!(found.chars().count(), 220);
        assert!(found.starts_with(&"é".repeat(60)) && found[120..].starts_with("Needle"));
        assert_eq!(snippet("İstanbul needle", "needle").as_deref(), Some("İstanbul needle"));
        assert_eq!(snippet("nothing", "needle"), None);
    }
}

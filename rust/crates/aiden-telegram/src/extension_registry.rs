//! Bounded in-process companion extension registry for the Aiden Telegram surface.
//! Port of `main/services/telegram/telegram-extension-registry.ts`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;

use crate::bot_api::{TelegramMessage, TelegramUpdate};
use crate::inbound::TelegramInboundContent;

/// Context supplied to Telegram extension callbacks and transforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramExtensionContext {
    pub profile: String,
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub workspace_id: Option<String>,
}

/// Command handler registered by an extension.
#[async_trait]
pub trait TelegramExtensionCommandHandler: Send + Sync {
    async fn handle(
        &self,
        argument: &str,
        message: &TelegramMessage,
        context: &TelegramExtensionContext,
    ) -> Result<Option<String>, String>;
}

/// Extension command descriptor.
pub struct TelegramExtensionCommand {
    pub name: String,
    pub description: String,
    pub handler: Arc<dyn TelegramExtensionCommandHandler>,
}

/// Extension menu section descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramExtensionSection {
    pub id: String,
    pub label: String,
    pub callback_data: String,
}

/// Voice synthesis output from an extension TTS provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramVoiceSynthesisResult {
    pub bytes: Vec<u8>,
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub caption: Option<String>,
}

/// Optional hooks implemented by a Telegram companion extension.
#[async_trait]
pub trait TelegramExtensionHooks: Send + Sync {
    async fn status_rows(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn handle_update(
        &self,
        _update: &TelegramUpdate,
        _context: &TelegramExtensionContext,
    ) -> Result<bool, String> {
        Ok(false)
    }
    async fn handle_callback(
        &self,
        _data: &str,
        _context: &TelegramExtensionContext,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }
    async fn transform_inbound(
        &self,
        content: TelegramInboundContent,
        _message: &TelegramMessage,
        _context: &TelegramExtensionContext,
    ) -> Result<TelegramInboundContent, String> {
        Ok(content)
    }
    async fn transform_outbound(
        &self,
        markdown: String,
        _context: &TelegramExtensionContext,
    ) -> Result<String, String> {
        Ok(markdown)
    }
    async fn synthesize_voice(
        &self,
        _text: &str,
        _lang: Option<&str>,
        _rate: Option<&str>,
        _context: &TelegramExtensionContext,
    ) -> Result<Option<TelegramVoiceSynthesisResult>, String> {
        Ok(None)
    }
}

/// Complete registration for a Telegram companion extension.
pub struct TelegramExtensionRegistration {
    pub id: String,
    pub commands: Vec<TelegramExtensionCommand>,
    pub sections: Vec<TelegramExtensionSection>,
    pub hooks: Option<Arc<dyn TelegramExtensionHooks>>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes[1..].iter().all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn is_valid_command(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes[1..].iter().all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn registry() -> &'static Mutex<Vec<Arc<TelegramExtensionRegistration>>> {
    static EXTENSIONS: OnceLock<Mutex<Vec<Arc<TelegramExtensionRegistration>>>> = OnceLock::new();
    EXTENSIONS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Guard that unregisters a Telegram extension when dropped or explicitly invoked.
pub struct TelegramExtensionGuard {
    registration: Arc<TelegramExtensionRegistration>,
}

impl TelegramExtensionGuard {
    pub fn unregister(self) {
        drop(self);
    }
}

impl Drop for TelegramExtensionGuard {
    fn drop(&mut self) {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|entry| !Arc::ptr_eq(entry, &self.registration));
    }
}

/// Register a Telegram companion extension, validating ids, commands, and namespaced callbacks.
pub fn register_telegram_extension(
    registration: TelegramExtensionRegistration,
) -> Result<TelegramExtensionGuard, String> {
    if !is_valid_id(&registration.id) {
        return Err(format!("Invalid Telegram extension id: {}", registration.id));
    }
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    if guard.iter().any(|existing| existing.id == registration.id) {
        return Err(format!("Telegram extension already registered: {}", registration.id));
    }
    let mut command_names = HashSet::new();
    for cmd in &registration.commands {
        if !is_valid_command(&cmd.name) {
            return Err(format!("Invalid Telegram extension command: {}", cmd.name));
        }
        if !command_names.insert(cmd.name.clone()) {
            return Err(format!("Duplicate Telegram extension command: {}", cmd.name));
        }
        if guard.iter().any(|ext| ext.commands.iter().any(|existing| existing.name == cmd.name)) {
            return Err(format!("Telegram extension command already registered: {}", cmd.name));
        }
    }
    let expected_prefix = format!("ext:{}:", registration.id);
    for section in &registration.sections {
        if section.id.is_empty() || utf16_len(&section.id) > 32 || !section.callback_data.starts_with(&expected_prefix)
        {
            return Err(format!("Telegram extension {} has an invalid or unowned section callback.", registration.id));
        }
        if section.label.is_empty() || utf16_len(&section.label) > 64 || utf16_len(&section.callback_data) > 64 {
            return Err(format!("Telegram extension {} section exceeds Telegram limits.", registration.id));
        }
    }

    let arc = Arc::new(registration);
    guard.push(Arc::clone(&arc));
    Ok(TelegramExtensionGuard { registration: arc })
}

/// Return a snapshot of all currently registered Telegram extensions.
pub fn get_telegram_extensions() -> Vec<Arc<TelegramExtensionRegistration>> {
    registry().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Build a validated namespaced callback identity `ext:<extensionId>:<action>`.
pub fn telegram_extension_callback_data(extension_id: &str, action: &str) -> Result<String, String> {
    if !is_valid_id(extension_id) || action.is_empty() || utf16_len(action) > 40 {
        return Err("Invalid Telegram extension callback identity.".to_owned());
    }
    Ok(format!("ext:{extension_id}:{action}"))
}

/// Clear all registered extensions (for test isolation).
pub fn clear_telegram_extensions_for_tests() {
    registry().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

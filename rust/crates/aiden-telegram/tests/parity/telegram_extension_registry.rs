//! port-of: main/services/telegram/telegram-extension-registry.test.ts

use std::sync::Arc;

use aiden_telegram::bot_api::TelegramMessage;
use aiden_telegram::extension_registry::{
    TelegramExtensionCommand, TelegramExtensionCommandHandler, TelegramExtensionContext, TelegramExtensionRegistration,
    TelegramExtensionSection, clear_telegram_extensions_for_tests, get_telegram_extensions,
    register_telegram_extension, telegram_extension_callback_data,
};
use async_trait::async_trait;

/// The registry belongs to the process: one test at a time.
static REGISTRY: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct NoopCommand(&'static str);

#[async_trait]
impl TelegramExtensionCommandHandler for NoopCommand {
    async fn handle(
        &self,
        _argument: &str,
        _message: &TelegramMessage,
        _context: &TelegramExtensionContext,
    ) -> Result<Option<String>, String> {
        Ok((!self.0.is_empty()).then(|| self.0.to_owned()))
    }
}

/// ts: extension registry owns commands and namespaced callbacks
#[test]
fn extension_registry_owns_commands_and_namespaced_callbacks() {
    let _registry = REGISTRY.lock().unwrap();
    clear_telegram_extensions_for_tests();
    let callback_data = telegram_extension_callback_data("weather", "refresh").unwrap();
    let guard = register_telegram_extension(TelegramExtensionRegistration {
        id: "weather".into(),
        commands: vec![TelegramExtensionCommand {
            name: "forecast".into(),
            description: "Forecast".into(),
            handler: Arc::new(NoopCommand("sunny")),
        }],
        sections: vec![TelegramExtensionSection {
            id: "main".into(),
            label: "Weather".into(),
            callback_data: callback_data.clone(),
        }],
        hooks: None,
    })
    .unwrap();
    assert_eq!(get_telegram_extensions()[0].id, "weather");
    assert_eq!(callback_data, "ext:weather:refresh");
    guard.unregister();
    assert!(get_telegram_extensions().is_empty());
}

/// ts: extension registry rejects collisions and foreign callback namespaces
#[test]
fn extension_registry_rejects_collisions_and_foreign_callback_namespaces() {
    let _registry = REGISTRY.lock().unwrap();
    clear_telegram_extensions_for_tests();
    let _one = register_telegram_extension(TelegramExtensionRegistration {
        id: "one".into(),
        commands: vec![TelegramExtensionCommand {
            name: "shared".into(),
            description: "One".into(),
            handler: Arc::new(NoopCommand("")),
        }],
        sections: Vec::new(),
        hooks: None,
    })
    .unwrap();

    assert!(
        register_telegram_extension(TelegramExtensionRegistration {
            id: "two".into(),
            commands: vec![TelegramExtensionCommand {
                name: "shared".into(),
                description: "Two".into(),
                handler: Arc::new(NoopCommand("")),
            }],
            sections: Vec::new(),
            hooks: None,
        })
        .is_err_and(|error| error.contains("already registered"))
    );

    assert!(
        register_telegram_extension(TelegramExtensionRegistration {
            id: "bad".into(),
            commands: Vec::new(),
            sections: vec![TelegramExtensionSection {
                id: "x".into(),
                label: "Bad".into(),
                callback_data: "ext:other:x".into(),
            }],
            hooks: None,
        })
        .is_err_and(|error| error.contains("invalid or unowned"))
    );
    clear_telegram_extensions_for_tests();
}

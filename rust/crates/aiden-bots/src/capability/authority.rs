//! Port of `main/services/bot-capability-authority.ts`.

use std::collections::BTreeMap;

pub use crate::capability::authority_item::bot_capability_authority_account_for_canonical_root;
use crate::capability::authority_item::{BotCapabilityAuthorityAccount, BotCapabilityAuthorityCommand};
use crate::capability::contracts::{
    BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use crate::capability::errors::BotCapabilityUnavailableError;
use crate::capability::keychain_anchor::{
    BotCapabilityKeychainExists, BotCapabilityKeychainItemOptions, create_bot_capability_keychain_anchor,
    create_bot_capability_keychain_bootstrap_marker, create_telegram_bot_binding_keychain_anchor,
    create_telegram_bot_binding_keychain_bootstrap_marker,
};
use crate::capability::secret_service_anchor::{
    AuthorityHelperRuntime, BotCapabilitySecretServiceItemOptions, create_bot_capability_secret_service_anchor,
    create_bot_capability_secret_service_bootstrap_marker, create_secret_service_authority_command_with_environment,
    create_telegram_bot_binding_secret_service_anchor, create_telegram_bot_binding_secret_service_bootstrap_marker,
    resolve_secret_service_authority_helper,
};

const UNSUPPORTED_MESSAGE: &str = "Bot rollback authority is unsupported on this platform.";
const DEFAULT_HELPER_TIMEOUT_MILLIS: u64 = 5_000;

/// `createBotAuthorities` options: the shared account plus per-platform transports.
#[derive(Clone)]
pub struct BotAuthorityOptions {
    /// The authority account.
    pub account: BotCapabilityAuthorityAccount,
    /// Injected Keychain/Secret Service command.
    pub command: Option<BotCapabilityAuthorityCommand>,
    /// Injected default-keychain existence probe.
    pub keychain_exists: Option<BotCapabilityKeychainExists>,
    /// Explicit native helper path for the Linux transport.
    pub helper: Option<String>,
    /// Native helper timeout in milliseconds.
    pub timeout_ms: u64,
    /// Environment source filtered into the native helper environment.
    pub source_environment: BTreeMap<String, String>,
}

impl BotAuthorityOptions {
    /// Options for a fixed account using production transports.
    pub fn new(account: impl Into<String>) -> Self {
        Self {
            account: BotCapabilityAuthorityAccount::Fixed(account.into()),
            command: None,
            keychain_exists: None,
            helper: None,
            timeout_ms: DEFAULT_HELPER_TIMEOUT_MILLIS,
            source_environment: BTreeMap::new(),
        }
    }

    /// Replace the platform command.
    pub fn with_command(mut self, command: BotCapabilityAuthorityCommand) -> Self {
        self.command = Some(command);
        self
    }

    /// Replace the default-keychain existence probe.
    pub fn with_keychain_exists(mut self, keychain_exists: BotCapabilityKeychainExists) -> Self {
        self.keychain_exists = Some(keychain_exists);
        self
    }

    /// Set the native helper path.
    pub fn with_helper(mut self, helper: impl Into<String>) -> Self {
        self.helper = Some(helper.into());
        self
    }

    /// Set the native helper timeout.
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// Set the environment source filtered into the native helper environment.
    pub fn with_source_environment(mut self, source_environment: BTreeMap<String, String>) -> Self {
        self.source_environment = source_environment;
        self
    }
}

/// Fail-closed authority used on unsupported platforms.
struct UnsupportedAuthority;

impl BotCapabilityRollbackAnchor for UnsupportedAuthority {
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        Err(BotCapabilityUnavailableError::with_message(UNSUPPORTED_MESSAGE))
    }

    fn store(&self, _value: &str, _expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
        Err(BotCapabilityUnavailableError::with_message(UNSUPPORTED_MESSAGE))
    }
}

impl BotCapabilityBootstrapMarker for UnsupportedAuthority {
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        Err(BotCapabilityUnavailableError::with_message(UNSUPPORTED_MESSAGE))
    }

    fn store(
        &self,
        _next: &BotCapabilityBootstrapMarkerState,
        _expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError> {
        Err(BotCapabilityUnavailableError::with_message(UNSUPPORTED_MESSAGE))
    }
}

/// `createBotAuthorities` result: the four independently persisted capability authorities.
pub struct BotAuthorities {
    /// Bot rollback authority.
    pub anchor: Box<dyn BotCapabilityRollbackAnchor>,
    /// Bot bootstrap marker.
    pub bootstrap_marker: Box<dyn BotCapabilityBootstrapMarker>,
    /// Telegram Bot binding rollback authority.
    pub telegram_anchor: Box<dyn BotCapabilityRollbackAnchor>,
    /// Telegram Bot binding bootstrap marker (raw authority item).
    pub telegram_bootstrap_marker: Box<dyn BotCapabilityRollbackAnchor>,
}

/// `createBotAuthorities`: select the Keychain, Secret Service, or fail-closed transport.
pub fn create_bot_authorities(options: &BotAuthorityOptions, platform: &str) -> BotAuthorities {
    match platform {
        "darwin" => {
            let keychain_options = BotCapabilityKeychainItemOptions {
                account: options.account.clone(),
                command: options.command.clone(),
                keychain_exists: options.keychain_exists.clone(),
            };
            BotAuthorities {
                anchor: Box::new(create_bot_capability_keychain_anchor(&keychain_options)),
                bootstrap_marker: Box::new(create_bot_capability_keychain_bootstrap_marker(&keychain_options)),
                telegram_anchor: Box::new(create_telegram_bot_binding_keychain_anchor(&keychain_options)),
                telegram_bootstrap_marker: Box::new(create_telegram_bot_binding_keychain_bootstrap_marker(
                    &keychain_options,
                )),
            }
        }
        "linux" => {
            let command = match options.command.clone() {
                Some(command) => command,
                None => {
                    let helper = match &options.helper {
                        Some(helper) => helper.clone(),
                        None => resolve_secret_service_authority_helper(&AuthorityHelperRuntime::default()),
                    };
                    create_secret_service_authority_command_with_environment(
                        helper,
                        options.timeout_ms,
                        &options.source_environment,
                    )
                }
            };
            let secret_service_options =
                BotCapabilitySecretServiceItemOptions { account: options.account.clone(), command: Some(command) };
            BotAuthorities {
                anchor: Box::new(create_bot_capability_secret_service_anchor(&secret_service_options)),
                bootstrap_marker: Box::new(create_bot_capability_secret_service_bootstrap_marker(
                    &secret_service_options,
                )),
                telegram_anchor: Box::new(create_telegram_bot_binding_secret_service_anchor(&secret_service_options)),
                telegram_bootstrap_marker: Box::new(create_telegram_bot_binding_secret_service_bootstrap_marker(
                    &secret_service_options,
                )),
            }
        }
        _ => BotAuthorities {
            anchor: Box::new(UnsupportedAuthority),
            bootstrap_marker: Box::new(UnsupportedAuthority),
            telegram_anchor: Box::new(UnsupportedAuthority),
            telegram_bootstrap_marker: Box::new(UnsupportedAuthority),
        },
    }
}

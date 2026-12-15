//! Port of `main/services/bot-capability-keychain-anchor.ts`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use regex::Regex;

use crate::capability::authority_item::anchor_support_process::{BoundedProcessRequest, run_bounded_process};
use crate::capability::authority_item::{
    AuthorityTransport, BOOTSTRAP_SERVICE, BotCapabilityAuthorityAccount, BotCapabilityAuthorityBootstrapMarker,
    BotCapabilityAuthorityItem, BotCapabilityAuthorityItemOptions, BotCapabilityCommandResult, ROLLBACK_SERVICE,
    TELEGRAM_BINDING_BOOTSTRAP_SERVICE, TELEGRAM_BINDING_SERVICE, create_authority_bootstrap_marker,
    create_authority_item, validate_value,
};
use crate::capability::contracts::BotCapabilityRollbackAnchor;
use crate::capability::errors::BotCapabilityUnavailableError;

/// `/usr/bin/security`.
pub const SECURITY: &str = "/usr/bin/security";
const MAX_PROCESS_OUTPUT_BYTES: usize = 4_096;
const PROCESS_TIMEOUT_MILLIS: u64 = 5_000;

/// `BotCapabilitySecurityCommandResult`.
pub type BotCapabilitySecurityCommandResult = BotCapabilityCommandResult;

/// `BotCapabilitySecurityCommand`.
pub type BotCapabilitySecurityCommand = crate::capability::authority_item::BotCapabilityAuthorityCommand;

/// Predicate answering whether a resolved default keychain file still exists.
pub type BotCapabilityKeychainExists = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `botCapabilityKeychainAccountForCanonicalRoot`.
pub use crate::capability::authority_item::bot_capability_authority_account_for_canonical_root as bot_capability_keychain_account_for_canonical_root;

fn interactive_token_pattern() -> Result<Regex, BotCapabilityUnavailableError> {
    Regex::new(r"^[A-Za-z0-9._:-]+$")
        .map_err(|_| BotCapabilityUnavailableError::with_message("The macOS Keychain write command is invalid."))
}

/// `botCapabilitySecurityInteractiveWrite`: render the `security -i` hex write line.
pub fn bot_capability_security_interactive_write(
    args: &[String],
    value: &str,
) -> Result<String, BotCapabilityUnavailableError> {
    let invalid = || BotCapabilityUnavailableError::with_message("The macOS Keychain write command is invalid.");
    let Some(first) = args.first() else {
        return Err(invalid());
    };
    if first != "add-generic-password" || args.last().map(String::as_str) != Some("-w") || args.len() > 16 {
        return Err(invalid());
    }
    let token_pattern = interactive_token_pattern()?;
    for token in &args[..args.len() - 1] {
        if token.is_empty() || token.chars().count() > 256 || !token_pattern.is_match(token) {
            return Err(invalid());
        }
    }
    let safe_value = validate_value(value)?;
    let mut hex = String::with_capacity(safe_value.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in safe_value.bytes() {
        hex.push(HEX[usize::from(byte >> 4)] as char);
        hex.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    Ok(format!("{} -X {hex}\n", args[..args.len() - 1].join(" ")))
}

fn default_security_command() -> BotCapabilitySecurityCommand {
    Arc::new(|args: &[String], stdin: Option<&str>| {
        let (spawn_args, interactive_write) = match stdin {
            Some(value) => (vec!["-i".to_owned()], Some(bot_capability_security_interactive_write(args, value)?)),
            None => (args.to_vec(), None),
        };
        let output = run_bounded_process(BoundedProcessRequest {
            program: SECURITY,
            args: &spawn_args,
            stdin: interactive_write.as_deref(),
            environment: None,
            max_output_bytes: MAX_PROCESS_OUTPUT_BYTES,
            timeout: Duration::from_millis(PROCESS_TIMEOUT_MILLIS),
            failure_message: "macOS security command is unavailable.",
        })?;
        Ok(BotCapabilityCommandResult { exit_code: output.exit_code, stdout: output.stdout, stderr: output.stderr })
    })
}

fn keychain_file_exists(file: &str) -> bool {
    match std::fs::metadata(file) {
        Ok(metadata) => metadata.is_file(),
        Err(_) => false,
    }
}

/// `BotCapabilityKeychainItemOptions`.
#[derive(Clone)]
pub struct BotCapabilityKeychainItemOptions {
    /// The authority account.
    pub account: BotCapabilityAuthorityAccount,
    /// Injected `security` command; defaults to the bounded `/usr/bin/security` runner.
    pub command: Option<BotCapabilitySecurityCommand>,
    /// Injected default-keychain existence probe.
    pub keychain_exists: Option<BotCapabilityKeychainExists>,
}

impl BotCapabilityKeychainItemOptions {
    /// Options with the production command and keychain probe.
    pub fn new(account: impl Into<String>) -> Self {
        Self { account: BotCapabilityAuthorityAccount::Fixed(account.into()), command: None, keychain_exists: None }
    }

    /// Options from a shared authority item account source.
    pub fn from_item_options(options: &BotCapabilityAuthorityItemOptions) -> Self {
        Self { account: options.account.clone(), command: None, keychain_exists: None }
    }

    /// Replace the `security` command.
    pub fn with_command(mut self, command: BotCapabilitySecurityCommand) -> Self {
        self.command = Some(command);
        self
    }

    /// Replace the default-keychain existence probe.
    pub fn with_keychain_exists(mut self, keychain_exists: BotCapabilityKeychainExists) -> Self {
        self.keychain_exists = Some(keychain_exists);
        self
    }
}

fn strip_trailing_newline(value: &str) -> &str {
    if let Some(stripped) = value.strip_suffix("\r\n") {
        return stripped;
    }
    value.strip_suffix('\n').unwrap_or(value)
}

struct KeychainTransport {
    command: BotCapabilitySecurityCommand,
    keychain_exists: BotCapabilityKeychainExists,
    service: String,
    label: String,
    default_keychain: Mutex<Option<String>>,
}

impl KeychainTransport {
    fn cached_default_keychain(&self) -> Option<String> {
        match self.default_keychain.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn cache_default_keychain(&self, value: Option<String>) {
        match self.default_keychain.lock() {
            Ok(mut guard) => *guard = value,
            Err(poisoned) => *poisoned.into_inner() = value,
        }
    }

    fn has_default_keychain(&self) -> Result<bool, BotCapabilityUnavailableError> {
        if let Some(cached) = self.cached_default_keychain()
            && (self.keychain_exists)(&cached)
        {
            return Ok(true);
        }
        let resolved = self.resolve_default_keychain()?;
        let present = resolved.is_some();
        self.cache_default_keychain(resolved);
        Ok(present)
    }

    fn resolve_default_keychain(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        let args = vec!["default-keychain".to_owned(), "-d".to_owned(), "user".to_owned()];
        let result = (self.command)(&args, None)?;
        if result.exit_code != Some(0) {
            return Ok(None);
        }
        let Ok(pattern) = Regex::new(r#"^"([^"\n]+)"$"#) else {
            return Ok(None);
        };
        let trimmed = result.stdout.trim();
        let Some(captures) = pattern.captures(trimmed) else {
            return Ok(None);
        };
        let Some(file) = captures.get(1).map(|capture| capture.as_str()) else {
            return Ok(None);
        };
        if !file.starts_with('/') || !(self.keychain_exists)(file) {
            return Ok(None);
        }
        Ok(Some(file.to_owned()))
    }
}

impl AuthorityTransport for KeychainTransport {
    fn read(&self, account: &str) -> Result<Option<String>, BotCapabilityUnavailableError> {
        let args = vec![
            "find-generic-password".to_owned(),
            "-a".to_owned(),
            account.to_owned(),
            "-s".to_owned(),
            self.service.clone(),
            "-w".to_owned(),
        ];
        let result = (self.command)(&args, None)?;
        let not_found = result.stderr.to_lowercase().contains("could not be found");
        if result.exit_code == Some(44) || not_found {
            return Ok(None);
        }
        if result.exit_code != Some(0) {
            return Err(BotCapabilityUnavailableError::with_message(format!(
                "The macOS Keychain {} is unavailable.",
                self.label
            )));
        }
        Ok(Some(strip_trailing_newline(&result.stdout).to_owned()))
    }

    fn write(&self, account: &str, value: &str) -> Result<(), BotCapabilityUnavailableError> {
        if !self.has_default_keychain()? {
            return Err(BotCapabilityUnavailableError::with_message(format!(
                "The macOS Keychain {} has no default keychain to update.",
                self.label
            )));
        }
        let args = vec![
            "add-generic-password".to_owned(),
            "-U".to_owned(),
            "-a".to_owned(),
            account.to_owned(),
            "-s".to_owned(),
            self.service.clone(),
            "-w".to_owned(),
        ];
        let result = (self.command)(&args, Some(value))?;
        if result.exit_code != Some(0) {
            return Err(BotCapabilityUnavailableError::with_message(format!(
                "The macOS Keychain {} could not be updated.",
                self.label
            )));
        }
        Ok(())
    }
}

fn create_keychain_item(
    options: &BotCapabilityKeychainItemOptions,
    service: &str,
    label: &str,
) -> BotCapabilityAuthorityItem {
    let transport = KeychainTransport {
        command: options.command.clone().unwrap_or_else(default_security_command),
        keychain_exists: options.keychain_exists.clone().unwrap_or_else(|| Arc::new(keychain_file_exists)),
        service: service.to_owned(),
        label: label.to_owned(),
        default_keychain: Mutex::new(None),
    };
    create_authority_item(
        BotCapabilityAuthorityItemOptions { account: options.account.clone() },
        Arc::new(transport),
        label,
    )
}

/// `createBotCapabilityKeychainAnchor`.
pub fn create_bot_capability_keychain_anchor(options: &BotCapabilityKeychainItemOptions) -> BotCapabilityAuthorityItem {
    create_keychain_item(options, ROLLBACK_SERVICE, "Bot rollback authority")
}

/// `createTelegramBotBindingKeychainAnchor`.
pub fn create_telegram_bot_binding_keychain_anchor(
    options: &BotCapabilityKeychainItemOptions,
) -> BotCapabilityAuthorityItem {
    create_keychain_item(options, TELEGRAM_BINDING_SERVICE, "Telegram Bot binding rollback authority")
}

/// `createTelegramBotBindingKeychainBootstrapMarker` (a raw authority item, not a typed marker).
pub fn create_telegram_bot_binding_keychain_bootstrap_marker(
    options: &BotCapabilityKeychainItemOptions,
) -> BotCapabilityAuthorityItem {
    create_keychain_item(options, TELEGRAM_BINDING_BOOTSTRAP_SERVICE, "Telegram Bot binding bootstrap marker")
}

/// `createBotCapabilityKeychainBootstrapMarker`.
pub fn create_bot_capability_keychain_bootstrap_marker(
    options: &BotCapabilityKeychainItemOptions,
) -> BotCapabilityAuthorityBootstrapMarker {
    let item = create_keychain_item(options, BOOTSTRAP_SERVICE, "Bot bootstrap marker");
    create_authority_bootstrap_marker(Arc::new(item) as Arc<dyn BotCapabilityRollbackAnchor>)
}

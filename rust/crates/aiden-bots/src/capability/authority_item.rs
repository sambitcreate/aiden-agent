//! Port of `main/services/bot-capability-authority-item.ts`.

use std::sync::{Arc, OnceLock};

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::capability::contracts::{
    BootstrapMarkerPhase, BotCapabilityBootstrapMarker, BotCapabilityBootstrapMarkerState, BotCapabilityRollbackAnchor,
};
use crate::capability::errors::BotCapabilityUnavailableError;

#[path = "anchor_support_process.rs"]
pub(crate) mod anchor_support_process;

/// Keychain/Secret Service Item service for Bot rollback authority.
pub const ROLLBACK_SERVICE: &str = "com.aiden.bot-capability.rollback-authority.v1";
/// Service for the one-way bootstrap-consumed marker.
pub const BOOTSTRAP_SERVICE: &str = "com.aiden.bot-capability.bootstrap-consumed.v1";
/// Service for the Telegram Bot binding rollback authority.
pub const TELEGRAM_BINDING_SERVICE: &str = "com.aiden.telegram-bot-binding.rollback-authority.v1";
/// Service for the one-way Telegram Bot binding bootstrap marker.
pub const TELEGRAM_BINDING_BOOTSTRAP_SERVICE: &str = "com.aiden.telegram-bot-binding.bootstrap-consumed.v1";
/// Maximum UTF-8 byte length of a stored authority value.
pub const MAX_VALUE_BYTES: usize = 1_024;
const ACCOUNT_PREFIX: &str = "user-data:";

/// Result of an injected macOS Keychain or Linux Secret Service authority command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityCommandResult {
    /// Process exit code, or `None` when the process was terminated by a signal.
    pub exit_code: Option<i32>,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
}

/// Injected authority command transport. `stdin` carries values so secrets never enter argv.
pub type BotCapabilityAuthorityCommand = Arc<
    dyn Fn(&[String], Option<&str>) -> Result<BotCapabilityCommandResult, BotCapabilityUnavailableError> + Send + Sync,
>;

/// `BotCapabilityAuthorityItemOptions`: a fixed account or an account resolved on demand.
#[derive(Clone)]
pub struct BotCapabilityAuthorityItemOptions {
    /// The account value or resolver.
    pub account: BotCapabilityAuthorityAccount,
}

/// Source of the authority account string.
#[derive(Clone)]
pub enum BotCapabilityAuthorityAccount {
    /// A fixed account string, validated when used.
    Fixed(String),
    /// A resolver that supplies the account string, validated when used.
    Dynamic(Arc<dyn Fn() -> Result<String, BotCapabilityUnavailableError> + Send + Sync>),
}

impl BotCapabilityAuthorityItemOptions {
    /// Options for a fixed account string.
    pub fn new(account: impl Into<String>) -> Self {
        Self { account: BotCapabilityAuthorityAccount::Fixed(account.into()) }
    }

    /// Options for a dynamically resolved account.
    pub fn dynamic(
        account: impl Fn() -> Result<String, BotCapabilityUnavailableError> + Send + Sync + 'static,
    ) -> Self {
        Self { account: BotCapabilityAuthorityAccount::Dynamic(Arc::new(account)) }
    }
}

impl BotCapabilityAuthorityAccount {
    fn resolve(&self) -> Result<String, BotCapabilityUnavailableError> {
        let raw = match self {
            Self::Fixed(value) => value.clone(),
            Self::Dynamic(resolver) => resolver()?,
        };
        Ok(validate_account(&raw)?.to_owned())
    }
}

/// Storage transport behind an authority item.
pub trait AuthorityTransport: Send + Sync {
    /// Read the stored value for `account`, or `None` when absent.
    fn read(&self, account: &str) -> Result<Option<String>, BotCapabilityUnavailableError>;
    /// Write `value` for `account`.
    fn write(&self, account: &str, value: &str) -> Result<(), BotCapabilityUnavailableError>;
}

fn normalize_posix(input: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in input.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// `botCapabilityAuthorityAccountForCanonicalRoot`: `user-data:<sha256 hex>` of the resolved root.
pub fn bot_capability_authority_account_for_canonical_root(
    root: &str,
) -> Result<String, BotCapabilityUnavailableError> {
    if !root.starts_with('/') {
        return Err(BotCapabilityUnavailableError::with_message(
            "Bot rollback authority requires a canonical private user-data root.",
        ));
    }
    let resolved = normalize_posix(root);
    if resolved == "/" {
        return Err(BotCapabilityUnavailableError::with_message(
            "Bot rollback authority requires a canonical private user-data root.",
        ));
    }
    let digest = Sha256::digest(resolved.as_bytes());
    let mut hex = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        hex.push(HEX[usize::from(byte >> 4)] as char);
        hex.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    Ok(format!("{ACCOUNT_PREFIX}{hex}"))
}

/// Validate a `user-data:<64 lowercase hex>` account.
pub fn validate_account(value: &str) -> Result<&str, BotCapabilityUnavailableError> {
    let invalid = || BotCapabilityUnavailableError::with_message("Bot rollback authority account is invalid.");
    let Some(hex) = value.strip_prefix(ACCOUNT_PREFIX) else {
        return Err(invalid());
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid());
    }
    Ok(value)
}

/// Validate a non-empty, bounded value without NUL, CR, or LF.
pub fn validate_value(value: &str) -> Result<&str, BotCapabilityUnavailableError> {
    if value.is_empty()
        || value.len() > MAX_VALUE_BYTES
        || value.contains('\0')
        || value.contains('\n')
        || value.contains('\r')
    {
        return Err(BotCapabilityUnavailableError::with_message("Bot rollback authority value is invalid."));
    }
    Ok(value)
}

/// A compare-before-store authority item backed by an `AuthorityTransport`.
pub struct BotCapabilityAuthorityItem {
    account: BotCapabilityAuthorityAccount,
    /// The first account that validated. Every later read and write uses it, so one item never
    /// verifies a different account from the one it wrote.
    resolved: OnceLock<String>,
    transport: Arc<dyn AuthorityTransport>,
    label: String,
}

/// Create a compare-before-store authority item (`createAuthorityItem`).
pub fn create_authority_item(
    options: BotCapabilityAuthorityItemOptions,
    transport: Arc<dyn AuthorityTransport>,
    label: &str,
) -> BotCapabilityAuthorityItem {
    BotCapabilityAuthorityItem {
        account: options.account,
        resolved: OnceLock::new(),
        transport,
        label: label.to_owned(),
    }
}

impl BotCapabilityAuthorityItem {
    fn account(&self) -> Result<String, BotCapabilityUnavailableError> {
        if let Some(account) = self.resolved.get() {
            return Ok(account.clone());
        }
        let account = self.account.resolve()?;
        Ok(self.resolved.get_or_init(|| account).clone())
    }

    fn read(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        let account = self.account()?;
        let unavailable = || BotCapabilityUnavailableError::with_message(format!("{} is unavailable.", self.label));
        match self.transport.read(&account) {
            Ok(None) => Ok(None),
            Ok(Some(value)) => match validate_value(&value) {
                Ok(value) => Ok(Some(value.to_owned())),
                Err(_) => Err(unavailable()),
            },
            Err(_) => Err(unavailable()),
        }
    }
}

impl BotCapabilityRollbackAnchor for BotCapabilityAuthorityItem {
    fn load(&self) -> Result<Option<String>, BotCapabilityUnavailableError> {
        self.read()
    }

    fn store(&self, value: &str, expected: Option<&str>) -> Result<(), BotCapabilityUnavailableError> {
        let safe_value = validate_value(value)?.to_owned();
        let account = self.account()?;
        if self.read()?.as_deref() != expected {
            return Err(BotCapabilityUnavailableError::with_message(format!(
                "{} changed outside the active transaction.",
                self.label
            )));
        }
        if self.transport.write(&account, &safe_value).is_err() {
            return Err(BotCapabilityUnavailableError::with_message(format!("{} could not be updated.", self.label)));
        }
        if self.read()?.as_deref() != Some(safe_value.as_str()) {
            return Err(BotCapabilityUnavailableError::with_message(format!("{} could not be verified.", self.label)));
        }
        Ok(())
    }
}

fn marker_value(state: &BotCapabilityBootstrapMarkerState) -> Result<String, BotCapabilityUnavailableError> {
    let valid_proof =
        state.key_proof.len() == 64 && state.key_proof.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !valid_proof {
        return Err(BotCapabilityUnavailableError::with_message("Bot bootstrap marker key proof is invalid."));
    }
    Ok(format!("{}:{}", state.phase.as_str(), state.key_proof))
}

fn parse_marker(value: &str) -> Result<BotCapabilityBootstrapMarkerState, BotCapabilityUnavailableError> {
    let Ok(pattern) = Regex::new(r"^(pending|consumed):([a-f0-9]{64})$") else {
        return Err(BotCapabilityUnavailableError::with_message("Bot bootstrap marker is invalid."));
    };
    let Some(captures) = pattern.captures(value) else {
        return Err(BotCapabilityUnavailableError::with_message("Bot bootstrap marker is invalid."));
    };
    let phase = match captures.get(1).map(|capture| capture.as_str()) {
        Some("pending") => BootstrapMarkerPhase::Pending,
        Some("consumed") => BootstrapMarkerPhase::Consumed,
        _ => return Err(BotCapabilityUnavailableError::with_message("Bot bootstrap marker is invalid.")),
    };
    let Some(key_proof) = captures.get(2).map(|capture| capture.as_str().to_owned()) else {
        return Err(BotCapabilityUnavailableError::with_message("Bot bootstrap marker is invalid."));
    };
    Ok(BotCapabilityBootstrapMarkerState { phase, key_proof })
}

/// One-way bootstrap marker wrapped over a rollback anchor (`createAuthorityBootstrapMarker`).
pub struct BotCapabilityAuthorityBootstrapMarker {
    item: Arc<dyn BotCapabilityRollbackAnchor>,
}

/// Create a one-way bootstrap marker over an authority item.
pub fn create_authority_bootstrap_marker(
    item: Arc<dyn BotCapabilityRollbackAnchor>,
) -> BotCapabilityAuthorityBootstrapMarker {
    BotCapabilityAuthorityBootstrapMarker { item }
}

impl BotCapabilityBootstrapMarker for BotCapabilityAuthorityBootstrapMarker {
    fn load(&self) -> Result<Option<BotCapabilityBootstrapMarkerState>, BotCapabilityUnavailableError> {
        match self.item.load()? {
            None => Ok(None),
            Some(value) => parse_marker(&value).map(Some),
        }
    }

    fn store(
        &self,
        next: &BotCapabilityBootstrapMarkerState,
        expected: Option<&BotCapabilityBootstrapMarkerState>,
    ) -> Result<(), BotCapabilityUnavailableError> {
        let invalid_transition = match next.phase {
            BootstrapMarkerPhase::Pending => expected.is_some(),
            BootstrapMarkerPhase::Consumed => expected.is_none_or(|expected| {
                expected.phase != BootstrapMarkerPhase::Pending || expected.key_proof != next.key_proof
            }),
        };
        if invalid_transition {
            return Err(BotCapabilityUnavailableError::with_message("Bot bootstrap marker transition is invalid."));
        }
        let next_value = marker_value(next)?;
        let expected_value = match expected {
            None => None,
            Some(expected) => Some(marker_value(expected)?),
        };
        self.item.store(&next_value, expected_value.as_deref())
    }
}

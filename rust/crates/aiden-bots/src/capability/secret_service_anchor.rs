//! Port of `main/services/bot-capability-secret-service-anchor.ts`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aiden_shared::bots::secret_service_errors::BotSecretServiceFailureReason;

use crate::capability::authority_item::anchor_support_process::{BoundedProcessRequest, run_bounded_process};
use crate::capability::authority_item::{
    AuthorityTransport, BOOTSTRAP_SERVICE, BotCapabilityAuthorityAccount, BotCapabilityAuthorityBootstrapMarker,
    BotCapabilityAuthorityCommand, BotCapabilityAuthorityItem, BotCapabilityAuthorityItemOptions,
    BotCapabilityCommandResult, ROLLBACK_SERVICE, create_authority_bootstrap_marker, create_authority_item,
    validate_account, validate_value,
};
use crate::capability::contracts::BotCapabilityRollbackAnchor;
use crate::capability::errors::BotCapabilityUnavailableError;

pub use crate::capability::linux_desktop_bus_environment::{
    linux_desktop_bus_environment as secret_service_authority_environment,
    linux_desktop_bus_environment_with_socket_check as secret_service_authority_environment_with_socket_check,
};

const MAX_HELPER_OUTPUT_BYTES: usize = 4_096;
const DEFAULT_HELPER_TIMEOUT_MILLIS: u64 = 5_000;
const EXIT_UNAVAILABLE: i32 = 2;
const EXIT_LOCKED: i32 = 3;
const EXIT_MISSING: i32 = 4;
const EXIT_DYNAMIC_LINKER_OR_NOT_FOUND: i32 = 127;

/// `SecretServiceAuthorityCommand`.
pub type SecretServiceAuthorityCommand = BotCapabilityAuthorityCommand;

fn is_supported_service(service: &str) -> bool {
    service == ROLLBACK_SERVICE || service == BOOTSTRAP_SERVICE
}

/// `AuthorityHelperRuntime`: inputs used to locate the native authority helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityHelperRuntime {
    /// Working directory used for development layouts.
    pub cwd: String,
    /// Packaged resources directory, if any.
    pub resources_path: Option<String>,
    /// Whether the app runs as an unpackaged default app.
    pub default_app: bool,
}

impl AuthorityHelperRuntime {
    /// Runtime rooted at `cwd`.
    pub fn new(cwd: impl Into<String>) -> Self {
        Self { cwd: cwd.into(), resources_path: None, default_app: false }
    }

    /// Set the packaged resources directory.
    pub fn with_resources_path(mut self, resources_path: impl Into<String>) -> Self {
        self.resources_path = Some(resources_path.into());
        self
    }

    /// Mark the app as a default (unpackaged) app.
    pub fn with_default_app(mut self, default_app: bool) -> Self {
        self.default_app = default_app;
        self
    }

    /// Runtime derived from the current working directory.
    pub fn from_current_process() -> Self {
        let cwd = match std::env::current_dir() {
            Ok(directory) => directory.to_string_lossy().into_owned(),
            Err(_) => String::new(),
        };
        Self::new(cwd)
    }
}

impl Default for AuthorityHelperRuntime {
    fn default() -> Self {
        Self::from_current_process()
    }
}

fn normalize_absolute(value: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in value.split('/') {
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

fn resolve_path(base: &str, segments: &[&str]) -> String {
    let joined = if segments.is_empty() { base.to_owned() } else { format!("{}/{}", base, segments.join("/")) };
    let absolute = if joined.starts_with('/') {
        joined
    } else {
        match std::env::current_dir() {
            Ok(directory) => format!("{}/{}", directory.to_string_lossy(), joined),
            Err(_) => joined,
        }
    };
    normalize_absolute(&absolute)
}

/// `resolveSecretServiceAuthorityHelper`.
pub fn resolve_secret_service_authority_helper(runtime: &AuthorityHelperRuntime) -> String {
    match &runtime.resources_path {
        Some(resources_path) if !runtime.default_app && !resources_path.is_empty() => {
            resolve_path(resources_path, &["..", "Helpers", "aiden-secret-service-authority"])
        }
        _ => resolve_path(&runtime.cwd, &["build", "native", "aiden-secret-service-authority"]),
    }
}

/// `createSecretServiceAuthorityCommand` with a bounded helper runner and explicit environment source.
pub fn create_secret_service_authority_command_with_environment(
    helper: impl Into<String>,
    timeout_ms: u64,
    source_environment: &BTreeMap<String, String>,
) -> SecretServiceAuthorityCommand {
    let helper = helper.into();
    let environment = secret_service_authority_environment(source_environment);
    Arc::new(move |args: &[String], stdin: Option<&str>| {
        let invalid = || BotCapabilityUnavailableError::with_message("Secret Service command is invalid.");
        if args.len() != 3 {
            return Err(invalid());
        }
        let verb = args[0].as_str();
        if verb != "lookup" && verb != "store" {
            return Err(invalid());
        }
        if !args.get(1).is_some_and(|service| is_supported_service(service)) {
            return Err(invalid());
        }
        if (verb == "store") != stdin.is_some() {
            return Err(invalid());
        }
        let Some(account) = args.get(2) else {
            return Err(invalid());
        };
        validate_account(account)?;
        if let Some(value) = stdin {
            validate_value(value)?;
        }
        let output = run_bounded_process(BoundedProcessRequest {
            program: &helper,
            args,
            stdin,
            environment: Some(&environment),
            max_output_bytes: MAX_HELPER_OUTPUT_BYTES,
            timeout: Duration::from_millis(timeout_ms),
            failure_message: "Secret Service helper is unavailable.",
        })
        .map_err(|err| {
            BotCapabilityUnavailableError::with_reason(
                err.message,
                BotSecretServiceFailureReason::SecretServiceHelperUnavailable,
            )
        })?;
        Ok(BotCapabilityCommandResult { exit_code: output.exit_code, stdout: output.stdout, stderr: output.stderr })
    })
}

/// `createSecretServiceAuthorityCommand` with a custom timeout and no ambient environment source.
pub fn create_secret_service_authority_command_with_timeout(
    helper: impl Into<String>,
    timeout_ms: u64,
) -> SecretServiceAuthorityCommand {
    create_secret_service_authority_command_with_environment(helper, timeout_ms, &BTreeMap::new())
}

/// `createSecretServiceAuthorityCommand` with the default timeout and no ambient environment source.
pub fn create_secret_service_authority_command(helper: impl Into<String>) -> SecretServiceAuthorityCommand {
    create_secret_service_authority_command_with_timeout(helper, DEFAULT_HELPER_TIMEOUT_MILLIS)
}

/// `Options` for a Secret Service authority item.
#[derive(Clone)]
pub struct BotCapabilitySecretServiceItemOptions {
    /// The authority account.
    pub account: BotCapabilityAuthorityAccount,
    /// Injected helper command; defaults to the bounded helper runner.
    pub command: Option<SecretServiceAuthorityCommand>,
}

impl BotCapabilitySecretServiceItemOptions {
    /// Options with the production helper command.
    pub fn new(account: impl Into<String>) -> Self {
        Self { account: BotCapabilityAuthorityAccount::Fixed(account.into()), command: None }
    }

    /// Options from a shared authority item account source.
    pub fn from_item_options(options: &BotCapabilityAuthorityItemOptions) -> Self {
        Self { account: options.account.clone(), command: None }
    }

    /// Replace the helper command.
    pub fn with_command(mut self, command: SecretServiceAuthorityCommand) -> Self {
        self.command = Some(command);
        self
    }
}

struct SecretServiceTransport {
    command: SecretServiceAuthorityCommand,
    service: String,
}

/// Maps native helper exit codes (and the dynamic linker's missing-libsecret failure) to a
/// closed, safe classification without copying stderr or paths (`#1080`).
fn classify_secret_service_failure(
    exit_code: Option<i32>,
    stderr: &str,
    writing: bool,
) -> BotCapabilityUnavailableError {
    match exit_code {
        Some(EXIT_LOCKED) => BotCapabilityUnavailableError::with_reason(
            "Secret Service keyring is locked and unavailable.",
            BotSecretServiceFailureReason::SecretServiceLocked,
        ),
        Some(EXIT_DYNAMIC_LINKER_OR_NOT_FOUND) if stderr.contains("libsecret-1.so.0") => {
            BotCapabilityUnavailableError::with_reason(
                "Secret Service helper is unavailable because libsecret is missing.",
                BotSecretServiceFailureReason::SecretServiceMissingLibsecret,
            )
        }
        Some(EXIT_DYNAMIC_LINKER_OR_NOT_FOUND) => BotCapabilityUnavailableError::with_reason(
            "Secret Service helper is unavailable.",
            BotSecretServiceFailureReason::SecretServiceHelperUnavailable,
        ),
        Some(EXIT_UNAVAILABLE) => BotCapabilityUnavailableError::with_reason(
            if writing {
                "Secret Service authority is unavailable and could not be updated."
            } else {
                "Secret Service authority is unavailable."
            },
            BotSecretServiceFailureReason::SecretServiceUnavailable,
        ),
        _ => BotCapabilityUnavailableError::with_message(if writing {
            "Secret Service authority could not be updated."
        } else {
            "Secret Service authority is unavailable."
        }),
    }
}

impl AuthorityTransport for SecretServiceTransport {
    fn read(&self, account: &str) -> Result<Option<String>, BotCapabilityUnavailableError> {
        let args = vec!["lookup".to_owned(), self.service.clone(), account.to_owned()];
        let result = (self.command)(&args, None)?;
        if result.exit_code == Some(EXIT_MISSING) && result.stdout.is_empty() {
            return Ok(None);
        }
        if result.exit_code != Some(0) {
            return Err(classify_secret_service_failure(result.exit_code, &result.stderr, false));
        }
        Ok(Some(result.stdout))
    }

    fn write(&self, account: &str, value: &str) -> Result<(), BotCapabilityUnavailableError> {
        let args = vec!["store".to_owned(), self.service.clone(), account.to_owned()];
        let result = (self.command)(&args, Some(value))?;
        if result.exit_code != Some(0) {
            return Err(classify_secret_service_failure(result.exit_code, &result.stderr, true));
        }
        if !result.stdout.is_empty() {
            return Err(BotCapabilityUnavailableError::with_message("Secret Service authority could not be updated."));
        }
        Ok(())
    }
}

fn item(options: &BotCapabilitySecretServiceItemOptions, service: &str, label: &str) -> BotCapabilityAuthorityItem {
    let command = options.command.clone().unwrap_or_else(|| {
        let helper = resolve_secret_service_authority_helper(&AuthorityHelperRuntime::default());
        create_secret_service_authority_command(helper)
    });
    let transport = SecretServiceTransport { command, service: service.to_owned() };
    create_authority_item(
        BotCapabilityAuthorityItemOptions { account: options.account.clone() },
        Arc::new(transport),
        label,
    )
}

/// `createBotCapabilitySecretServiceAnchor`.
pub fn create_bot_capability_secret_service_anchor(
    options: &BotCapabilitySecretServiceItemOptions,
) -> BotCapabilityAuthorityItem {
    item(options, ROLLBACK_SERVICE, "Bot rollback authority")
}

/// `createBotCapabilitySecretServiceBootstrapMarker`.
pub fn create_bot_capability_secret_service_bootstrap_marker(
    options: &BotCapabilitySecretServiceItemOptions,
) -> BotCapabilityAuthorityBootstrapMarker {
    let anchor = item(options, BOOTSTRAP_SERVICE, "Bot bootstrap marker");
    create_authority_bootstrap_marker(Arc::new(anchor) as Arc<dyn BotCapabilityRollbackAnchor>)
}

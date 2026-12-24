//! Closed set of safe, user-facing diagnostics for Linux Secret Service failures in Bot authority
//! storage (`renderer/shared/bot-secret-service-errors.ts` and `renderer/lib/bots-load-error.ts`).
//!
//! Never includes paths, D-Bus addresses, environment variables, or helper stderr.

/// `BotSecretServiceFailureReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotSecretServiceFailureReason {
    /// `secret-service-locked`.
    SecretServiceLocked,
    /// `secret-service-unavailable`.
    SecretServiceUnavailable,
    /// `secret-service-missing-libsecret`.
    SecretServiceMissingLibsecret,
    /// `secret-service-helper-unavailable`.
    SecretServiceHelperUnavailable,
}

impl BotSecretServiceFailureReason {
    /// Wire name matching TS `BotSecretServiceFailureReason`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SecretServiceLocked => "secret-service-locked",
            Self::SecretServiceUnavailable => "secret-service-unavailable",
            Self::SecretServiceMissingLibsecret => "secret-service-missing-libsecret",
            Self::SecretServiceHelperUnavailable => "secret-service-helper-unavailable",
        }
    }

    /// Parse from wire name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "secret-service-locked" => Some(Self::SecretServiceLocked),
            "secret-service-unavailable" => Some(Self::SecretServiceUnavailable),
            "secret-service-missing-libsecret" => Some(Self::SecretServiceMissingLibsecret),
            "secret-service-helper-unavailable" => Some(Self::SecretServiceHelperUnavailable),
            _ => None,
        }
    }
}

/// Safe guidance for a locked Secret Service keyring.
pub const SECRET_SERVICE_LOCKED_GUIDANCE: &str = "Your desktop keyring is locked. Unlock your Secret Service keyring (for example GNOME Keyring) and restart Aiden to use Bots.";
/// Safe guidance when no Secret Service daemon is running.
pub const SECRET_SERVICE_UNAVAILABLE_GUIDANCE: &str = "No desktop Secret Service keyring is running. Start a Secret Service keyring (for example GNOME Keyring) and restart Aiden to use Bots.";
/// Safe guidance when `libsecret-1.so.0` is missing.
pub const SECRET_SERVICE_MISSING_LIBSECRET_GUIDANCE: &str = "Aiden's Bot keyring helper requires libsecret (libsecret-1.so.0). Install libsecret and restart Aiden to use Bots.";
/// Safe guidance when the Bot keyring helper failed to start.
pub const SECRET_SERVICE_HELPER_UNAVAILABLE_GUIDANCE: &str = "Aiden's Bot keyring helper couldn't start. Check that your Secret Service keyring is installed and running, then restart Aiden.";

/// Generic Bots load fallback copy when the error is not a known-safe Secret Service diagnostic.
pub const BOTS_LOAD_GENERIC_DETAIL: &str = "Check that Aiden finished starting, then try again.";

/// `BOT_SECRET_SERVICE_GUIDANCE` lookup (`botSecretServiceGuidance`).
pub const fn bot_secret_service_guidance(reason: Option<BotSecretServiceFailureReason>) -> Option<&'static str> {
    match reason {
        Some(BotSecretServiceFailureReason::SecretServiceLocked) => Some(SECRET_SERVICE_LOCKED_GUIDANCE),
        Some(BotSecretServiceFailureReason::SecretServiceUnavailable) => Some(SECRET_SERVICE_UNAVAILABLE_GUIDANCE),
        Some(BotSecretServiceFailureReason::SecretServiceMissingLibsecret) => {
            Some(SECRET_SERVICE_MISSING_LIBSECRET_GUIDANCE)
        }
        Some(BotSecretServiceFailureReason::SecretServiceHelperUnavailable) => {
            Some(SECRET_SERVICE_HELPER_UNAVAILABLE_GUIDANCE)
        }
        None => None,
    }
}

/// `isBotSecretServiceGuidanceMessage`: exact match against the closed safe guidance set.
pub fn is_bot_secret_service_guidance_message(message: &str) -> bool {
    matches!(
        message,
        SECRET_SERVICE_LOCKED_GUIDANCE
            | SECRET_SERVICE_UNAVAILABLE_GUIDANCE
            | SECRET_SERVICE_MISSING_LIBSECRET_GUIDANCE
            | SECRET_SERVICE_HELPER_UNAVAILABLE_GUIDANCE
    )
}

/// `BotsLoadError` (`renderer/lib/bots-load-error.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotsLoadError {
    pub detail: String,
    /// Whether Try again can help. Secret Service guidance asks for a restart instead.
    pub retry: bool,
}

/// Strip Electron's `Error invoking remote method '...': Error: ` prefix if present.
pub fn strip_ipc_error_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Error invoking remote method ")
        && let Some(colon) = rest.find(": ")
    {
        let after = &rest[colon + 2..];
        if let Some(stripped) = after.strip_prefix("Error: ") {
            return stripped;
        }
        return after;
    }
    trimmed.strip_prefix("Error: ").unwrap_or(trimmed)
}

/// `botsLoadError`: only the closed, known-safe Secret Service guidance passes through (with
/// `retry: false`); any other error keeps the generic startup copy with `retry: true`.
pub fn bots_load_error(raw: Option<&str>) -> BotsLoadError {
    let stripped = raw.map(strip_ipc_error_prefix).map(str::trim).unwrap_or("");
    if is_bot_secret_service_guidance_message(stripped) {
        BotsLoadError { detail: stripped.to_owned(), retry: false }
    } else {
        BotsLoadError { detail: BOTS_LOAD_GENERIC_DETAIL.to_owned(), retry: true }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_guidance_set_passes_through_without_retry_and_arbitrary_errors_stay_generic() {
        for reason in [
            BotSecretServiceFailureReason::SecretServiceLocked,
            BotSecretServiceFailureReason::SecretServiceUnavailable,
            BotSecretServiceFailureReason::SecretServiceMissingLibsecret,
            BotSecretServiceFailureReason::SecretServiceHelperUnavailable,
        ] {
            let msg = bot_secret_service_guidance(Some(reason)).unwrap();
            assert!(is_bot_secret_service_guidance_message(msg));
            let err = bots_load_error(Some(&format!("Error invoking remote method 'bots:list': Error: {msg}")));
            assert_eq!(err.detail, msg);
            assert!(!err.retry);
        }

        let leaked = bots_load_error(Some("unix:path=/run/user/1000/bus failed: /home/u/.config"));
        assert_eq!(leaked.detail, BOTS_LOAD_GENERIC_DETAIL);
        assert!(leaked.retry);

        let empty = bots_load_error(None);
        assert_eq!(empty.detail, BOTS_LOAD_GENERIC_DETAIL);
        assert!(empty.retry);
    }
}

//! `main/services/codex-auth-failure.ts`: which provider errors mean the ChatGPT sign-in is no
//! longer accepted.

use std::sync::LazyLock;

use regex::RegexSet;

static FAILURES: LazyLock<Option<RegexSet>> = LazyLock::new(|| {
    RegexSet::new([
        r"\b401\b",
        r"(?i)\bunauthori[sz]ed\b",
        r"(?i)\b(?:invalid|expired|revoked)[ _-](?:access[ _-])?(?:auth(?:entication)?|token|api[ _-]?key)\b",
        r"(?i)\b(?:access |authentication )?token (?:is |has )?(?:invalid|expired|revoked)\b",
        r"(?i)\bauthentication (?:error|failed|required)\b",
        r"(?i)\bnot authenticated\b",
        r"(?i)\binvalid_grant\b",
        r"(?i)\btoken refresh failed \((?:400|401|403)\)(?:\s|:|$)",
        r"(?i)\bfailed to extract accountId from token\b",
    ])
    .ok()
});

/// `isCodexAuthenticationFailure`.
pub fn is_codex_authentication_failure(message: &str) -> bool {
    !message.is_empty() && FAILURES.as_ref().is_some_and(|failures| failures.is_match(message))
}

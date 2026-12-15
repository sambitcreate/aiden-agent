//! Credential-token redaction (`main/shared/redaction.ts` and
//! `renderer/shared/credential-tokens.ts`), shared by logs, remote text, subagents and routine
//! failure details.

use std::sync::LazyLock;

use regex::Regex;

fn compact(pattern: &str) -> Regex {
    // Every pattern in this module is a compile-time constant; an empty fallback keeps the
    // function total without a panic path if one were ever mistyped.
    Regex::new(pattern).unwrap_or_else(|_| {
        Regex::new("$^").unwrap_or_else(|_| {
            // `$^` is always a valid regex.
            Regex::new(r"\A\z").unwrap_or_else(|_| unreachable!())
        })
    })
}

/// The constant private-key and assignment patterns.
fn credential_patterns() -> &'static [Regex; 3] {
    static PATTERNS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        [
            compact(r"(?is)-----BEGIN [^-\n]+ PRIVATE KEY-----.*?-----END [^-\n]+ PRIVATE KEY-----"),
            compact(r"(?i)\bauthorization\s*:\s*bearer\s*[:=]?\s*[^\s,;]+"),
            compact(r#"(?i)\b(?:api[_ -]?key|access[_ -]?token|password|secret)["']?\s*[:=]\s*[^\s,;]+"#),
        ]
    });
    &PATTERNS
}

fn bare_token_pattern() -> &'static Regex {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        compact(concat!(
            r"(?:AKIA|ASIA)[0-9A-Z]{16}",
            r"|AIza[0-9A-Za-z_-]{20,}",
            r"|SG\.[0-9A-Za-z_-]{12,}\.[0-9A-Za-z_-]{12,}",
            r"|eyJ[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}",
            r"|gh[pousr]_[0-9A-Za-z]{16,}",
            r"|github_pat_[0-9A-Za-z_]{16,}",
            r"|glpat-[0-9A-Za-z_-]{10,}",
            r"|hf_[0-9A-Za-z]{10,}",
            r"|npm_[0-9A-Za-z]{10,}",
            r"|pypi-[0-9A-Za-z_-]{10,}",
            r"|sk-[0-9A-Za-z_-]{8,}",
            r"|(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{12,}",
            r"|xox[baprs]-[0-9A-Za-z-]{8,}",
            r"|ya29\.[0-9A-Za-z_-]{10,}",
            r"|(?:r8_|gsk_|pplx-|csk-|nvapi-)[0-9A-Za-z_-]{16,}",
            r"|tskey-(?:auth|api)-[0-9A-Za-z_-]{16,}",
            r"|[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}:[0-9A-Za-z_-]{16,}",
        ))
    });
    &PATTERN
}

fn is_ascii_alnum(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| ch.is_ascii_alphanumeric())
}

/// `redactBareCredentialTokens`: self-identifying credential shapes, boundary-checked like the
/// TS lookarounds.
pub fn redact_bare_credential_tokens(text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    while let Some(matched) = bare_token_pattern().find_at(text, search) {
        let before = text[..matched.start()].chars().next_back();
        let after = text[matched.end()..].chars().next();
        if is_ascii_alnum(before) || is_ascii_alnum(after) {
            // Look again inside the refused match: it can hold a real token. Every shape starts in ASCII.
            search = matched.start() + 1;
            continue;
        }
        out.push_str(&text[cursor..matched.start()]);
        out.push_str(replacement);
        cursor = matched.end();
        search = cursor;
    }
    out.push_str(&text[cursor..]);
    out
}

/// `redactCredentialTokens`: whole private-key blocks first, then keyed assignments, then bare
/// vendor tokens.
pub fn redact_credential_tokens(text: &str, placeholder: &str) -> String {
    let mut current = text.to_owned();
    for pattern in credential_patterns() {
        current = pattern.replace_all(&current, regex::NoExpand(placeholder)).into_owned();
    }
    redact_bare_credential_tokens(&current, placeholder)
}

fn url_patterns() -> &'static [Regex; 2] {
    static PATTERNS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
            compact(r"(?i)([a-z][a-z0-9+.-]*://)([^/@\s]+)@"),
            compact(r"(?i)([?&](?:access_token|auth|key|password|private_token|signature|token)=)[^&\s]+"),
        ]
    });
    &PATTERNS
}

/// `redactUrlCredentials`: mask URL userinfo and secret-bearing query values.
pub fn redact_url_credentials(text: &str) -> String {
    let patterns = url_patterns();
    let first = patterns[0].replace_all(text, "${1}***@");
    patterns[1].replace_all(&first, "${1}***").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only: the TS lookbehind keeps scanning inside a match it refuses.
    #[test]
    fn a_token_inside_a_refused_match_is_still_redacted() {
        let text = format!("xAIza{}-sk-live12345678 end", "a".repeat(20));
        assert_eq!(redact_bare_credential_tokens(&text, "[x]"), format!("xAIza{}-[x] end", "a".repeat(20)));
    }
}
